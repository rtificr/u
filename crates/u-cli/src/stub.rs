//! Explicit inspection is a separate command. Static checks never start Python.
use crate::output;
use miette::{IntoDiagnostic, Result, miette};
use std::{env, fs, io::Write, path::PathBuf, sync::atomic::AtomicBool, time::Duration};
use u_project::python_inspect::{Key, interface, static_interface, valid_module};

pub fn generate(
    module: String,
    static_only: bool,
    output: Option<PathBuf>,
    python_env: Option<PathBuf>,
    interpreter: Option<PathBuf>,
    timeout: u64,
) -> Result<()> {
    if !valid_module(&module)
        || u_syntax::parse_interface("<module>", &format!("module {module}\n")).is_err()
    {
        return Err(miette!("expected a Python module path expressible in U"));
    }
    let directory = env::current_dir().into_diagnostic()?;
    let interpreter = match python_env {
        Some(root) => {
            u_project::environment_interpreter(&std::path::absolute(root).into_diagnostic()?)
        }
        None => interpreter.unwrap_or_else(|| u_project::python_interpreter(&directory)),
    };
    let output = destination(output, |file| {
        let expected = module.split('.').collect::<PathBuf>().with_extension("ui");
        if !file.ends_with(&expected) {
            return Err(miette!("output path must end in {}", expected.display()));
        }
        Ok(())
    })?;
    let key = Key {
        directory,
        interpreter,
        module,
    };
    let inspect = if static_only {
        static_interface
    } else {
        interface
    };
    let source =
        inspect(&key, Duration::from_secs(timeout), &AtomicBool::new(false)).map_err(|reason| {
            miette!(
                "could not inspect {} with {}: {reason}",
                key.module,
                key.interpreter.display()
            )
        })?;
    let source = u_project::format_source(&source, "    ").map_err(|e| miette!("{e}"))?;
    publish(output, &source)
}

pub fn export(file: PathBuf, output: Option<PathBuf>) -> Result<()> {
    if file.extension().is_none_or(|extension| extension != "u") || !file.is_file() {
        return Err(miette!(
            "expected a regular .u source file, got {}",
            file.display()
        ));
    }
    let output = destination(output, |file| {
        if file.extension().is_none_or(|extension| extension != "pyi") {
            return Err(miette!("output path must end in .pyi"));
        }
        Ok(())
    })?;
    let file = u_project::canonical(&file);
    let mut graph = u_project::analyze(&file, &u_project::Overlays::new()).into_diagnostic()?;
    graph.check_python_host();
    crate::diagnostics::report(&graph)?;
    let stub = u_project::python_export::render(&graph, &file)
        .ok_or_else(|| miette!("missing checked U source for {}", file.display()))?;
    publish(output, &stub)
}

fn destination(
    output: Option<PathBuf>,
    validate: impl FnOnce(&std::path::Path) -> Result<()>,
) -> Result<Option<PathBuf>> {
    let Some(path) = output else { return Ok(None) };
    let file = std::path::absolute(path).into_diagnostic()?;
    validate(&file)?;
    if fs::symlink_metadata(&file).is_ok() {
        return Err(miette!("refusing to replace {}", file.display()));
    }
    if !file.parent().is_some_and(|p| p.is_dir()) {
        return Err(miette!(
            "parent directory does not exist for {}",
            file.display()
        ));
    }
    Ok(Some(file))
}

fn publish(output: Option<PathBuf>, source: &str) -> Result<()> {
    if let Some(file) = output {
        let mut tmp = tempfile::NamedTempFile::new_in(file.parent().unwrap()).into_diagnostic()?;
        tmp.write_all(source.as_bytes()).into_diagnostic()?;
        tmp.as_file().sync_all().into_diagnostic()?;
        tmp.persist_noclobber(&file).into_diagnostic()?;
        output::diagnostic(format_args!(
            "wrote {}. Review the generated declarations before committing.",
            file.display()
        ))?;
    } else {
        output::text(source)?;
    }
    Ok(())
}
