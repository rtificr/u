//! Entry points with shared project analysis and a separate execution boundary.
mod diagnostics;
mod execute;
mod files;
mod info;
mod output;
mod repl;
mod source;
mod stub;

use clap::{Args, Parser, Subcommand, ValueEnum};
use miette::Result;
use source::Source;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ulang",
    version,
    about = "The U programming language",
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
  ulang repl"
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

#[derive(Subcommand)]
enum Command {
    /// Run a file, inline code, standard input or the nearest project's src/main.u.
    Run {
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
        /// A .u test file or directory. Defaults to tests/ in the nearest project.
        path: Option<PathBuf>,
        #[command(flatten)]
        options: Execution,
    },
    /// Analyze a file and its imports, a directory, or the whole project.
    Check {
        #[command(flatten)]
        source: Source,
        /// Emit a single JSON array of diagnostics with UTF-8 byte offsets.
        #[arg(long, conflicts_with = "short")]
        json: bool,
        /// Print one editor-friendly path:line:column diagnostic per error.
        #[arg(long)]
        short: bool,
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
        /// File or directory to format. Use - to read stdin and write stdout.
        file: Option<PathBuf>,
        /// List files that would change and fail without writing.
        #[arg(long)]
        check: bool,
    },
    /// Create a U project with a runnable example and one test.
    New {
        /// New directory name, e.g. my-app. Start with a lowercase ASCII letter and use lowercase letters, digits, hyphens or underscores.
        name: String,
    },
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
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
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
    match cli.command {
        Command::Run {
            source,
            options,
            echo,
        } => return execute::run(source, &options, echo),
        Command::Repl(options) => return repl::run(options),
        Command::Test { path, options } => execute::test(path, &options),
        Command::Check {
            source,
            json,
            short,
        } => return diagnostics::check(source, json, short),
        Command::Info { path, json } => return info::show(path, json),
        Command::Fmt { file, check } => files::format(file, check),
        Command::New { name } => files::new_project(&name),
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
