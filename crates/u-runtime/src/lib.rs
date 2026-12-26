//! U execution engine. Each interpreter owns one prelude, module cache and
//! owner-thread callback context. Dispatch shares the same operations across
//! the AST and bytecode engines.

mod aggregates;
mod arguments;
mod bytecode;
mod call;
mod collect;
mod collection;
mod contract;
mod control;
mod convert;
mod declaration;
mod dispatch;
mod eval;
mod exceptions;
pub mod foreign;
mod formatting;
mod generator;
mod inferred;
mod iterators;
pub mod module;
mod nominal;
mod ops;
mod ordering;
mod place;
mod resolve;
mod value;
mod view;

use arguments::Passing;
use contract::annotation;
pub use foreign::CallbackContext;
use foreign::{CallArgs, CallbackHost, ForeignValue};
use indexmap::IndexMap;
use miette::{Diagnostic, NamedSource, SourceSpan};
use nominal::{Hint, Names};
pub use place::Place;
use place::Slots;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fmt,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use thiserror::Error;
use u_syntax::{BinaryOp, Decorator, Expr, ExprKind, Param, Program, Span, Stmt, UnaryOp, UseTree};
use u_types::Type;
pub use value::*;
pub use view::ArrayView;
use view::ViewSource;

#[derive(Clone, Debug, Error, Diagnostic)]
#[error("{message}")]
pub struct RuntimeError {
    pub message: String,
    /// Set only for failed native print writes. The host chooses how to
    /// report an uncaught error without matching diagnostic text.
    pub stdout_error: Option<std::io::ErrorKind>,
    #[source_code]
    pub src: Arc<NamedSource<String>>,
    #[label]
    pub span: SourceSpan,
    #[related]
    pub trace: Vec<CallSite>,
}

#[derive(Clone, Debug, Error, Diagnostic)]
#[error("{description}")]
pub struct CallSite {
    pub description: String,
    #[source_code]
    pub src: Arc<NamedSource<String>>,
    #[label]
    pub span: SourceSpan,
}

struct Source {
    source: Arc<NamedSource<String>>,
    path: PathBuf,
}

// Synthetic call sites have no filesystem path to resolve. Share immutable
// metadata across invocations and distinguish these sources by identity.
static CALLBACK_SOURCE: std::sync::LazyLock<Source> =
    std::sync::LazyLock::new(|| Source::synthetic("<foreign callback>"));
static ITERATOR_SOURCE: std::sync::LazyLock<Source> =
    std::sync::LazyLock::new(|| Source::synthetic("<foreign iterator>"));

impl Source {
    fn synthetic(name: &'static str) -> Self {
        Self {
            source: Arc::new(NamedSource::new(name, String::new())),
            path: PathBuf::from(name),
        }
    }

    fn new(name: String, text: String) -> Rc<Self> {
        let path = Path::new(&name)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(&name));
        Rc::new(Self {
            source: Arc::new(NamedSource::new(name, text)),
            path,
        })
    }
    fn named(&self) -> Arc<NamedSource<String>> {
        self.source.clone()
    }
    fn span(&self, span: &Span) -> SourceSpan {
        let start = self.source.inner().floor_char_boundary(span.start);
        let end = self.source.inner().ceil_char_boundary(span.end).max(start);
        (start, end - start).into()
    }
    fn error(&self, span: &Span, message: impl Into<String>) -> Signal {
        self.failure(span, message.into(), None)
    }
    fn failure(
        &self,
        span: &Span,
        message: String,
        stdout_error: Option<std::io::ErrorKind>,
    ) -> Signal {
        Signal::Error(Box::new(RuntimeError {
            message,
            stdout_error,
            src: self.named(),
            span: self.span(span),
            trace: vec![],
        }))
    }
    fn at<T>(&self, span: &Span, result: Result<T, String>) -> Outcome<T> {
        result.map_err(|message| self.error(span, message))
    }
}

