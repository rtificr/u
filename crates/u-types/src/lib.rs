//! Gradual checking for U. Bindings, type declarations and type parameters
//! share the same lexical lifetime. A foreign value is dynamic, an unresolved
//! local is a diagnostic, and a path that returns has the bottom type.
mod aggregates;
mod arguments;
mod calls;
mod conversions;
mod declarations;
mod dispatch;
mod exceptions;
mod expressions;
mod imports;
mod lambdas;
mod model;
mod objects;
mod ordering;
mod patterns;
mod relations;
mod resolve;
mod storage;
mod streams;
mod zip;

pub use calls::{ArgumentMatcher, CallContract};
use miette::{Diagnostic, NamedSource, SourceSpan};
use model::source_name;
pub use model::{Type, parse_type};
pub use resolve::reserved_class_name;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};
pub use storage::StoredCallable;
use thiserror::Error;
use u_syntax::{InterfaceProgram, ParameterKind, ParameterSpec, Program, Span, TypeExpr};

#[derive(Debug, Error, Diagnostic)]
#[error("{message}")]
#[diagnostic(code(u::type_error))]
pub struct TypeError {
    pub message: String,
    #[source_code]
    pub src: NamedSource<String>,
    #[label]
    pub span: SourceSpan,
}

#[derive(Debug, Default)]
pub struct Analysis {
    pub errors: Vec<TypeError>,
    /// Child expressions precede their parents. Individual pattern names
    /// also carry projected types. Spans are UTF-8 byte ranges.
    pub expr_types: Vec<(Span, Type)>,
    /// Spelling suggestions for resolved legacy names, before public types
    /// erase the distinction between standard and local declarations.
    pub preferred_names: HashMap<Span, &'static str>,
    /// Inferred call surfaces, including nested callable alternatives.
    /// These are for tooling. Runtime contracts use the ordinary expr_types.
    pub callable_types: Vec<(Span, Type)>,
    /// Expected types after slot matching and generic inference. Each range
    /// covers the entire `CallArg`, including a supplied keyword label.
    /// Dynamic callees, expansion operands and positional arguments after
    /// an open expansion contribute no entries. Iterable operands of linked
    /// iterator functions use the iteration protocol instead of coercion.
    pub argument_types: Vec<(Span, Type)>,
    /// Instantiated signatures by whole call span. Expansion operands can
    /// supply any number of slots. C arguments require exact numeric types.
    pub call_contracts: HashMap<Span, CallContract>,
    pub exports: ModuleExports,
}

pub fn check(
    program: &Program,
    name: impl Into<String>,
    text: impl Into<String>,
) -> Result<(), TypeError> {
    check_with_interfaces(program, name, text, &[])
}

pub fn check_with_interfaces(
    program: &Program,
    name: impl Into<String>,
    text: impl Into<String>,
    interfaces: &[InterfaceProgram],
) -> Result<(), TypeError> {
    check_module(program, name, text, interfaces, &HashMap::new()).map(|_| ())
}

pub fn check_module(
    program: &Program,
    name: impl Into<String>,
    text: impl Into<String>,
    interfaces: &[InterfaceProgram],
    modules: &HashMap<String, ModuleExports>,
) -> Result<ModuleExports, TypeError> {
    let analysis = analyze_source(program, name.into(), text.into(), interfaces, modules, true);
    match analysis.errors.into_iter().next() {
        Some(error) => Err(error),
        None => Ok(analysis.exports),
    }
}

/// Analyze only the supplied graph. No file loading, host imports or native
/// execution occurs here. A project resolver can share exports between runs.
/// The resolver reports each interface's own diagnostics via `check_interface`.
/// Use `check_with_interfaces` for a standalone checker without a graph.
pub fn analyze(
    program: &Program,
    name: impl Into<String>,
    text: impl Into<String>,
    interfaces: &[InterfaceProgram],
    modules: &HashMap<String, ModuleExports>,
) -> Analysis {
    analyze_source(
        program,
        name.into(),
        text.into(),
        interfaces,
        modules,
        false,
    )
}

