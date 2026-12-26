//! Entry points with shared project analysis and a separate execution boundary.
mod diagnostics;
mod doc;
mod execute;
mod files;
mod info;
mod output;
mod packages;
mod repl;
mod source;
mod stub;
mod style;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use miette::{IntoDiagnostic, Result, bail};
use packages::workspace;
use source::Source;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ulang",
    version,
    about = "U language and package manager",
    arg_required_else_help = true,
    after_help = "Try U without a project
  ulang run -c 'print(6 * 7)'
  ulang run --echo -c 'sum(i ** 2 for i in range(5))'

Create a project in a new directory
  ulang new my-app
  cd my-app
  ulang check
  ulang run
  ulang test

Explore interactively (type :quit to exit)
  ulang repl

Package management
  Add PyPI libraries with 'ulang add numpy' or 'ulang add torch'.
  Add a U library with 'ulang add --path ../lib' or 'ulang add --native math@^1'.
  After a Git pull, use 'ulang sync --locked'. For setup issues, use 'ulang doctor'.
  In a workspace, use 'ulang run -p NAME' or 'ulang test --workspace'.
  Prefix selectors also work with package commands, e.g. 'ulang -p NAME add numpy'."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, Default, ValueEnum)]
enum Engine {
    #[default]
    Auto,
    Interpreter,
    Bytecode,
}
impl From<Engine> for u_runtime::Engine {
    fn from(engine: Engine) -> Self {
        match engine {
            Engine::Auto => Self::Auto,
            Engine::Interpreter => Self::Interpreter,
            Engine::Bytecode => Self::Bytecode,
        }
    }
}

#[derive(Args, Default)]
struct Execution {
    #[command(flatten)]
    session: packages::Session,
    /// Auto chooses a backend before execution. Bytecode rejects unsupported programs.
    #[arg(long, value_enum, default_value = "auto")]
    engine: Engine,
    /// Trust arbitrary native libraries and their declared C signatures.
    #[arg(long)]
    allow_unsafe_ffi: bool,
    /// Select a virtual environment compatible with the embedded CPython.
    #[cfg(feature = "python")]
    #[arg(long, value_name = "DIRECTORY")]
    python_env: Option<PathBuf>,
    /// Arguments after -- become sys.argv[1:] in the script.
    #[cfg(feature = "python")]
    #[arg(last = true, value_name = "ARGS", allow_hyphen_values = true)]
    arguments: Vec<std::ffi::OsString>,
}

impl Execution {
    fn explicit(&self) -> bool {
        #[cfg(feature = "python")]
        {
            self.python_env.is_some()
        }
        #[cfg(not(feature = "python"))]
        {
            false
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Run a file, inline code, standard input or the nearest project's src/main.u.
    Run {
        #[command(flatten)]
        target: workspace::Project,
        /// Display a final expression as in the REPL. A trailing semicolon silences it.
        #[arg(long)]
        echo: bool,
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        options: Execution,
    },
    /// Explore U in a checked session. Type :help for commands.
    Repl(repl::Options),
    /// Run one test, a directory, or the nearest project's tests in isolated processes.
    Test {
        #[command(flatten)]
        target: workspace::Projects,
        /// Run trusted documentation examples only, equivalent to doc --test.
        #[arg(long, conflicts_with_all = ["allow_unsafe_ffi", "engine", "sync", "frozen", "locked"])]
        #[cfg_attr(feature = "python", arg(conflicts_with_all = ["python_env", "with", "arguments"]))]
        doc: bool,
        /// A .u test file or directory. Defaults to tests/ in the nearest project.
        path: Option<PathBuf>,
        #[command(flatten)]
        options: Execution,
    },
    /// Analyze a file and its imports, a directory, or the whole project.
    Check {
        #[command(flatten)]
        target: workspace::Projects,
        #[command(flatten)]
        source: Source,
        /// Check lowerCamelCase values, UpperCamelCase types and standard member names.
        #[arg(long)]
        style: bool,
        /// Emit a single JSON array of diagnostics with UTF-8 byte offsets.
        #[arg(long, conflicts_with = "short")]
        json: bool,
        /// Print one editor-friendly path:line:column diagnostic per error.
        #[arg(long)]
        short: bool,
    },
    /// Read, search, generate or test API documentation.
    Doc {
        #[command(flatten)]
        target: workspace::Projects,
        #[command(flatten)]
        options: doc::Options,
    },
    /// Show project and Python environment selection without executing code.
    Info {
        /// Inspect this file or directory. Defaults to the current directory.
        path: Option<PathBuf>,
        /// Emit a JSON object for tools.
        #[arg(long)]
        json: bool,
    },
    /// Format .u and .ui files, preserving all literal contents.
    Fmt {
        #[command(flatten)]
        target: workspace::Projects,
        /// File or directory to format. Use - to read stdin and write stdout.
        file: Option<PathBuf>,
        /// List files that would change and fail without writing.
        #[arg(long)]
        check: bool,
    },
    #[command(flatten)]
    Packages(packages::Commands),
    /// Show the embedded Python version, executable and import search path.
    #[cfg(feature = "python")]
    PythonInfo {
        /// Select a virtual environment matching the embedded CPython version.
        #[arg(long, value_name = "DIRECTORY")]
        python_env: Option<PathBuf>,
    },
    /// Generate a Python stub for public U declarations without executing the program.
    ExportPyi {
        /// Checked U source file to expose with ulang.imports.
        #[arg(value_name = "SOURCE.u")]
        file: PathBuf,
        /// Write a new .pyi file. Defaults to standard output.
        #[arg(long, short, value_name = "FILE.pyi")]
        output: Option<PathBuf>,
    },
    /// Generate a U interface. By default this imports the trusted Python module.
    PythonStub {
        /// Python module name, e.g. math or torch.nn.
        module: String,
        /// Parse local .pyi or .py files in an isolated interpreter without importing the module.
        #[arg(long = "static")]
        static_only: bool,
        /// Write to a new .ui file. Default to standard output.
        #[arg(long, short, value_name = "FILE")]
        output: Option<PathBuf>,
        /// Select a Python virtual environment.
        #[arg(long, value_name = "DIRECTORY", conflicts_with = "interpreter")]
        python_env: Option<PathBuf>,
        /// Use a specific executable or command on PATH for this inspection.
        #[arg(long, value_name = "PYTHON")]
        interpreter: Option<PathBuf>,
        /// Limit the inspection subprocess to 1–120 seconds.
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=120))]
        timeout: u64,
    },
}