/// Returns unwind through all expression positions to the innermost function.
/// Diagnostics and returns must never be mistaken for each other.
enum Signal {
    Error(Box<RuntimeError>),
    Return(Value, Span),
    Break(Span),
    Continue(Span),
}
type Outcome<T> = Result<T, Signal>;
impl Signal {
    fn diagnose(self, source: &Source) -> RuntimeError {
        match self {
            Self::Error(err) => *err,
            Self::Break(ref span) | Self::Continue(ref span) | Self::Return(_, ref span) => {
                RuntimeError {
                    message: match self {
                        Self::Break(_) => "break used outside a loop",
                        Self::Continue(_) => "continue used outside a loop",
                        _ => "return used outside a function",
                    }
                    .into(),
                    stdout_error: None,
                    src: source.named(),
                    span: source.span(span),
                    trace: vec![],
                }
            }
        }
    }
    /// Control transfers can only be caught in the lexical scope that
    /// created them. Never let a callee break out of its caller's loop.
    fn boundary(self, source: &Source) -> Self {
        match self {
            Self::Error(_) => self,
            _ => Self::Error(Box::new(self.diagnose(source))),
        }
    }
    fn via(mut self, source: &Source, span: &Span, description: impl Into<String>) -> Self {
        // Bound context and avoid attaching source-less host frames.
        if let Self::Error(error) = &mut self
            && !source.source.inner().is_empty()
            && error.trace.len() < 8
        {
            error.trace.push(CallSite {
                description: description.into(),
                src: source.named(),
                span: source.span(span),
            });
        }
        self
    }
}

#[derive(Clone)]
struct Frame {
    caught: Option<Rc<exceptions::Caught>>,
    env: Env,
    source: Rc<Source>,
    exports: Option<Rc<RefCell<module::Module>>>,
    top_level: bool,
}
impl Frame {
    fn child(&self) -> Self {
        self.child_in(Env::new(Some(self.env.clone())))
    }
    fn child_in(&self, env: Env) -> Self {
        Self {
            caught: self.caught.clone(),
            ..Self::scoped(env, &self.source)
        }
    }
    fn local(env: &Env, source: &Rc<Source>) -> Self {
        Self::scoped(Env::new(Some(env.clone())), source)
    }
    fn capture(&self) -> Self {
        Self::scoped(
            Env::new(Some(self.env.capture(self.top_level))),
            &self.source,
        )
    }
    fn scoped(env: Env, source: &Rc<Source>) -> Self {
        Self {
            env,
            source: source.clone(),
            exports: None,
            top_level: false,
            caught: None,
        }
    }
    fn export(&self, public: bool, name: &str) {
        if public
            && let Some(exports) = &self.exports
            && let Some(binding) = self.env.binding(name)
        {
            exports
                .borrow_mut()
                .export_binding(name.to_owned(), binding);
        }
    }
}

type ForeignLoader = dyn Fn(&str, &Path) -> Result<Value, String>;
type CLoader = dyn Fn(&str, &str, &[String], &str) -> Result<Value, String>;
pub type ModulePaths = HashMap<(PathBuf, Vec<String>), PathBuf>;
/// Ordered, distinct names of checked foreign wildcard imports.
pub type WildcardExports = HashMap<(PathBuf, Vec<String>), Vec<String>>;
pub type ModuleSources = HashMap<PathBuf, (String, Program)>;
pub type ExpressionTypes = HashMap<PathBuf, Vec<(Span, Type)>>;
pub type CallContracts = HashMap<PathBuf, HashMap<Span, u_types::CallContract>>;
type IndexedTypes = inferred::Sites<Type>;

fn index_types(types: ExpressionTypes) -> IndexedTypes {
    types
        .into_iter()
        .map(|(path, entries)| (path, entries.into_iter().collect()))
        .collect()
}

#[derive(Default)]
struct Config {
    roots: Vec<PathBuf>,
    paths: Option<ModulePaths>,
    interfaces: HashSet<(PathBuf, Vec<String>)>,
    wildcard_exports: WildcardExports,
    sources: HashMap<PathBuf, (Rc<Source>, Rc<Program>)>,
    // A boundary may call back into U and replace the graph during
    // narrowing. Snapshot the table, without copying the signature tree.
    inferred: Rc<IndexedTypes>,
    // Replacing a graph invalidates cached loop binding hints, including
    // those held by suspended generators or reentrant embeddings.
    inferred_revision: Rc<()>,
    arguments: Rc<IndexedTypes>,
    call_contracts: inferred::Sites<Rc<u_types::CallContract>>,
    foreign: Option<Rc<ForeignLoader>>,
    exceptions: Option<Rc<dyn foreign::ExceptionHandler>>,
    c: Option<Rc<CLoader>>,
    engine: Engine,
}

