use crate::output;
use crate::{Execution, Source, diagnostics, files};
use miette::{IntoDiagnostic, Result, miette};
use std::{env, path::PathBuf, process::Command};
use u_project::Analysis;
use u_runtime::Interpreter;
use u_syntax::{ExprKind, Stmt};

/// A visible final value is useful both in an interactive submission and
/// in a checked, standalone editor selection. Tokenization distinguishes
/// an actual terminator from semicolons in strings or comments.
pub(super) fn should_echo(items: &[Stmt], input: &str) -> bool {
    matches!(items.last(), Some(Stmt::Expr(expr))
            if !matches!(expr.kind, ExprKind::Assign { .. } | ExprKind::CompoundAssign { .. } | ExprKind::Update { .. }))
        && !ends_in_semicolon(input)
}

fn ends_in_semicolon(input: &str) -> bool {
    use u_syntax::TokenKind::{Eof, Newline, Semi};
    input.contains(';')
        && u_syntax::lex("<input>", input).is_ok_and(|tokens| {
            tokens
                .iter()
                .rev()
                .find(|t| !matches!(t.kind, Eof | Newline))
                .is_some_and(|t| matches!(t.kind, Semi))
        })
}

pub fn run(source: Source, options: &Execution, echo: bool) -> Result<std::process::ExitCode> {
    if let Some(result) = options.session.prepare(source.path(), options.explicit())? {
        return Ok(result);
    }
    #[cfg(feature = "python")]
    let argv0 = source.argv0();
    let (file, overlays) = source.read(false)?;
    let file = match file {
        Some(path) => path,
        None => files::project(&env::current_dir().into_diagnostic()?)?
            .root
            .join("src/main.u"),
    };
    if overlays.is_empty() && (!file.is_file() || !file.extension().is_some_and(|e| e == "u")) {
        let help = if file.ends_with("src/main.u") && file.with_file_name("lib.u").is_file() {
            "This is a library. Try `ulang test` or `ulang build`. To run an application, add src/main.u."
        } else if file.extension().is_some_and(|e| e == "ui") {
            "Use `ulang check` to analyze an interface. Run its .u implementation."
        } else if file.is_dir() {
            "Pass a .u script or run `ulang run` inside the project."
        } else {
            "Check the path, or try `ulang run -c 'print(42)'`."
        };
        return Err(miette!(
            help = help,
            "expected a runnable .u file at {}",
            file.display()
        ));
    }
    let file = u_project::canonical(&file);
    let graph = u_project::analyze(&file, &overlays).into_diagnostic()?;
    diagnostics::report(&graph)?;
    let mut interpreter = Interpreter::default();
    interpreter.set_engine(options.engine.into());
    let (program, text) = prepare(&mut interpreter, &file, graph, options.allow_unsafe_ffi)?;
    #[cfg(feature = "python")]
    let initialized = install_python(&mut interpreter, &file, argv0, options)?;
    let echo = echo && should_echo(&program.items, &text);
    let result = interpreter.run(&program, file.display().to_string(), text);
    #[cfg(feature = "python")]
    if initialized.get() {
        u_python::flush();
        if let Err(error) = &result
            && let Some(code) = u_python::take_script_exit(&error.message)
        {
            return Ok(std::process::ExitCode::from(code));
        }
    }
    let value = result?;
    output::stdout(interpreter.flush_stdout())?;
    if echo && !matches!(value, u_runtime::Value::Unit) {
        output::line(value.to_string())?;
    }
    Ok(std::process::ExitCode::SUCCESS)
}

pub(super) fn prepare(
    interpreter: &mut Interpreter,
    file: &std::path::Path,
    mut graph: Analysis,
    allow_unsafe_ffi: bool,
) -> Result<(u_syntax::Program, String)> {
    install_native(interpreter, &graph, allow_unsafe_ffi)?;
    interpreter.set_expression_types(graph.expr_types);
    interpreter.set_argument_types(graph.argument_types);
    interpreter.set_call_contracts(graph.call_contracts);
    interpreter.set_module_paths(graph.paths);
    interpreter.set_module_interfaces(graph.interfaces);
    interpreter.set_wildcard_exports(graph.wildcard_exports);
    let program = graph
        .programs
        .remove(file)
        .ok_or_else(|| miette!("no entry program"))?;
    let text = graph
        .sources
        .remove(file)
        .ok_or_else(|| miette!("no entry source"))?;
    let sources = graph
        .programs
        .into_iter()
        .map(|(path, program)| {
            let text = graph
                .sources
                .remove(&path)
                .ok_or_else(|| miette!("missing source {}", path.display()))?;
            Ok((path, (text, program)))
        })
        .collect::<Result<_>>()?;
    interpreter.set_module_sources(sources);
    Ok((program, text))
}

