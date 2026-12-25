//! A checked, append-only source buffer drives one persistent AST interpreter.
//! Earlier functions and callbacks retain their source coordinates. Only the
//! statements appended by the current submission are ever sent for execution.
use crate::output;
use crate::{diagnostics, execute};
use miette::{IntoDiagnostic, Result, miette};
use std::{
    io::{self, IsTerminal},
    path::Path,
    process::ExitCode,
};
use u_project::{Analysis, AnalysisCache, ModulePaths, Overlays};
use u_runtime::{Engine, Interpreter, Value};
use u_syntax::Stmt;

#[derive(clap::Args)]
pub struct Options {
    #[command(flatten)]
    session: crate::packages::Session,
    /// Select a virtual environment compatible with the embedded CPython.
    #[cfg(feature = "python")]
    #[arg(long, value_name = "DIRECTORY")]
    python_env: Option<std::path::PathBuf>,
}

const HELP: &str = "\
Enter U statements or expressions. Open delimiters continue on the next line.
A trailing semicolon hides the result.
  :type EXPR   Show the checked type without evaluating the expression
  :cancel      Discard pending input
  :reset       Clear U bindings and imports (Python stays in this process)
  :help        Show these commands
  :quit        End the session";

#[derive(Default)]
struct History {
    source: String,
    items: Vec<Stmt>,
    failures: Vec<std::ops::Range<usize>>,
    dependencies: Overlays,
    paths: ModulePaths,
    interfaces: ModulePaths,
}

struct Session {
    interpreter: Interpreter,
    #[cfg(feature = "python")]
    initialized: std::rc::Rc<std::cell::Cell<bool>>,
    history: History,
    cache: AnalysisCache,
    needs_reset: bool,
}

impl Session {
    fn new(_file: &Path, _options: &Options) -> Result<Self> {
        let mut interpreter = Interpreter::default();
        interpreter.set_engine(Engine::Interpreter);
        #[cfg(feature = "python")]
        let initialized = execute::install_python(
            &mut interpreter,
            _file,
            Some("-"),
            &crate::Execution {
                python_env: _options.python_env.clone(),
                ..Default::default()
            },
        )?;
        Ok(Self {
            interpreter,
            #[cfg(feature = "python")]
            initialized,
            history: History::default(),
            cache: AnalysisCache::default(),
            needs_reset: false,
        })
    }

    fn analyze(&mut self, file: &Path, source: String) -> Analysis {
        self.cache
            .analyze_repl(file, source, &self.history.failures)
    }

    // The interpreter keeps initialized modules alive. Mixing old values
    // with new declarations or resolving an earlier Python import to U
    // would invalidate the checker contracts on those values.
    fn check_dependencies(&mut self, file: &Path, graph: &Analysis) -> Result<()> {
        for (path, text) in &self.history.dependencies {
            if graph.sources.get(path) != Some(text) {
                return Err(miette!(
                    "{} changed. Use :reset to reload U modules.",
                    path.display()
                ));
            }
        }
        if !self.history.items.is_empty()
            && (self.history.paths != graph.paths || self.history.interfaces != graph.interfaces)
        {
            // A new import can extend these tables. Re-resolve the old
            // source only when the tables actually changed.
            let old = self.analyze(file, self.history.source.clone());
            if old.paths != self.history.paths || old.interfaces != self.history.interfaces {
                return Err(miette!(
                    "an earlier import changed. Use :reset to reload U modules."
                ));
            }
        }
        Ok(())
    }