/// Automatic dispatch is the default. Explicit modes let embedders compare
/// results without silently falling back from unsupported bytecode programs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Engine {
    #[default]
    Auto,
    Interpreter,
    Bytecode,
}
pub struct Interpreter {
    session: Rc<Session>,
}

struct Session {
    prelude: Env,
    env: Env,
    config: RefCell<Config>,
    modules: RefCell<module::ModuleCache>,
    loading: RefCell<Vec<PathBuf>>,
    foreign_modules: RefCell<HashMap<String, Value>>,
    context: CallbackContext,
    finalizers: RefCell<Vec<fn()>>,
    depth: Cell<usize>,
    stdout_pending: Cell<bool>,
    slots: Slots,
    types: contract::Storage,
    // Keep this last. At teardown roots and caches must drop before a final
    // collection considers which lexical cycles still have external owners.
    heap: collect::Heap,
}
impl Default for Interpreter {
    fn default() -> Self {
        let prelude = Env::new(None);
        let session = Rc::new_cyclic(|weak: &std::rc::Weak<Session>| Session {
            env: Env::new(Some(prelude.clone())),
            prelude,
            config: RefCell::default(),
            modules: RefCell::default(),
            foreign_modules: RefCell::default(),
            loading: RefCell::default(),
            context: CallbackContext(weak.clone()),
            finalizers: RefCell::default(),
            depth: Cell::new(0),
            stdout_pending: Cell::new(false),
            slots: Slots::default(),
            types: contract::Storage::default(),
            heap: collect::Heap::default(),
        });
        session.install_core();
        Self { session }
    }
}

impl Interpreter {
    /// Flush a successful partial print at the host's execution boundary.
    /// A failed write already reached its U exception handler or caller.
    pub fn flush_stdout(&self) -> std::io::Result<()> {
        use std::io::Write;
        if self.session.stdout_pending.replace(false) {
            std::io::stdout().flush()?;
        }
        Ok(())
    }
    pub fn set_engine(&mut self, engine: Engine) {
        self.session.config.borrow_mut().engine = engine;
    }
    pub fn set_module_roots(&mut self, roots: impl IntoIterator<Item = PathBuf>) {
        self.session.config.borrow_mut().roots = roots.into_iter().collect();
    }
    /// Install the resolver's canonical import table. No filesystem probing
    /// occurs for a missing entry. Foreign imports remain the final fallback.
    pub fn set_module_paths(&mut self, paths: ModulePaths) {
        self.session.config.borrow_mut().paths = Some(paths);
    }
    /// Keep declared foreign interfaces distinct from open, dynamically
    /// imported namespaces. The latter can supply host class identities.
    /// Pass the same checked graph used for `set_module_paths`.
    pub fn set_module_interfaces(&mut self, interfaces: ModulePaths) {
        let mut config = self.session.config.borrow_mut();
        config.interfaces = interfaces.into_keys().collect();
        config.wildcard_exports.clear();
    }
    /// A foreign interface can declare a different set of names than the
    /// live module exports dynamically. Install after set_module_interfaces.
    pub fn set_wildcard_exports(&mut self, exports: WildcardExports) {
        self.session.config.borrow_mut().wildcard_exports = exports;
    }
    /// Preserve the checker's inferred contracts for unannotated initializers.
    /// Pass the same canonical paths and source snapshots used for execution.
    pub fn set_expression_types(&mut self, types: ExpressionTypes) {
        let mut config = self.session.config.borrow_mut();
        config.inferred = Rc::new(index_types(types));
        config.inferred_revision = Rc::new(());
    }
    /// Supply checked parameter types keyed by the whole call argument span,
    /// including its optional label. Variadic and keyword arguments each have
    /// their own expected type.
    pub fn set_argument_types(&mut self, types: ExpressionTypes) {
        self.session.config.borrow_mut().arguments = Rc::new(index_types(types));
    }
    /// Install signatures for calls with expansions and exact C arguments.
    pub fn set_call_contracts(&mut self, contracts: CallContracts) {
        self.session.config.borrow_mut().call_contracts = contracts
            .into_iter()
            .map(|(path, entries)| {
                let indexed = entries
                    .into_iter()
                    .map(|(span, contract)| (span, Rc::new(contract)))
                    .collect();
                (path, indexed)
            })
            .collect();
    }
    /// Bind checked source snapshots to their canonical module paths.
    pub fn set_module_sources(&mut self, sources: ModuleSources) {
        self.session.config.borrow_mut().sources = sources
            .into_iter()
            .map(|(path, (text, program))| {
                let source = Source::new(path.display().to_string(), text);
                (path, (source, Rc::new(program)))
            })
            .collect();
    }
    /// Install the same exception adapter used by the foreign module loader.
    pub fn set_exception_handler(&mut self, handler: impl foreign::ExceptionHandler + 'static) {
        self.session.config.borrow_mut().exceptions = Some(Rc::new(handler));
    }