fn analyze_source(
    program: &Program,
    name: String,
    text: String,
    interfaces: &[InterfaceProgram],
    modules: &HashMap<String, ModuleExports>,
    report_interface_errors: bool,
) -> Analysis {
    let mut checker = Checker::new(name, text, &program.annotations, false);
    checker.install_modules(interfaces, modules, report_interface_errors);
    checker.items(&program.items);
    checker.finish(false)
}

pub fn check_interface(
    interface: &InterfaceProgram,
    name: impl Into<String>,
    text: impl Into<String>,
) -> Result<(), TypeError> {
    let analysis = imports::interface_analysis(interface, name.into(), text.into());
    analysis.errors.into_iter().next().map_or(Ok(()), Err)
}

#[derive(Clone, Debug, Default)]
pub struct ModuleExports(Arc<Module>);

#[derive(Clone, Debug, Default)]
struct Module {
    /// Public names only. Private shapes are still needed to type the results
    /// of exported functions, but cannot be accessed through this scope.
    scope: Scope,
    shapes: HashMap<String, Arc<Shape>>,
    children: HashMap<String, ModuleExports>,
    foreign: bool,
}

#[derive(Clone, Debug, Default)]
struct Scope {
    values: HashMap<String, Binding>,
    types: HashMap<String, String>,
    generics: HashSet<String>,
    foreign_wildcard: bool,
    // Explicit, unresolved imports only. Values remain dynamic at use sites.
    dynamic_imports: HashMap<String, String>,
    foreign_types: HashMap<String, Option<String>>,
    declared_types: HashSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Binding {
    ty: Type,
    constant: bool,
    // A qualified method has an explicit self slot. Carry this convention
    // through aliases and inferred collections of functions.
    unbound: bool,
    parameters: Vec<String>,
    policy: Policy,
    param_specs: Vec<ParameterSpec>,
    // Equal fn types can hide different positional/keyword conventions.
    // Keep their complete signatures through control-flow joins.
    call_choices: Option<Arc<[Binding]>>,
    // The linked one-argument get returns any. Keep V on the bound
    // method so a second argument can refine the result, even via aliases.
    dict_value: Option<Arc<Type>>,
    variant: Option<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Policy {
    Ordinary,
    Positional,
    ArrayIndex,
    ArraySort,
    DictGet,
    DictFallback,
    DictUpdate,
    StrSplit,
    // A linked positional method taking a single iterable of a known
    // item type. Other Iterable annotations keep nominal checking.
    IterableMethod,
    Fields,
    NativeC,
    Assert,
    Print,
    Len,
    Scalar(ScalarBuiltin),
    Range,
    Iteration,
    Iter,
    Next,
    Map,
    Filter,
    Batched,
    Zip,
    Sorted,
    Reversed,
    Enumerate,
    Sum,
    Extremum,
    Predicate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ScalarBuiltin {
    Int,
    Float,
    Bool,
    Str,
    Abs,
}

impl Binding {
    fn new(ty: Type) -> Self {
        Self::from_storage(ty)
    }

    fn plain(ty: Type) -> Self {
        Self {
            ty,
            constant: true,
            unbound: false,
            parameters: Vec::new(),
            policy: Policy::Ordinary,
            call_choices: None,
            dict_value: None,
            variant: None,
            param_specs: Vec::new(),
        }
    }
    fn function(
        params: Vec<(String, Type)>,
        result: Type,
        parameters: &[String],
        policy: Policy,
    ) -> Self {
        Self {
            ty: Type::Function {
                params,
                result: Box::new(result),
            },
            constant: true,
            unbound: false,
            parameters: parameters.to_owned(),
            policy,
            call_choices: None,
            dict_value: None,
            variant: None,
            param_specs: Vec::new(),
        }
    }
    // Unlike ordinary U parameters, C ABI slots cannot widen integers to
    // floats. Check before a callback projection erases the original type.
    // Generic placeholders are checked again after inference.
    fn native_inputs(ty: &Type, inputs: &[(String, Type)]) -> bool {
        match ty {
            Type::Function { params, .. } => {
                params.len() == inputs.len()
                    && params.iter().zip(inputs).all(|((_, param), (_, item))| {
                        matches!(item, Type::Any | Type::Never | Type::Generic(_)) || param == item
                    })
            }
            Type::Union(choices) => choices.iter().all(|ty| Self::native_inputs(ty, inputs)),
            _ => false,
        }
    }
    /// Project a callable onto a positional contract. Omitted formals must
    /// have defaults, whether the callee lives in U or in the host.
    fn for_callback(mut self, checker: &Checker<'_>, inputs: &[(String, Type)]) -> Option<Self> {
        if self.unbound {
            let ((_, receiver), rest) = inputs.split_first()?;
            let bound = checker.bind_receiver(&self, receiver)?;
            if bound.call_choices.is_some() {
                // Project every specialization against the same arguments.
                // Only the outputs may be joined after all branches accept.
                let hint = Type::Function {
                    params: rest.to_vec(),
                    result: Box::new(Type::Any),
                };
                let output = checker.stream_apply(&bound, &hint, false)?;
                return Some(Self::function(
                    inputs.to_vec(),
                    output,
                    &[],
                    Policy::Positional,
                ));
            }
            let mut projected = bound.for_callback(checker, rest)?;
            let Type::Function { params, .. } = &mut projected.ty else {
                return None;
            };
            params.insert(0, (String::new(), receiver.clone()));
            return Some(projected);
        }
        let arity = inputs.len();
        if self.policy == Policy::NativeC && !Self::native_inputs(&self.ty, inputs) {
            return None;
        }
        if let Policy::Scalar(kind) = self.policy {
            return kind.callback(checker, inputs);
        }
        if self.policy == Policy::Zip {
            return Self::zip_callback(checker, inputs);
        }
        if self.policy.stream() {
            return checker.stream_callback(self.policy, inputs);
        }
        if self.policy == Policy::DictGet {
            if !(1..=2).contains(&arity) || !inputs[0].1.is_key() {
                return None;
            }
            let Type::Function { params, result } = &mut self.ty else {
                return None;
            };
            if let Some((_, fallback)) = inputs.get(1) {
                params.push(("fallback".into(), fallback.clone()));
                **result = self.dict_value.as_deref()?.clone().join(fallback.clone());
            }
            self.dict_value = None;
            self.policy = Policy::Positional;
            return self.ty.within_limits().then_some(self);
        }
        if self.policy == Policy::DictFallback {
            if arity != 2 || !inputs[0].1.is_key() {
                return None;
            }
            self.policy = Policy::Positional;
        }
        if matches!(self.policy, Policy::IterableMethod | Policy::DictUpdate) {
            let [(_, input)] = inputs else { return None };
            let Type::Function { params, .. } = &mut self.ty else {
                return None;
            };
            let [(_, expected)] = params.as_mut_slice() else {
                return None;
            };
            let wanted = checker.iteration_type(expected)?;
            let mut item = checker.iteration_type(input)?;
            if self.policy == Policy::DictUpdate {
                item = checker.update_pair(item).ok()?;
            }
            if !checker.assignable(&wanted, &item) {
                return None;
            }
            *expected = input.clone();
            self.policy = Policy::Positional;
        }
        if self.policy == Policy::Extremum {
            return Self::project_extremum(checker, inputs);
        }
        if self.policy.reduces() {
            self.project_reduction(checker, inputs)?;
        }
        // A callback receiving e.g. [str] can pass that array directly to
        // iter, and the result is an Iterator<str>. No nominal Iterable
        // implementation is required of builtin collections.
        if self.policy.iterates()
            && let Type::Function { params, result } = &mut self.ty
        {
            let mut bindings = HashMap::new();
            for ((name, param), input) in self.parameters.iter().zip(params).zip(inputs) {
                let item = checker.iteration_type(&input.1)?;
                self.policy.check_items(&input.1, &item, false).ok()?;
                bindings.insert(name.clone(), item);
                param.1 = input.1.clone();
            }
            **result = result.substitute(&bindings);
            self.parameters.clear();
            self.policy = Policy::Positional;
        }
        if self.policy == Policy::Range
            && let Type::Function { params, .. } = &mut self.ty
        {
            if !(1..=3).contains(&arity) {
                return None;
            }
            params.resize(arity, ("step".into(), Type::Int));
            self.param_specs.clear();
            self.policy = Policy::Positional;
        }
        if self.policy == Policy::Assert
            && let Type::Function { params, .. } = &mut self.ty
        {
            self.policy = Policy::Positional;
            params.truncate(1);
            if arity == 2 {
                params.push(("message".into(), Type::Str));
            }
        }
        if self.param_specs.is_empty() {
            return Some(self);
        }
        let Type::Function { params, .. } = &mut self.ty else {
            return None;
        };
        let mut projected = Vec::new();
        for (param, spec) in std::mem::take(params).into_iter().zip(&self.param_specs) {
            match spec.kind {
                ParameterKind::VarPositional => {
                    if !param.1.fits_repeated(arity - projected.len()) {
                        return None;
                    }
                    projected.resize(arity, param);
                }
                ParameterKind::VarKeyword => {}
                ParameterKind::KeywordOnly if !spec.optional => return None,
                ParameterKind::KeywordOnly => {}
                _ if projected.len() < arity => projected.push(param),
                _ if !spec.optional => return None,
                _ => {}
            }
        }
        if projected.len() != arity {
            return None;
        }
        *params = projected;
        self.param_specs.clear();
        Some(self)
    }
    fn with_const(mut self, constant: bool) -> Self {
        self.constant = constant;
        self
    }
    /// Preserve a known calling convention on paths that yield the same
    /// callable. The result of a control expression is never itself a place.
    fn join(mut self, mut other: Self) -> Self {
        self.constant = true;
        other.constant = true;
        if self.ty == Type::Never {
            other
        } else if other.ty == Type::Never || self == other {
            self
        } else if self.call_choices.is_some()
            || other.call_choices.is_some()
            || ((matches!(self.ty, Type::Function { .. })
                || matches!(other.ty, Type::Function { .. }))
                && (!self.param_specs.is_empty()
                    || !other.param_specs.is_empty()
                    || self.dict_value != other.dict_value
                    || self.policy != other.policy
                    || self.parameters != other.parameters))
        {
            let mut joined = Self::new(self.ty.clone().join(other.ty.clone()));
            let mut choices = Vec::new();
            for branch in [&self, &other] {
                let alternatives = branch
                    .call_choices
                    .as_deref()
                    .unwrap_or(std::slice::from_ref(branch));
                for alternative in alternatives {
                    if !choices.contains(alternative) {
                        choices.push(alternative.clone());
                    }
                }
            }
            joined.call_choices = Some(choices.into());
            joined
        } else if self.policy == other.policy
            && self.parameters == other.parameters
            && self.param_specs == other.param_specs
            && self.variant == other.variant
        {
            self.ty = self.ty.join(other.ty);
            self
        } else {
            Self::new(self.ty.join(other.ty))
        }
    }
    fn instantiate(&self, owner: &HashMap<String, Type>) -> Self {
        let mut binding = self.clone();
        binding.ty = binding.ty.substitute(owner);
        if let Some(ty) = &self.dict_value {
            binding.dict_value = Some(Arc::new(ty.substitute(owner)));
        }
        if let Some(choices) = &self.call_choices {
            binding.call_choices = Some(
                choices
                    .iter()
                    .map(|choice| choice.instantiate(owner))
                    .collect(),
            );
        }
        binding.parameters.retain(|name| !owner.contains_key(name));
        if matches!(binding.ty, Type::Callable(_) | Type::Union(_))
            && !matches!(self.ty, Type::Union(_))
        {
            // An instantiated field such as Model<F>.transform: F can
            // become an inferred callable, just like an indexed element.
            return Self::new(binding.ty).with_const(binding.constant);
        }
        binding
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Class,
    /// An annotation rooted in a dynamic host import, with no declared API.
    OpaqueHost,
    Enum,
    Interface,
}

#[derive(Clone, Debug)]
struct Shape {
    kind: Kind,
    generics: Vec<String>,
    parent: Option<String>,
    methods: HashMap<String, Binding>,
    fields: HashMap<String, Binding>,
    implementations: HashMap<String, Vec<Type>>,
    callable: Option<Binding>,
    variants: BTreeMap<String, Binding>,
    discriminator: Option<Type>,
    intrinsic: bool,
    foreign: bool,
}

impl Shape {
    fn new(kind: Kind, generics: &[String]) -> Self {
        Self {
            kind,
            generics: generics.to_owned(),
            parent: None,
            methods: HashMap::new(),
            fields: HashMap::new(),
            implementations: HashMap::new(),
            callable: None,
            variants: BTreeMap::new(),
            discriminator: None,
            intrinsic: false,
            foreign: false,
        }
    }
    fn subst(&self, actual: &Type) -> HashMap<String, Type> {
        let args = actual.args();
        self.generics
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), args.get(i).cloned().unwrap_or(Type::Any)))
            .collect()
    }
}

enum Returns {
    Declared(Type),
    // A generator checks each suspended value against its element type.
    // Its exit carries no value, even if the body has a tail expression.
    Generator(Type),
    // A callback's expected result can type a nested lambda without replacing
    // the actual result inferred from all of its reachable returns.
    Lambda { hint: Option<Type>, inferred: Type },
}

impl Returns {
    fn hint(&self) -> Option<&Type> {
        match self {
            Self::Declared(ty) => Some(ty),
            Self::Generator(_) => None,
            Self::Lambda { hint, .. } => hint.as_ref(),
        }
    }
}

const MAX_ERRORS: usize = 64;

struct Checker<'a> {
    name: String,
    text: String,
    annotations: HashMap<String, BTreeMap<usize, &'a TypeExpr>>,
    errors: Vec<TypeError>,
    expr_types: Vec<(Span, Type)>,
    preferred_names: HashMap<Span, &'static str>,
    callable_types: Vec<(Span, Type)>,
    argument_types: Vec<(Span, Type)>,
    call_contracts: HashMap<Span, CallContract>,
    scopes: Vec<Scope>,
    shapes: HashMap<String, Arc<Shape>>,
    modules: HashMap<String, ModuleExports>,
    exports: HashSet<String>,
    returns: Vec<Returns>,
    // The structural validator can see a transfer inside a deferred
    // comprehension, where invocation_scope clears the return stack.
    generator_error_sites: Vec<Span>,
    loop_depth: usize,
    handler_depth: usize,
    depth: usize,
    bootstrap: bool,
}

