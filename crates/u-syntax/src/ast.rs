use crate::{Span, TypeExpr};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Program {
    /// Parsed annotations, including each nested type and its source span.
    pub annotations: Vec<TypeExpr>,
    pub items: Vec<Stmt>,
}
/// A Python-style declaration decorator. `@lang("name")` is the reserved
/// decorator that links a declaration to a runtime intrinsic.
#[derive(Clone, Debug, PartialEq)]
pub struct Decorator {
    pub name: String,
    pub arguments: Vec<Expr>,
    pub factory: bool,
    pub span: Span,
}
/// Static-only declarations supplied by optional `.ui` files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InterfaceProgram {
    /// Parsed annotations, including each nested type and its source span.
    pub annotations: Vec<TypeExpr>,
    pub module: Vec<String>,
    /// The dotted name only, excluding `module` and the trailing separator.
    pub module_span: Span,
    pub items: Vec<InterfaceItem>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum InterfaceItem {
    Function {
        name: String,
        span: Span,
        type_params: Vec<String>,
        params: Vec<(String, String)>,
        /// One entry per parameter. Markers do not introduce parameters.
        param_specs: Vec<ParameterSpec>,
        return_type: String,
    },
    Class {
        name: String,
        span: Span,
        type_params: Vec<String>,
        fields: Vec<(String, String, bool)>,
        /// Full declarations in the same order as `fields`.
        field_spans: Vec<Span>,
        methods: Vec<InterfaceMethod>,
    },
    /// A foreign-module attribute that is readable from U but has no native
    /// implementation. Python inspection uses this for constants, module
    /// objects, and other non-callable values.
    Value {
        name: String,
        span: Span,
        type_name: String,
        constant: bool,
    },
}
/// Parameter binding in an interface or a U function declaration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ParameterKind {
    PositionalOnly,
    #[default]
    PositionalOrNamed,
    KeywordOnly,
    /// One type for each additional positional argument in a host call.
    VarPositional,
    /// One type for each extra named argument in a host call.
    VarKeyword,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParameterSpec {
    pub kind: ParameterKind,
    /// A default is available if omitted. No default value is executed
    /// during parsing, checking or tooling. Variadic parameters always set
    /// this to false and can receive zero or more arguments.
    pub optional: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InterfaceMethod {
    pub name: String,
    pub type_params: Vec<String>,
    pub params: Vec<(String, String)>,
    pub param_specs: Vec<ParameterSpec>,
    pub return_type: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Let {
        name: String,
        annotation: Option<String>,
        value: Expr,
        constant: bool,
        /// `@lang` supplies a runtime-backed standard-library value.
        lang: Option<String>,
        decorators: Vec<Decorator>,
        span: Span,
        public: bool,
    },
    /// A binding that must match the entire shape before any name is defined.
    Unpack {
        pattern: BindingPattern,
        value: Expr,
        constant: bool,
        span: Span,
    },
    /// Stage one tuple pattern, then write to existing mutable names.
    UnpackAssign {
        pattern: BindingPattern,
        value: Expr,
        span: Span,
    },
    Def {
        name: String,
        type_params: Vec<String>,
        params: Vec<Param>,
        /// Omitted `->` means the function explicitly has the unit type `()`.
        return_type: String,
        body: Expr,
        /// `@lang` supplies a runtime-backed standard-library function.
        lang: Option<String>,
        decorators: Vec<Decorator>,
        span: Span,
        public: bool,
    },
    Class {
        name: String,
        superclass: Option<String>,
        type_params: Vec<String>,
        body: Vec<Stmt>,
        /// `@lang` links a runtime-backed standard-library type.
        lang: Option<String>,
        decorators: Vec<Decorator>,
        span: Span,
        public: bool,
    },
    Mod {
        paths: Vec<Vec<String>>,
        decorators: Vec<Decorator>,
        span: Span,
        public: bool,
    },
    ExternC {
        library: String,
        functions: Vec<ForeignFunction>,
        decorators: Vec<Decorator>,
        span: Span,
    },
    Enum {
        name: String,
        type_params: Vec<String>,
        discriminator_type: Option<String>,
        variants: Vec<EnumVariant>,
        methods: Vec<Stmt>,
        decorators: Vec<Decorator>,
        span: Span,
        public: bool,
    },
    Interface {
        name: String,
        type_params: Vec<String>,
        methods: Vec<InterfaceMethod>,
        decorators: Vec<Decorator>,
        span: Span,
        public: bool,
    },
    Impl {
        interface: String,
        interface_args: Vec<String>,
        target: String,
        target_args: Vec<String>,
        body: Vec<Stmt>,
        /// A direct implementation of a `fn(...) -> ...` function interface.
        callable: Option<CallableImpl>,
        decorators: Vec<Decorator>,
        span: Span,
    },
    Use {
        tree: UseTree,
        decorators: Vec<Decorator>,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    /// A suspension point in a generator function. An absent value
    /// yields unit. Delegation always requires an explicit source.
    Yield {
        value: Option<Expr>,
        delegated: bool,
        span: Span,
    },
    Expr(Expr),
}
#[derive(Clone, Debug, PartialEq)]
pub enum UseTree {
    Path {
        path: Vec<String>,
        alias: Option<String>,
    },
    Group {
        path: Vec<String>,
        items: Vec<UseTree>,
    },
    Wildcard {
        path: Vec<String>,
    },
}
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    /// An empty spelling marks an omitted lambda annotation. Explicit `any` is preserved.
    pub annotation: String,
    /// Variadic annotations describe one supplied value, not the local container.
    pub kind: ParameterKind,
    /// Evaluated in the invocation frame when this argument is omitted.
    pub default: Option<Box<Expr>>,
    pub span: Span,
}
impl Param {
    /// Use the dynamic fallback when no contextual type has been inferred.
    pub fn annotation_or_any(&self) -> &str {
        if self.annotation.is_empty() {
            "any"
        } else {
            &self.annotation
        }
    }

    pub fn spec(&self) -> ParameterSpec {
        ParameterSpec {
            kind: self.kind,
            optional: self.default.is_some(),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct CallableImpl {
    pub params: Vec<Param>,
    pub return_type: String,
    pub body: Expr,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ForeignFunction {
    pub name: String,
    /// Symbol name exported by the foreign library. Defaults to `name`.
    pub symbol: String,
    pub params: Vec<String>,
    pub param_names: Vec<String>,
    pub return_type: String,
    pub span: Span,
}
#[derive(Clone, Debug, PartialEq)]
pub struct EnumVariant {
    pub name: String,
    pub kind: EnumVariantKind,
    pub discriminator: Option<EnumDiscriminant>,
    /// The entire declaration, including a discriminator and payload.
    pub declaration_span: Span,
    /// Only the variant name, used for selections and renaming.
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EnumDiscriminant {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
}

/// U enums distinguish payload shape explicitly. Tuple variants carry unnamed
/// values, while field variants carry named values and use named arguments at
/// construction sites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnumVariantKind {
    Unit,
    Tuple(Vec<String>),
    Fields(Vec<(String, String)>),
}

impl EnumVariantKind {
    pub fn arity(&self) -> usize {
        match self {
            Self::Unit => 0,
            Self::Tuple(fields) => fields.len(),
            Self::Fields(fields) => fields.len(),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}
#[derive(Clone, Debug, PartialEq)]
pub enum BindingPattern {
    Name(String, Span),
    Tuple(Vec<BindingPattern>, Span),
    Rest {
        name: String,
        name_span: Span,
        span: Span,
    },
}
impl BindingPattern {
    pub fn span(&self) -> &Span {
        match self {
            Self::Name(_, span) | Self::Tuple(_, span) | Self::Rest { span, .. } => span,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StringPart {
    Text(String),
    Field {
        expr: Box<Expr>,
        format: String,
        format_span: Option<Span>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExceptClause {
    pub selector: Option<Expr>,
    pub binding: Option<(String, Span)>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ComprehensionKind {
    Array,
    Dict(Box<Expr>),
    Generator,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComprehensionClause {
    pub binding: BindingPattern,
    pub iterable: Expr,
    pub filters: Vec<Expr>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Spread {
    Positional,
    Keyword,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallArg {
    /// `...items` expands positional values, `...:options` expands keywords.
    pub spread: Option<Spread>,
    /// A named argument uses `name: value` inside a call expression.
    pub name: Option<String>,
    pub value: Expr,
    pub span: Span,
}
#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Interpolated(Vec<StringPart>),
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Name(String),
    Array(Vec<Expr>),
    Dict(Vec<(Expr, Expr)>),
    Tuple(Vec<Expr>),
    Lambda {
        params: Vec<Param>,
        body: Box<Expr>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    /// At least two comparisons, sharing intermediate operands.
    ComparisonChain {
        first: Box<Expr>,
        rest: Vec<(ComparisonOp, Expr)>,
    },
    Membership {
        needle: Box<Expr>,
        container: Box<Expr>,
        negated: bool,
    },
    Binary {
        left: Box<Expr>,
        op: BinaryOp,
        right: Box<Expr>,
    },
    Assign {
        target: Box<Expr>,
        value: Box<Expr>,
    },
    /// Resolve the target once, before evaluating the right operand.
    CompoundAssign {
        target: Box<Expr>,
        op: BinaryOp,
        value: Box<Expr>,
    },
    Update {
        target: Box<Expr>,
        increment: bool,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    /// The host's ellipsis singleton. Valid only as a complete subscript component.
    Ellipsis,
    /// A subscript component. Omitted bounds remain omitted through lowering.
    Slice {
        start: Option<Box<Expr>>,
        stop: Option<Box<Expr>>,
        step: Option<Box<Expr>>,
    },
    Index {
        target: Box<Expr>,
        index: Box<Expr>,
    },
    Member {
        target: Box<Expr>,
        name: String,
        /// A type-qualified lookup (`Owner::name`) leaves the receiver unbound.
        qualified: bool,
    },
    Block(Vec<Stmt>),
    /// A marked function's brace body, distinct even if it never yields.
    GeneratorBody(Vec<Stmt>),
    If {
        condition: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Option<Box<Expr>>,
    },
    While {
        condition: Box<Expr>,
        body: Box<Expr>,
    },
    Break,
    Continue,
    Raise(Option<Box<Expr>>),
    Try {
        body: Box<Expr>,
        handlers: Vec<ExceptClause>,
        finally: Option<Box<Expr>>,
    },
    With {
        manager: Box<Expr>,
        binding: Option<BindingPattern>,
        body: Box<Expr>,
    },
    Comprehension {
        kind: ComprehensionKind,
        element: Box<Expr>,
        clauses: Vec<ComprehensionClause>,
    },
    For {
        binding: BindingPattern,
        iterable: Box<Expr>,
        body: Box<Expr>,
    },
    Match {
        value: Box<Expr>,
        arms: Vec<MatchArm>,
    },
}
#[derive(Clone, Debug, PartialEq)]
pub struct MatchArm {
    pub tag: String,
    pub bindings: Vec<String>,
    pub body: Expr,
    pub span: Span,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UnaryOp {
    Neg,
    Invert,
    Not,
    Ref,
    Deref,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ComparisonOp {
    Binary(BinaryOp),
    In,
    NotIn,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    MatMul,
    Pow,
    Div,
    FloorDiv,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}