    pub fn set_foreign_module_loader(
        &mut self,
        loader: impl Fn(&str) -> Result<Value, String> + 'static,
    ) {
        self.set_foreign_module_loader_with_source(move |name, _| loader(name));
    }
    /// Resolve an uncached foreign import relative to the source containing
    /// its use statement. Functions retain this path through callback calls.
    pub fn set_foreign_module_loader_with_source(
        &mut self,
        loader: impl Fn(&str, &Path) -> Result<Value, String> + 'static,
    ) {
        self.session.config.borrow_mut().foreign = Some(Rc::new(loader));
    }
    pub fn set_c_function_loader(
        &mut self,
        loader: impl Fn(&str, &str, &[String], &str) -> Result<Value, String> + 'static,
    ) {
        self.session.config.borrow_mut().c = Some(Rc::new(loader));
    }
    pub fn callback_context(&self) -> CallbackContext {
        self.session.context.clone()
    }
    pub fn call_value(&mut self, callable: Value, arguments: CallArgs) -> Result<Value, String> {
        self.session.invoke(callable, arguments)
    }
    pub fn collect_garbage(&self) {
        self.session.heap.collect();
    }
    fn begin_execution(&self) {
        let handler = self.session.config.borrow().exceptions.clone();
        if let Some(handler) = handler {
            handler.begin_execution();
        }
    }