fn main() -> std::process::ExitCode {
    output::status(dispatch())
}

fn dispatch() -> Result<std::process::ExitCode> {
    let args: Vec<_> = std::env::args_os().collect();
    let (prefix, argv) = workspace::prefix(&args[1..])?;
    let mut parser = Cli::command();
    let matches = match parser.try_get_matches_from_mut(args[..1].iter().chain(argv)) {
        Ok(matches) => matches,
        Err(error) => {
            if error.use_stderr() {
                // Preserve clap's usage status even if stderr is closed.
                let _ = error.print();
            } else {
                output::stdout(error.print())?;
            }
            return Ok(std::process::ExitCode::from(error.exit_code() as u8));
        }
    };
    let cli = Cli::from_arg_matches(&matches).into_diagnostic()?;
    let target = match &cli.command {
        Command::Run { target, .. } => target.target(),
        Command::Test { target, .. }
        | Command::Doc { target, .. }
        | Command::Check { target, .. }
        | Command::Fmt { target, .. } => target.target(),
        _ => None,
    };
    match (prefix, target) {
        (Some(_), Some(_)) => {
            bail!("choose a single package, workspace or manifest selector");
        }
        (Some(prefix), None) => return workspace::dispatch(prefix, argv),
        (None, Some(target)) => {
            return workspace::dispatch(target, &workspace::member_args(&parser, &matches)?);
        }
        (None, None) => {}
    }
    match cli.command {
        Command::Run {
            source,
            options,
            echo,
            ..
        } => return execute::run(source, &options, echo),
        Command::Repl(options) => return repl::run(options),
        Command::Test {
            path, doc: true, ..
        } => doc::test(path),
        Command::Test { path, options, .. } => {
            if let Some(result) = options.session.prepare(
                path.as_deref().unwrap_or(std::path::Path::new(".")),
                options.explicit(),
            )? {
                return Ok(result);
            }
            execute::test(path, &options)
        }
        Command::Check {
            source,
            json,
            short,
            style,
            ..
        } => return diagnostics::check(source, json, short, style),
        Command::Info { path, json } => return info::show(path, json),
        Command::Doc { options, .. } => doc::run(options),
        Command::Fmt { file, check, .. } => files::format(file, check),
        Command::Packages(command) => return command.run(),
        #[cfg(feature = "python")]
        Command::PythonInfo { python_env } => execute::python_info(python_env),
        Command::ExportPyi { file, output } => stub::export(file, output),
        Command::PythonStub {
            module,
            static_only,
            output,
            python_env,
            interpreter,
            timeout,
        } => stub::generate(
            module,
            static_only,
            output,
            python_env,
            interpreter,
            timeout,
        ),
    }
    .map(|_| std::process::ExitCode::SUCCESS)
}