    fn submit(&mut self, file: &Path, input: &str, query: bool) -> Result<()> {
        if self.needs_reset {
            return Err(miette!(
                "use :reset before continuing after a failed declaration"
            ));
        }
        if file.symlink_metadata().is_ok() || file.with_extension("ui").symlink_metadata().is_ok() {
            return Err(miette!(
                "the virtual REPL filename is occupied in this directory"
            ));
        }
        let graph = self.analyze(file, self.history.source.clone() + input);
        self.check_dependencies(file, &graph)?;
        diagnostics::report(&graph)?;
        let program = graph
            .programs
            .get(file)
            .ok_or_else(|| miette!("missing REPL program"))?;
        let prior = self.history.items.len();
        if !program.items.starts_with(&self.history.items) {
            return Err(miette!(
                "input would change a previous submission. Enter a complete block together."
            ));
        }
        let new = &program.items[prior..];
        if query {
            let [Stmt::Expr(expr)] = new else {
                return Err(miette!(":type expects one expression"));
            };
            let (_, ty) = graph
                .expr_types
                .get(file)
                .and_then(|types| types.iter().rev().find(|(span, _)| *span == expr.span))
                .ok_or_else(|| miette!("no checked type for this expression"))?;
            output::line(ty)?;
            return Ok(());
        }
        if new.is_empty() {
            return Ok(());
        }
        let echo = execute::should_echo(new, input);
        let dependencies = graph
            .sources
            .iter()
            .filter(|(path, _)| *path != file)
            .map(|(path, text)| (path.clone(), text.clone()))
            .collect();
        let paths = graph.paths.clone();
        let interfaces = graph.interfaces.clone();
        let (program, text) = execute::prepare(&mut self.interpreter, file, graph, false)?;
        // Errors cannot roll back mutations, callback registration or imports.
        // Keep every attempted span and dependency, including failed inputs.
        self.history.items = program.items;
        self.history.source = text;
        self.history.dependencies = dependencies;
        self.history.paths = paths;
        self.history.interfaces = interfaces;

        // The entire submission passed checking and native preflight. Track
        // the first failed statement so successful earlier names remain live.
        let result = self.interpreter.run_submission(
            &self.history.items[prior..],
            file.display().to_string(),
            self.history.source.clone(),
        );
        #[cfg(feature = "python")]
        if self.initialized.get() {
            u_python::flush();
        }
        if result.is_ok() {
            output::stdout(self.interpreter.flush_stdout())?;
        }
        match result {
            Ok(Value::Unit) => (),
            Ok(value) if echo => output::line(value.to_string())?,
            Ok(_) => (),
            Err((completed, error)) => {
                if !self.recover(prior + completed) {
                    self.needs_reset = true;
                    return Err(miette::Report::new(error).wrap_err(
                        "A declaration may have run only partly. Use :reset to start a new U session.",
                    ));
                }
                return Err(error.into());
            }
        }
        Ok(())
    }

    fn recover(&mut self, failed: usize) -> bool {
        // These statements publish only after evaluation and validation.
        // Grouped use imports stage all aliases before installing any of them.
        // A public declaration or a multi-step registration can affect the
        // module itself, so don't promise recovery in those cases.
        let end = self.history.items.len();
        match self.history.items[failed] {
            // Neither expression assignments nor staged tuple assignments
            // introduce names. Hide only the unexecuted suffix, if any.
            Stmt::Expr(_) | Stmt::UnpackAssign { .. } if failed + 1 == end => true,
            Stmt::Expr(_)
            | Stmt::UnpackAssign { .. }
            | Stmt::Let { public: false, .. }
            | Stmt::Unpack { .. }
            | Stmt::Use { .. }
            | Stmt::Def { public: false, .. }
            | Stmt::Class { public: false, .. } => {
                self.history.failures.push(failed..end);
                true
            }
            _ => false,
        }
    }
}

#[derive(Default)]
struct Pending {
    text: String,
    query: bool,
    quoted: bool,
}

// A lexical error in a formatted string can stop recovery before the
// enclosing block's closing brace. Mask only the failed token in a temporary
// delimiter probe so subsequent lines stay in the same rejected submission.
// Analysis and execution always receive the original, unmodified buffer.
fn balance_tokens(text: &str) -> Vec<u_syntax::Token> {
    let mut probe = std::borrow::Cow::Borrowed(text);
    let mut tokens = u_syntax::lex_recovering(text);
    while let [.., bad, _eof] = tokens.as_slice()
        && let u_syntax::TokenKind::Invalid(message) = &bad.kind
        && !bad.span.is_empty()
        && bad.span.end < probe.len()
    {
        // A format specifier ending at a quote or newline cannot continue
        // across lines. Close its field in the probe.
        let repair = if message == "unterminated interpolation field" {
            "}"
        } else {
            " "
        };
        probe.to_mut().replace_range(bad.span.clone(), repair);
        tokens = u_syntax::lex_recovering(&probe);
    }
    tokens
}