    /// Execute a checked source snapshot as an independent module. Only
    /// public bindings escape, and they stay live as its functions run.
    /// Imported dependencies share this interpreter's module cache.
    pub fn run_module(
        &mut self,
        program: &Program,
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<Rc<RefCell<module::Module>>, RuntimeError> {
        self.begin_execution();
        let source = Source::new(name.into(), text.into());
        self.session.loading.borrow_mut().push(source.path.clone());
        let result = self.session.execute_module(program, source.clone());
        self.session.loading.borrow_mut().pop();
        self.collect_garbage();
        result.map_err(|err| err.diagnose(&source))
    }

    pub fn run(
        &mut self,
        program: &Program,
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<Value, RuntimeError> {
        self.run_frame(name.into(), text.into(), |session, frame| {
            session.execute(program, frame)
        })
    }

    /// Run the newly checked statements of a REPL submission in a single
    /// interpreter frame. On failure, return the number of statements that
    /// completed. The failed statement may have performed side effects.
    /// The caller retains the full source snapshot and its original spans.
    pub fn run_submission(
        &mut self,
        statements: &[Stmt],
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<Value, (usize, RuntimeError)> {
        let mut completed = 0;
        self.run_frame(name.into(), text.into(), |session, frame| {
            if session.config.borrow().engine != Engine::Interpreter {
                return Err(frame
                    .source
                    .error(&(0..0), "REPL submissions require the interpreter"));
            }
            let mut value = Value::Unit;
            for item in statements {
                value = session.items(std::slice::from_ref(item), frame)?;
                completed += 1;
            }
            Ok(value)
        })
        .map_err(|error| (completed, error))
    }

    fn run_frame(
        &mut self,
        name: String,
        text: String,
        evaluate: impl FnOnce(&Session, &Frame) -> Outcome<Value>,
    ) -> Result<Value, RuntimeError> {
        self.begin_execution();
        let source = Source::new(name, text);
        let frame = Frame {
            env: self.session.env.clone(),
            source: source.clone(),
            exports: None,
            top_level: true,
            caught: None,
        };
        self.session.loading.borrow_mut().push(source.path.clone());
        let result = evaluate(&self.session, &frame);
        self.session.loading.borrow_mut().pop();
        self.collect_garbage();
        result.map_err(|err| err.diagnose(&source))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for finalize in self.finalizers.get_mut().drain(..) {
            finalize();
        }
    }
}
impl CallbackHost for Session {
    fn advance(&self, iterator: &Value) -> Result<Option<Value>, String> {
        self.pull(iterator, &ITERATOR_SOURCE, &(0..0))
            .map_err(|signal| callback_error(signal, &ITERATOR_SOURCE))
    }
    fn on_drop(&self, callback: fn()) {
        let mut finalizers = self.finalizers.borrow_mut();
        if !finalizers
            .iter()
            .any(|f| std::ptr::fn_addr_eq(*f, callback))
        {
            finalizers.push(callback);
        }
    }
    fn get_member(&self, value: Value, name: &str) -> Result<Value, String> {
        self.member(value, name, &CALLBACK_SOURCE, &(0..0))
            .map(|v| copy(&v))
            .map_err(|err| err.diagnose(&CALLBACK_SOURCE).message)
    }
    fn set_member(&self, value: Value, name: &str, replacement: Value) -> Result<(), String> {
        Place::field(value, name)?
            .set(self, replacement)
            .map(|_| ())
    }
    fn invoke(&self, callable: Value, mut args: CallArgs) -> Result<Value, String> {
        // An embedding can retain its own native containers between calls.
        for value in args.positional.iter_mut().chain(args.named.values_mut()) {
            value.check_depth()?;
            value.detach();
        }
        let value = self
            .call_for(
                callable,
                args,
                &CALLBACK_SOURCE,
                &(0..0),
                None,
                call::ResultUse::Value,
            )
            .map_err(|signal| callback_error(signal, &CALLBACK_SOURCE));
        self.heap.safepoint();
        value
    }
}

fn callback_error(signal: Signal, source: &Source) -> String {
    let err = signal.diagnose(source);
    let line = err.src.inner()[..err.span.offset()]
        .bytes()
        .filter(|b| *b == b'\n')
        .count()
        + 1;
    format!("{} ({}:{line})", err.message, err.src.name())
}

const NESTING_LIMIT: usize = 96;
struct Depth<'a>(&'a Cell<usize>, usize);
impl Drop for Depth<'_> {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}
impl Session {
    fn enter<'a>(&'a self, source: &Source, span: &Span) -> Outcome<Depth<'a>> {
        self.reserve_depth(1)
            .map_err(|message| source.error(span, message))
    }
    // Calls, contracts and imports each recurse through several evaluator
    // functions. Count that work as well as the expression nesting itself.
    fn reserve_depth(&self, cost: usize) -> Result<Depth<'_>, String> {
        let current = self.depth.get();
        if current + cost > NESTING_LIMIT {
            return Err("U evaluation nesting limit exceeded".into());
        }
        self.depth.set(current + cost);
        Ok(Depth(&self.depth, current))
    }
    fn execute(&self, program: &Program, frame: &Frame) -> Outcome<Value> {
        let engine = self.config.borrow().engine;
        if engine != Engine::Interpreter {
            if let Some(code) = bytecode::compile(self, program, frame) {
                return self.execute_bytecode(&code, frame);
            }
            if engine == Engine::Bytecode {
                return Err(frame
                    .source
                    .error(&(0..0), "program requires the interpreter"));
            }
        }
        self.items(&program.items, frame)
    }
}