fn install_native(
    interpreter: &mut Interpreter,
    graph: &Analysis,
    allow_unsafe_ffi: bool,
) -> Result<()> {
    if allow_unsafe_ffi {
        // SAFETY: the operator explicitly assumes responsibility for the ABI
        // and library code of all declarations, including imported modules.
        interpreter.set_c_function_loader(|lib, name, params, result| unsafe {
            u_ffi::load_unchecked(lib, name, params, result)
        });
    } else {
        // Check policy before the first statement can have side effects.
        let mut units = graph.programs.iter().collect::<Vec<_>>();
        units.sort_by_key(|(path, _)| *path);
        for (path, program) in units {
            for stmt in u_syntax::statements(program) {
                if let Stmt::ExternC {
                    library, functions, ..
                } = stmt
                {
                    for f in functions {
                        u_ffi::load_function(library, &f.symbol, &f.params, &f.return_type)
                            .map_err(|message| {
                                diagnostics::diagnostic(
                                    &u_project::Problem {
                                        path: path.clone(),
                                        span: f.span.clone(),
                                        message,
                                    },
                                    graph,
                                )
                            })?;
                    }
                }
            }
        }
        interpreter.set_c_function_loader(u_ffi::load_function);
    }
    Ok(())
}

#[cfg(feature = "python")]
pub(super) fn install_python(
    interpreter: &mut Interpreter,
    file: &std::path::Path,
    argv0: Option<&'static str>,
    options: &Execution,
) -> Result<std::rc::Rc<std::cell::Cell<bool>>> {
    use std::{cell::Cell, path::Path, rc::Rc};
    let script = file.to_owned();
    let arguments = options.arguments.clone();
    let directory = file.parent().map(Path::to_owned);
    let package = u_project::project_from(file)
        .into_diagnostic()?
        .map(|p| p.root.join("src"));
    let environment = options
        .python_env
        .clone()
        .or_else(|| u_project::python_environment(file));
    let initialized = Rc::new(Cell::new(false));
    let ready = initialized.clone();
    interpreter.set_exception_handler(u_python::PythonExceptions);
    interpreter.set_foreign_module_loader_with_source(move |name, importing_file| {
        if !ready.get() {
            u_python::configure(package.as_deref(), environment.as_deref())?;
            u_python::configure(directory.as_deref(), None)?;
            u_python::set_script(argv0.map(Path::new).unwrap_or(&script), &arguments)?;
            ready.set(true);
        }
        if importing_file != script {
            // Imported U modules can own sibling Python adapters. Python
            // caches each imported name for the lifetime of the script.
            u_python::configure(importing_file.parent(), None)?;
        }
        u_python::import_configured(name)
    });
    Ok(initialized)
}

#[cfg(feature = "python")]
pub fn python_info(python_env: Option<PathBuf>) -> Result<()> {
    let dir = env::current_dir().into_diagnostic()?;
    let environment = python_env.or_else(|| u_project::python_environment(&dir));
    u_python::configure(Some(&dir), environment.as_deref()).map_err(|e| miette!("{e}"))?;
    output::line(u_python::info().map_err(|e| miette!("{e}"))?)?;
    Ok(())
}

pub fn test(path: Option<PathBuf>, options: &Execution) -> Result<()> {
    let files::SelectedFiles {
        files,
        project_root,
    } = files::select(path, files::Selection::Tests)?;
    if files.is_empty() {
        return Err(miette!(
            help = "Add a .u file under tests/ or pass an explicit test script to `ulang test`.",
            "no U tests found"
        ));
    }
    let exe = env::current_exe().into_diagnostic()?;
    let cwd = match project_root {
        Some(root) => root,
        None => env::current_dir().into_diagnostic()?,
    };
    // Resolve CLI paths against the invoking shell before changing the
    // working directory for a whole-project test run.
    #[cfg(feature = "python")]
    let environment = options
        .python_env
        .as_ref()
        .map(std::path::absolute)
        .transpose()
        .into_diagnostic()?;
    let mut failures = 0;
    for path in &files {
        let mut child = Command::new(&exe);
        child.current_dir(&cwd).args(["run", "--no-sync"]);
        if let Some(engine) = clap::ValueEnum::to_possible_value(&options.engine) {
            child.arg("--engine").arg(engine.get_name());
        }
        if options.allow_unsafe_ffi {
            child.arg("--allow-unsafe-ffi");
        }
        #[cfg(feature = "python")]
        if let Some(environment) = &environment {
            child.arg("--python-env").arg(environment);
        }
        child.arg(path);
        #[cfg(feature = "python")]
        if !options.arguments.is_empty() {
            child.arg("--").args(&options.arguments);
        }
        let result = child.status().into_diagnostic()?;
        let status = if result.success() {
            "ok"
        } else {
            failures += 1;
            "FAILED"
        };
        output::diagnostic(format_args!(
            "test {} ... {status}",
            path.strip_prefix(&cwd).unwrap_or(path).display()
        ))?;
    }
    output::diagnostic(format_args!(
        "{} passed, {failures} failed",
        files.len() - failures
    ))?;
    if failures == 0 {
        Ok(())
    } else {
        Err(miette!("test suite failed"))
    }
}