static CORE: LazyLock<ModuleExports> = LazyLock::new(|| {
    let mut checker = Checker::new("<core>".into(), String::new(), &[], true);
    // Resolve all core signatures once. The ordinary source-checking path and
    // the bootstrap tests also check the bodies with the full prelude in scope.
    let mut programs: Vec<_> = u_syntax::core_programs().iter().collect();
    programs.sort_by_key(|(name, _)| *name != "interfaces.u");
    for (_, program) in programs {
        checker.set_annotations(&program.annotations);
        checker.items(&program.items);
    }
    checker.install_core_aliases();
    let analysis = checker.finish(false);
    assert!(
        analysis.errors.is_empty(),
        "invalid bundled library: {:?}",
        analysis.errors
    );
    analysis.exports
});

impl<'a> Checker<'a> {
    fn new(name: String, text: String, annotations: &'a [TypeExpr], bootstrap: bool) -> Self {
        let core = if bootstrap {
            ModuleExports::default()
        } else {
            CORE.clone()
        };
        let mut checker = Self {
            name,
            text,
            annotations: HashMap::new(),
            errors: Vec::new(),
            expr_types: Vec::new(),
            preferred_names: HashMap::new(),
            callable_types: Vec::new(),
            argument_types: Vec::new(),
            call_contracts: HashMap::new(),
            scopes: vec![core.0.scope.clone(), Scope::default()],
            shapes: core.0.shapes.clone(),
            modules: HashMap::new(),
            exports: HashSet::new(),
            returns: Vec::new(),
            generator_error_sites: Vec::new(),
            loop_depth: 0,
            handler_depth: 0,
            depth: 0,
            bootstrap,
        };
        checker.set_annotations(annotations);
        checker
    }
    fn set_annotations(&mut self, annotations: &'a [TypeExpr]) {
        self.annotations.clear();
        for annotation in annotations {
            self.annotations
                .entry(annotation.to_string())
                .or_default()
                .insert(annotation.span.start, annotation);
        }
    }
    fn finish(mut self, foreign: bool) -> Analysis {
        let mut scope = self.scopes.pop().unwrap_or_default();
        if !self.bootstrap && !foreign {
            scope.types.retain(|name, _| self.exports.contains(name));
            scope.values.retain(|name, _| self.exports.contains(name));
        }
        if !self.bootstrap {
            self.shapes.retain(|id, _| !CORE.0.shapes.contains_key(id));
        }
        let children = scope
            .values
            .values()
            .filter_map(|b| {
                if let Type::Module(id) = &b.ty {
                    self.modules.get(id).map(|m| (id.clone(), m.clone()))
                } else {
                    None
                }
            })
            .collect();
        let exports = ModuleExports(Arc::new(Module {
            scope,
            shapes: self.shapes,
            children,
            foreign,
        }));
        Analysis {
            errors: self.errors,
            expr_types: self.expr_types,
            preferred_names: self.preferred_names,
            callable_types: self.callable_types,
            argument_types: self.argument_types,
            call_contracts: self.call_contracts,
            exports,
        }
    }