impl Pending {
    // Re-lex the complete pending block. The lexer knows which delimiters
    // are literal text, including same-quote strings nested inside fields.
    fn append(&mut self, line: &str) -> bool {
        use u_syntax::TokenKind as K;
        self.text.push_str(line);
        self.quoted = false;
        let mut closers = Vec::new();
        let mut has_try = false;
        for token in balance_tokens(&self.text) {
            match &token.kind {
                K::LParen => closers.push(K::RParen),
                K::LBracket => closers.push(K::RBracket),
                K::LBrace => closers.push(K::RBrace),
                K::FStringStart => closers.push(K::FStringEnd),
                K::FStringOpen => closers.push(K::FStringClose),
                close @ (K::RParen | K::RBracket | K::RBrace | K::FStringClose | K::FStringEnd)
                    if closers.pop().as_ref() != Some(close) =>
                {
                    return false;
                }
                K::Try => has_try = true,
                K::Invalid(message)
                    if matches!(
                        message.as_str(),
                        "unterminated string"
                            | "unterminated formatted string"
                            | "unterminated interpolation field"
                    ) =>
                {
                    self.quoted = true;
                    return true;
                }
                // Recovery stops at malformed field boundaries. A later
                // line cannot repair a bad escape or an invalid field token.
                K::Invalid(_) if closers.contains(&K::FStringEnd) => return false,
                _ => (),
            }
        }
        if !closers.is_empty() {
            return true;
        }
        let Err(error) = u_syntax::parse("<repl>", &self.text) else {
            return false;
        };
        // The parser points a missing handler at 'try' itself. Probe with
        // an empty finalizer only for syntax, never for checking or execution.
        error.span.offset() == self.text.len()
            || (has_try && u_syntax::parse("<repl>", &format!("{}finally {{}}", self.text)).is_ok())
    }
}

pub fn run(options: Options) -> Result<ExitCode> {
    let cwd = std::env::current_dir().into_diagnostic()?;
    #[cfg(feature = "python")]
    let explicit = options.python_env.is_some();
    #[cfg(not(feature = "python"))]
    let explicit = false;
    if let Some(result) = options.session.prepare(&cwd, explicit)? {
        return Ok(result);
    }
    let file = u_project::canonical(&cwd).join("<repl>.u");
    let mut session = Session::new(&file, &options)?;
    let stdin = io::stdin();
    let interactive = stdin.is_terminal() && io::stdout().is_terminal();
    if interactive {
        output::line(format_args!(
            "U {}   Enter :help for commands.",
            env!("CARGO_PKG_VERSION")
        ))?;
    }
    let mut pending = Pending::default();
    let mut failed = false;
    loop {
        if interactive {
            output::text(if pending.text.is_empty() {
                "u> "
            } else {
                ".. "
            })?;
        }
        let mut line = String::new();
        if stdin.read_line(&mut line).into_diagnostic()? == 0 {
            if !pending.text.is_empty() {
                return Err(miette!("incomplete U input at end of file"));
            }
            break;
        }
        if !line.ends_with('\n') {
            line.push('\n');
        }
        let trimmed = line.trim();
        if pending.text.is_empty() && trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with(':') && (!pending.quoted || trimmed == ":cancel") {
            let (command, rest) = trimmed
                .split_once(char::is_whitespace)
                .unwrap_or((trimmed, ""));
            let mut query = None;
            match (command, rest.trim()) {
                (":quit", "") => break,
                (":reset", "") => {
                    pending = Pending::default();
                    session = Session::new(&file, &options)?;
                }
                (":help", "") => output::line(HELP)?,
                (":cancel", "") => pending = Pending::default(),
                (":type", expr) if pending.text.is_empty() && !expr.is_empty() => {
                    query = Some(format!("{expr}\n"));
                }
                (":type", _) => {
                    output::diagnostic(format_args!(
                        "Enter :type followed by one expression, outside a pending block."
                    ))?;
                    failed = true;
                }
                _ => {
                    output::diagnostic(format_args!(
                        "Expected a REPL command. Use :help for commands or :cancel to discard pending input."
                    ))?;
                    failed = true;
                }
            }
            let Some(expr) = query else {
                continue;
            };
            pending.query = true;
            line = expr;
        }
        if !pending.append(&line) {
            if let Err(error) = session.submit(&file, &pending.text, pending.query) {
                if output::kind(&error).is_some() {
                    return Err(error);
                }
                output::diagnostic(format_args!("{error:?}"))?;
                failed = true;
            }
            pending = Pending::default();
        }
    }
    Ok(if failed && !interactive {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