    fn error(&mut self, span: &Span, message: impl Into<String>) {
        if self.errors.len() >= MAX_ERRORS {
            return;
        }
        // Interface conformance also runs from a parsed AST alone. Preserve
        // its original byte ranges when there is no source buffer attached.
        let limit = if self.text.is_empty() {
            usize::MAX
        } else {
            self.text.len()
        };
        let start = span.start.min(limit);
        let end = span.end.min(limit).max(start);
        self.errors.push(TypeError {
            message: message.into(),
            src: NamedSource::new(&self.name, self.text.clone()),
            span: (start, end - start).into(),
        });
    }
    fn local(&mut self) -> &mut Scope {
        self.scopes
            .last_mut()
            .expect("the module scope remains active")
    }
    fn scoped<T>(&mut self, check: impl FnOnce(&mut Self) -> T) -> T {
        self.scopes.push(Scope::default());
        let result = check(self);
        self.scopes.pop();
        result
    }
    /// Function bodies, parameter defaults and field initializers execute
    /// later. They cannot transfer control to the defining frame.
    fn invocation_scope<T>(&mut self, check: impl FnOnce(&mut Self) -> T) -> T {
        let loops = std::mem::take(&mut self.loop_depth);
        let handlers = std::mem::take(&mut self.handler_depth);
        let returns = std::mem::take(&mut self.returns);
        let result = self.scoped(check);
        self.returns = returns;
        self.loop_depth = loops;
        self.handler_depth = handlers;
        result
    }
    fn value(&self, name: &str) -> Option<&Binding> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.values.get(name))
    }
    fn lookup(&mut self, name: &str, span: &Span) -> Binding {
        self.value(name).cloned().unwrap_or_else(|| {
            if !self.scopes.iter().any(|s| s.foreign_wildcard) {
                self.error(span, format!("unknown variable `{name}`"));
            }
            Binding::new(Type::Any)
        })
    }
    fn available(&mut self, name: &str, span: &Span) -> bool {
        let local = self.local();
        if local.values.contains_key(name) || local.types.contains_key(name) {
            self.error(
                span,
                format!("duplicate declaration of `{name}` in this scope"),
            );
            false
        } else {
            true
        }
    }
    fn bind(&mut self, name: &str, binding: Binding, span: &Span) {
        if self.available(name, span) {
            self.local().values.insert(name.into(), binding);
        }
    }
    fn publish(&mut self, name: &str, public: bool, span: &Span) {
        if public {
            if self.scopes.len() != 2 {
                self.error(span, "public declarations must be at module scope");
            } else {
                self.exports.insert(name.into());
            }
        }
    }
}
