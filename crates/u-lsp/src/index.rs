//! The compiler AST defines declarations and lexical scopes. Tokens supply exact
//! selections (including names inside imports), comments and incomplete call sites.
//! A symbol ID is local to one immutable document snapshot.

use crate::analysis::{self, SymbolKind as Kind, Token, TokenKind, *};
use std::collections::{BTreeMap, HashMap, HashSet};
use u_syntax::{
    BindingPattern, CallArg, ComparisonOp, EnumVariantKind, Expr, ExprKind, Param, ParameterKind,
    ParameterSpec, Program, Span, Spread, Stmt, UseTree,
};

mod generator;
mod signature;

#[derive(Clone, Debug)]
pub struct Parameter {
    pub name: String,
    pub label: String,
    pub kind: ParameterKind,
}

impl Parameter {
    pub(crate) fn sort_options() -> [Self; 2] {
        [("key", "fn(T) -> any = ..."), ("reverse", "bool = false")].map(|(name, ty)| Self {
            name: name.to_owned(),
            label: format!("{name}: {ty}"),
            kind: ParameterKind::KeywordOnly,
        })
    }

    pub(crate) fn named(name: &str, ty: &str, spec: ParameterSpec) -> Self {
        let suffix = if spec.optional { " = ..." } else { "" };
        let prefix = match spec.kind {
            ParameterKind::VarPositional => "*",
            ParameterKind::VarKeyword => "**",
            _ => "",
        };
        Self {
            name: name.to_owned(),
            label: format!("{prefix}{name}: {ty}{suffix}"),
            kind: spec.kind,
        }
    }

    fn source(text: &str, param: &Param) -> Self {
        let mut p = Self::named(
            &param.name,
            param.annotation_or_any(),
            ParameterSpec {
                optional: false,
                ..param.spec()
            },
        );
        if let Some(default) = &param.default {
            let value = text.get(default.span.clone()).unwrap_or("...");
            p.label.push_str(" = ");
            p.label.push_str(value);
        }
        p
    }

    /// Reconstruct a signature when the visible formals differ from the
    /// declaration (a bound method, callable object, or native overload).
    /// Separators have no parameter indices of their own.
    pub fn list(params: &[Self]) -> String {
        let mut labels = Vec::with_capacity(params.len() + 2);
        let mut keyword_only = false;
        for (i, param) in params.iter().enumerate() {
            if param.kind == ParameterKind::KeywordOnly && !keyword_only {
                labels.push("*");
            }
            keyword_only |= matches!(
                param.kind,
                ParameterKind::KeywordOnly | ParameterKind::VarPositional
            );
            labels.push(param.label.as_str());
            if param.kind == ParameterKind::PositionalOnly
                && params
                    .get(i + 1)
                    .is_none_or(|p| p.kind != ParameterKind::PositionalOnly)
            {
                labels.push("/");
            }
        }
        labels.join(", ")
    }

    pub fn accepts_name(&self) -> bool {
        matches!(
            self.kind,
            ParameterKind::PositionalOrNamed | ParameterKind::KeywordOnly
        )
    }
}

#[derive(Clone, Debug)]
pub struct Symbol {
    pub name: String,
    pub kind: Kind,
    pub selection: Span,
    pub range: Span,
    pub scope: Span,
    /// In [f(x) for x in xs ...], the element also sees x. The iterable
    /// and all earlier clauses must still resolve x in the outer scope.
    pub element_scope: Option<Span>,
    pub parent: Option<usize>,
    pub owner: Option<String>,
    pub public: bool,
    pub signature: String,
    pub params: Vec<Parameter>,
    pub documentation: String,
    pub ty: Option<String>,
    pub initializer: Option<Span>,
}

impl Symbol {
    pub fn scope_at(&self, offset: usize) -> Option<&Span> {
        if self.scope.contains(&offset) {
            Some(&self.scope)
        } else {
            self.element_scope.as_ref().filter(|s| s.contains(&offset))
        }
    }
    pub fn visible(&self, offset: usize) -> bool {
        self.owner.is_none() && self.scope_at(offset).is_some()
    }
    pub fn top_level(&self) -> bool {
        self.parent.is_none()
            && self.owner.is_none()
            && !matches!(self.kind, Kind::TypeParameter | Kind::Parameter)
    }
}

impl Index {
    // Decorators are outside the statement span. Keep signature and
    // navigation ranges intact while attaching docs from before the stack.
    fn decorated_docs(&mut self, text: &str, id: usize, decorators: &[u_syntax::Decorator]) {
        if let Some(first) = decorators.first()
            && let Some(docs) = self.documentation(text, first.span.start)
        {
            self.symbols[id].documentation = docs;
        }
    }

    fn record_docs(&mut self, docs: u_syntax::Documentation) -> String {
        self.doc_links
            .extend(docs.links.into_iter().map(|s| (s.start, s.end)));
        docs.text
    }

    fn documentation(&mut self, text: &str, offset: usize) -> Option<String> {
        if let Some(docs) = u_syntax::documentation(text, offset) {
            return Some(self.record_docs(docs));
        }
        // Older U sources and interfaces use a plain block of # comments.
        let start = text[..offset].rfind('\n').map_or(0, |j| j + 1);
        let mut lines = text[..start]
            .lines()
            .rev()
            .map(str::trim)
            .take_while(|line| !line.starts_with("##"))
            .map_while(|line| line.strip_prefix('#').map(str::trim))
            .collect::<Vec<_>>();
        lines.reverse();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

#[derive(Debug)]
pub struct Import {
    pub path: Vec<String>,
    /// Last path segment, distinct from the local `as` binding.
    pub selection: Span,
    /// Exact source for an import action. A grouped branch omits shared
    /// prefixes and includes its own alias. Dynamic imports use the literal.
    pub site: Span,
    pub binding: Option<usize>,
    pub scope: Span,
    pub dynamic: bool,
    pub is_mod: bool,
}

#[derive(Debug)]
pub struct Edge {
    pub target: String,
    pub interface: String,
    pub range: Span,
}

#[derive(Debug)]
pub struct Call {
    pub callee: usize,
    pub parent: Option<usize>,
    pub arguments: Vec<Span>,
}

/// A concrete call slot, with enough source information to distinguish
/// editable arguments from values inside a spread expression.
pub struct Supplied<'a> {
    pub name: Option<&'a str>,
    pub span: &'a Span,
    pub direct: bool,
}

pub struct SuppliedArguments<'a> {
    pub slots: Vec<Supplied<'a>>,
    pub complete: bool,
}

type Actual = (Option<String>, Span);

/// Keep source argument boundaries for signature help. A literal expansion
/// has a statically known shape and can participate in overload matching.
#[derive(Debug)]
pub enum Argument {
    Single(Actual),
    Expanded(Vec<Actual>),
    Dynamic(Spread, Span),
}

impl Argument {
    fn new(arg: &CallArg) -> Self {
        let Some(spread) = arg.spread else {
            return Self::Single((arg.name.clone(), arg.value.span.clone()));
        };
        match (spread, &arg.value.kind) {
            (Spread::Positional, ExprKind::Tuple(items) | ExprKind::Array(items)) => {
                return Self::Expanded(items.iter().map(|v| (None, v.span.clone())).collect());
            }
            (Spread::Keyword, ExprKind::Dict(items)) => {
                let mut values = Vec::new();
                for (key, value) in items {
                    let ExprKind::Str(name) = &key.kind else {
                        return Self::Dynamic(spread, arg.value.span.clone());
                    };
                    values.push((Some(name.clone()), value.span.clone()));
                }
                return Self::Expanded(values);
            }
            _ => {}
        }
        Self::Dynamic(spread, arg.value.span.clone())
    }
}

#[derive(Clone, Debug)]
pub enum Source {
    Value(Span, bool),
    Iteration(Span),
    Context(Span),
    Exception(Option<Span>),
}

/// Tuple coordinates follow the pattern, even when the source length
/// depends on runtime data. A suffix starts at distance one from the end.
#[derive(Clone, Copy, Debug)]
pub enum Projection {
    Front(usize),
    FromEnd(usize),
    Rest { before: usize, after: usize },
}

impl Projection {
    /// Literal slots of one target, before heterogeneous items are joined.
    pub fn select(self, items: &[Span]) -> Option<&[Span]> {
        let index = match self {
            Self::Front(index) => index,
            Self::FromEnd(distance) => items.len().checked_sub(distance)?,
            Self::Rest { before, after } => {
                return items.get(before..items.len().checked_sub(after)?);
            }
        };
        items.get(index..=index)
    }
}

#[derive(Debug)]
pub struct Binding {
    pub source: Source,
    pub path: Vec<Projection>,
}

/// A scalar assignment or one destination of a parallel assignment. Only
/// the target itself and positions after the full RHS see a projected write.
#[derive(Debug)]
pub struct Write {
    pub scope: Span,
    pub value: Span,
    pub element: Option<Box<AssignedElement>>,
}

#[derive(Debug)]
pub struct AssignedElement {
    pub pattern: Span,
    pub name: Span,
    pub path: Vec<Projection>,
}

/// Omitted lambda inputs can be recovered from their enclosing call even
/// when a trailing dot prevents the checker from visiting the callback.
#[derive(Debug)]
pub struct LambdaInput {
    /// Symbol and byte range within its canonical type annotation.
    pub declared: Option<(usize, Span)>,
    pub position: usize,
    pub call: Option<(Span, usize)>,
}

/// Minimal links between expression ranges in one immutable snapshot. Keep
/// these instead of cloning nested AST subtrees for every member access.
#[derive(Debug)]
pub enum Step {
    Integer(i64),
    Call(Span, Vec<Argument>),
    Member(Span, String, bool),
    Index(Span, Span, Option<i64>),
    Binary(u_syntax::BinaryOp, Span, Span),
    Compound(u_syntax::BinaryOp, Span, Span),
    ComparisonChain(Span, Vec<(ComparisonOp, Span)>),
    Unary(u_syntax::UnaryOp, Span),
    Tuple(Vec<Span>),
    Array(Vec<Span>),
    Generator(Span),
    Dict(Vec<Span>, Vec<Span>),
    Join(Vec<Span>),
    Never,
    Interpolated,
    Membership,
    Ellipsis,
    /// None means at least one bound is dynamic. An omitted bound inside
    /// a fixed slice retains its usual direction-dependent default.
    Slice(Option<[Option<i64>; 3]>),
}

fn integer(expr: &Expr) -> Option<i64> {
    match &expr.kind {
        ExprKind::Int(n) => Some(*n),
        ExprKind::Unary {
            op: u_syntax::UnaryOp::Neg,
            expr,
        } => integer(expr)?.checked_neg(),
        _ => None,
    }
}

#[derive(Debug)]
pub enum KeyOwner {
    Subscript(Span),
    Callee(Span),
}

#[derive(Clone, Debug)]
pub enum Operation {
    Unary(u_syntax::UnaryOp, Span),
    Infix(ComparisonOp, Span, Span),
}

#[derive(Debug, Default)]
pub struct Flow {
    pub steps: HashMap<Span, Step>,
    /// A literal can be a key via a subscript or a bound dictionary method.
    /// Resolve aliases and check the receiver's identity at query time.
    pub key_owners: HashMap<Span, KeyOwner>,
    pub ending: HashMap<usize, Span>,
    pub writes: HashMap<usize, Vec<Write>>,
    pub bindings: HashMap<usize, Binding>,
    /// Function -> (slot, declaration, default expression), in evaluation order.
    pub defaults: HashMap<usize, Vec<(usize, usize, Span)>>,
    pub loops: Vec<Span>,
    /// Gaps before statements in blocks which may suspend.
    yield_sites: Vec<Span>,
    pub comprehensions: Vec<Span>,
    pub python_classes: HashMap<usize, crate::subclass::Subclass>,
    pub python_receivers: HashMap<usize, Option<usize>>,
    /// Inferred instance fields are usable only if the owner's import still
    /// resolves to the standard bridge in the current dependency graph.
    pub python_fields: HashMap<usize, usize>,
    /// Inspected __call__ method -> unique forwarding target, for hints only.
    pub python_delegates: HashMap<usize, String>,
    pub returns: HashMap<usize, Vec<Span>>,
    pub generics: HashMap<usize, Vec<String>>,
    /// Token of the callee -> full expression. Also covers grouped or chained calls.
    pub calls: HashMap<usize, Span>,
    pub call_operators: HashMap<usize, usize>,
    pub lambdas: HashMap<Span, (Vec<usize>, Span)>,
    pub lambda_inputs: HashMap<usize, LambdaInput>,
    /// Final variant token -> matched expression. The source can spell
    /// the path with either a final dot or two adjacent colons.
    pub pattern_tags: HashMap<usize, Span>,
    /// Pattern variable -> (variant token, position in the payload).
    pub patterns: HashMap<usize, (usize, usize)>,
}

impl Flow {
    pub fn call_arguments(&self, callee: usize) -> Option<&[Argument]> {
        match self.steps.get(self.calls.get(&callee)?)? {
            Step::Call(_, args) => Some(args),
            _ => None,
        }
    }

    /// Keep the certain prefix for hints. A dynamically sized expansion
    /// prevents checking the arity of the whole call.
    pub fn supplied<'a>(&'a self, call: &'a Call) -> SuppliedArguments<'a> {
        let mut slots = Vec::new();
        let args = self.call_arguments(call.callee).unwrap_or_default();
        for (arg, source) in args.iter().zip(&call.arguments) {
            match arg {
                Argument::Single((name, _)) => slots.push(Supplied {
                    name: name.as_deref(),
                    span: source,
                    direct: true,
                }),
                Argument::Expanded(items) if items.len() <= 256 => {
                    for (name, value) in items {
                        slots.push(Supplied {
                            name: name.as_deref(),
                            span: if name.is_some() { source } else { value },
                            direct: false,
                        });
                    }
                }
                _ => {
                    return SuppliedArguments {
                        slots,
                        complete: false,
                    };
                }
            }
        }
        SuppliedArguments {
            slots,
            complete: args.len() == call.arguments.len(),
        }
    }

    // Find the next contextual tuple field without materializing repeated
    // rows. An unknown prefix supplies no offset for a following callback.
    fn tuple_width(&self, span: &Span, depth: usize) -> Option<usize> {
        if depth >= 32 {
            return None;
        }
        let width = |part: &Span| self.tuple_width(part, depth + 1);
        match self.steps.get(span)? {
            Step::Tuple(items) if !items.is_empty() => Some(items.len()),
            Step::Binary(u_syntax::BinaryOp::Add, left, right) => {
                width(left)?.checked_add(width(right)?)
            }
            Step::Binary(u_syntax::BinaryOp::Mul, left, right) => {
                let repeat = |row: &Span, count: &Span| {
                    let Step::Integer(n) = self.steps.get(count)? else {
                        return None;
                    };
                    let n = usize::try_from(*n).ok().filter(|&n| n != 0)?;
                    width(row)?.checked_mul(n)
                };
                repeat(left, right).or_else(|| repeat(right, left))
            }
            _ => None,
        }
    }

    fn record(&mut self, expr: &Expr) {
        use ExprKind::*;
        let spans = |items: &[Expr]| items.iter().map(|e| e.span.clone()).collect();
        let step = match &expr.kind {
            Member {
                target,
                name,
                qualified,
            } => Step::Member(target.span.clone(), name.clone(), *qualified),
            Call { callee, args } => {
                if let Some(first) = args.first()
                    && first.name.is_none()
                    && first.spread.is_none()
                    && matches!(first.value.kind, Str(_))
                {
                    self.key_owners.insert(
                        first.value.span.clone(),
                        KeyOwner::Callee(callee.span.clone()),
                    );
                }
                Step::Call(
                    callee.span.clone(),
                    args.iter().map(Argument::new).collect(),
                )
            }
            Index { target, index } => {
                if matches!(index.kind, Str(_)) {
                    self.key_owners
                        .insert(index.span.clone(), KeyOwner::Subscript(target.span.clone()));
                }
                Step::Index(target.span.clone(), index.span.clone(), integer(index))
            }
            Int(n) => Step::Integer(*n),
            Unary { expr: arg, op } => integer(expr)
                .map(Step::Integer)
                .unwrap_or_else(|| Step::Unary(*op, arg.span.clone())),
            Binary { left, op, right } => Step::Binary(*op, left.span.clone(), right.span.clone()),
            CompoundAssign { target, op, value } => {
                Step::Compound(*op, target.span.clone(), value.span.clone())
            }
            Comprehension { kind, element, .. } => match kind {
                u_syntax::ComprehensionKind::Array => Step::Array(vec![element.span.clone()]),
                u_syntax::ComprehensionKind::Dict(key) => {
                    Step::Dict(vec![key.span.clone()], vec![element.span.clone()])
                }
                u_syntax::ComprehensionKind::Generator => Step::Generator(element.span.clone()),
            },
            Tuple(items) => Step::Tuple(spans(items)),
            Array(items) => Step::Array(spans(items)),
            Dict(items) => {
                let (keys, values) = items
                    .iter()
                    .map(|(k, v)| (k.span.clone(), v.span.clone()))
                    .unzip();
                Step::Dict(keys, values)
            }
            Interpolated(_) => Step::Interpolated,
            Membership { .. } => Step::Membership,
            ComparisonChain { first, rest } => Step::ComparisonChain(
                first.span.clone(),
                rest.iter()
                    .map(|(op, value)| (*op, value.span.clone()))
                    .collect(),
            ),
            Ellipsis => Step::Ellipsis,
            Slice { start, stop, step } => {
                let bound = |value: &Option<Box<Expr>>| match value {
                    None => Some(None),
                    Some(expr) => integer(expr).map(Some),
                };
                let fixed = || Some([bound(start)?, bound(stop)?, bound(step)?]);
                Step::Slice(fixed())
            }
            Block(items) => match items.last() {
                Some(Stmt::Expr(tail)) => Step::Join(vec![tail.span.clone()]),
                _ => return,
            },
            If {
                then_branch,
                else_branch: Some(other),
                ..
            } => Step::Join(vec![then_branch.span.clone(), other.span.clone()]),
            Try { body, handlers, .. } => Step::Join(
                std::iter::once(body.span.clone())
                    .chain(handlers.iter().map(|handler| handler.body.span.clone()))
                    .collect(),
            ),
            Raise(_) | Break | Continue => Step::Never,
            Match { arms, .. } => {
                Step::Join(arms.iter().map(|arm| arm.body.span.clone()).collect())
            }
            _ => return,
        };
        // In 'a + b.f().', only the postfix expression 'b.f()' is the receiver.
        // Likewise, the final name of a bare tuple has the same endpoint as
        // the entire tuple but must keep its own type for navigation.
        let bare_tuple = matches!(&step, Step::Tuple(items)
            if items.last().is_some_and(|item| item.end == expr.span.end));
        if !bare_tuple
            && !matches!(
                step,
                Step::Binary(..)
                    | Step::Compound(..)
                    | Step::Integer(_)
                    | Step::Unary(..)
                    | Step::Ellipsis
                    | Step::Slice(_)
                    | Step::Never
                    | Step::Membership
                    | Step::ComparisonChain(..)
            )
        {
            self.ending.insert(expr.span.end, expr.span.clone());
        }
        self.steps.insert(expr.span.clone(), step);
    }
}

#[derive(Debug, Default)]
pub struct Index {
    pub tokens: Vec<Token>,
    pub symbols: Vec<Symbol>,
    pub names: HashMap<String, Vec<usize>>,
    pub imports: Vec<Import>,
    pub import_tokens: HashMap<usize, usize>,
    pub declarations: HashMap<usize, usize>,
    /// Source byte ranges only. Keep doc links separate from lexical
    /// occurrences and resolve each against the current dependency snapshot.
    pub doc_links: BTreeMap<usize, usize>,
    pub edges: Vec<Edge>,
    pub calls: Vec<Call>,
    pub named_args: HashMap<usize, usize>,
    pub receivers: HashMap<usize, Span>,
    /// Dots masked by recovery stay available for completion at the dot.
    /// The following token starts a new expression, never a member name.
    pub masked_dots: Vec<usize>,
    /// The parser's repaired U input, for consumers that need the same
    /// incomplete tree. Keep the original tokens for all source positions.
    pub recovered: Option<Box<str>>,
    pub writes: HashSet<usize>,
    pub pairs: HashMap<usize, usize>,
    pub shifts: HashSet<usize>,
    pub operators: HashMap<usize, Operation>,
    pub is_interface: bool,
    pub complete: bool,
    pub module_name: Option<String>,
    /// A module header names the interface itself, not one of its exports.
    pub module_span: Option<Span>,
    pub type_tokens: HashSet<usize>,
    pub linked: HashSet<usize>,
    pub flow: Flow,
}

#[derive(Clone)]
struct Scope {
    span: Span,
    parent: Option<usize>,
    owner: Option<String>,
}

#[derive(Clone, Copy)]
enum Expected {
    Value,
    Return,
    Yield,
    Delegate,
}

impl Scope {
    fn nested(&self, span: &Span) -> Self {
        Self {
            span: span.clone(),
            parent: self.parent,
            owner: None,
        }
    }
}

impl Index {
    pub fn new(text: &str, program: Option<&Program>) -> Self {
        let tokens = analysis::lex(text);
        let first = tokens.iter().find(|t| t.kind != TokenKind::Comment);
        let is_interface = first.is_some_and(|t| t.text == "module");
        let mut this = Self {
            tokens,
            is_interface,
            complete: true,
            ..Self::default()
        };
        this.match_pairs();
        if let Some(docs) = u_syntax::module_documentation(text) {
            this.record_docs(docs);
        }
        let scope = Scope {
            span: 0..text.len() + 1,
            parent: None,
            owner: None,
        };
        if is_interface {
            match u_syntax::parse_interface("<editor>", text) {
                Ok(program) => this.interface_program(text, &scope, program),
                Err(_) => this.complete = false,
            }
        } else if let Some(program) = program {
            this.annotations(&program.annotations);
            this.statements(text, &scope, &program.items);
            this.index_subclass_fields(program);
        } else {
            let (program, errors) = u_syntax::parse_recovering("<editor>", text);
            this.complete = errors.is_empty();
            this.annotations(&program.annotations);
            this.statements(text, &scope, &program.items);
            this.index_subclass_fields(&program);
        }
        this
    }

    pub fn from_interface(text: &str, program: u_syntax::InterfaceProgram) -> Self {
        let mut index = Self {
            tokens: analysis::lex(text),
            is_interface: true,
            complete: true,
            ..Self::default()
        };
        index.match_pairs();
        if let Some(docs) = u_syntax::module_documentation(text) {
            index.record_docs(docs);
        }
        let scope = Scope {
            span: 0..text.len() + 1,
            parent: None,
            owner: None,
        };
        index.interface_program(text, &scope, program);
        index
    }

    /// Recover declarations inside half-written expressions. Keep the user's
    /// exact tokens for feature queries. Only the parser sees the masked
    /// suffixes and synthetic closers. Never authorize a new import this way.
    pub fn incomplete(text: &str, program: &Program) -> Self {
        let mut original = Self::new(text, Some(program));
        original.complete = false;
        let mut repaired = text.to_owned();
        // Keep complete literal closing delimiters. An unfinished field
        // can be nested in a raw or triple-quoted formatted string.
        let mut stack: Vec<&str> = Vec::new();
        for (i, token) in original.tokens.iter().enumerate() {
            let next = original.tokens.get(i + 1);
            match token.kind {
                // A dangling delegation has no operand yet. Keep its prefix as
                // a bare yield for the parser, at exactly the original offsets.
                // Only an actual Yield node can make either word a keyword.
                TokenKind::Ident
                    if token.text == "from"
                        && i > 0
                        && original.token(i - 1) == "yield"
                        && !text[original.tokens[i - 1].span.end..token.span.start]
                            .contains(['\n', '\r'])
                        && next.is_none_or(|next| {
                            matches!(next.kind, TokenKind::Punct('}' | ';') | TokenKind::Comment)
                                || text[token.span.end..next.span.start].contains(['\n', '\r'])
                        }) =>
                {
                    repaired.replace_range(token.span.clone(), "    ");
                }
                TokenKind::Punct('.') if i > 0 => {
                    if next.is_none_or(|next| {
                        matches!(
                            next.kind,
                            TokenKind::Punct('}' | ')' | ']' | ',' | ';')
                                | TokenKind::Comment
                                | TokenKind::Field('}')
                        ) || next.kind == TokenKind::String && next.text.starts_with(':')
                            || stack.last().copied() == Some("}") && next.text == ":"
                            || matches!(stack.last().copied(), Some("]" | "}" | ")"))
                                && token.span.end < next.span.start
                                && matches!(next.text.as_str(), "for" | "if")
                            || text[token.span.end..next.span.start].contains(['\n', '\r'])
                    }) {
                        original.masked_dots.push(i);
                        repaired.replace_range(token.span.clone(), " ");
                    }
                }
                TokenKind::String
                    if next.is_none()
                        && token.span.end == text.len()
                        && i > 0
                        && matches!(original.token(i - 1), "[" | "(")
                        && token.text.len() <= 2048
                        && !token.text.contains(['\n', '\r']) =>
                {
                    // Keep the receiver of a partially typed lookup such as
                    // batch().get("la or rows[0]["la. The original token
                    // remains unterminated for completion's replacement edit.
                    let literal = token.text.strip_prefix(['r', 'R']).unwrap_or(&token.text);
                    if let Some(quote @ ('\'' | '"')) = literal.chars().next()
                        && !literal.starts_with(&quote.to_string().repeat(3))
                        && matches!(
                            u_syntax::lex_recovering(&token.text).first().map(|t| &t.kind),
                            Some(u_syntax::TokenKind::Invalid(message)) if message == "unterminated string"
                        )
                    {
                        repaired.push(quote);
                    }
                }
                TokenKind::FStringStart => {
                    if stack.len() >= 128 {
                        return original;
                    }
                    let delimiter = token.text.trim_start_matches(['f', 'F', 'r', 'R']);
                    stack.push(delimiter);
                }
                TokenKind::FStringEnd if stack.last().copied() == Some(token.text.as_str()) => {
                    stack.pop();
                }
                TokenKind::Punct(c @ ('(' | '[' | '{')) | TokenKind::Field(c @ '{') => {
                    // Limit recovery work on deep, unbalanced token streams.
                    if stack.len() >= 128 {
                        return original;
                    }
                    stack.push(match c {
                        '(' => ")",
                        '[' => "]",
                        _ => "}",
                    });
                }
                TokenKind::Punct(')' | ']' | '}') | TokenKind::Field('}') => {
                    let c = token.text.as_str();
                    // An unfinished call just before the next block boundary.
                    // Borrow one ASCII space or newline for a closing token.
                    while stack.last().is_some_and(|&expected| expected != c) && stack.contains(&c)
                    {
                        let insert = token.span.start;
                        let Some(at) = repaired[..insert]
                            .trim_end_matches([')', ']'])
                            .len()
                            .checked_sub(1)
                        else {
                            break;
                        };
                        if !repaired.as_bytes()[at].is_ascii_whitespace() {
                            break;
                        }
                        let close = stack.last().unwrap();
                        if close.len() != 1 {
                            break;
                        }
                        repaired.replace_range(at..at + 1, close);
                        stack.pop();
                    }
                    if stack.last() == Some(&c) {
                        stack.pop();
                    }
                }
                TokenKind::Punct(':')
                    if stack.last().copied() == Some(")")
                        && next.is_none_or(|t| {
                            matches!(t.kind, TokenKind::Punct(')' | '}' | ','))
                        }) =>
                {
                    repaired.replace_range(token.span.clone(), " ");
                }
                _ => {}
            }
        }
        if !stack.is_empty() && stack.len() <= 128 {
            if original
                .tokens
                .last()
                .is_some_and(|t| t.kind == TokenKind::Comment)
            {
                repaired.push('\n');
            }
            for closer in stack.into_iter().rev() {
                repaired.push_str(closer);
            }
        }
        if repaired == text {
            return original;
        }
        let (program, _) = u_syntax::parse_recovering("<completion>", &repaired);
        let mut candidate = Self::new(text, Some(&program));
        candidate.complete = false;
        // No edit or range in the document may refer to the appended text.
        for s in &mut candidate.symbols {
            s.range.end = s.range.end.min(text.len());
        }
        for call in &mut candidate.calls {
            call.arguments.retain(|arg| arg.end <= text.len());
        }
        if candidate.imports.iter().all(|import| {
            original.imports.iter().any(|old| {
                old.selection == import.selection
                    && old.site == import.site
                    && old.path == import.path
                    && old.dynamic == import.dynamic
                    && old.is_mod == import.is_mod
            })
        }) {
            candidate.masked_dots = original.masked_dots;
            if !candidate.imports.is_empty() {
                candidate.recovered = Some(repaired.into_boxed_str());
            }
            candidate
        } else {
            original
        }
    }

    fn match_pairs(&mut self) {
        let mut stack = Vec::new();
        for (i, t) in self.tokens.iter().enumerate() {
            if let TokenKind::Punct(c) | TokenKind::Field(c) = t.kind {
                match c {
                    '(' | '[' | '{' => stack.push((c, i)),
                    ')' | ']' | '}' => {
                        if let Some((opening, j)) = stack.pop()
                            && matches!((opening, c), ('(', ')') | ('[', ']') | ('{', '}'))
                        {
                            self.pairs.insert(i, j);
                            self.pairs.insert(j, i);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn first(&self, offset: usize) -> usize {
        self.tokens.partition_point(|t| t.span.end <= offset)
    }

    pub fn before(&self, offset: usize) -> Option<usize> {
        self.tokens
            .partition_point(|t| t.span.start < offset)
            .checked_sub(1)
    }

    pub fn identifier(&self, offset: usize) -> Option<usize> {
        let i = self.first(offset);
        if let Some(t) = self.tokens.get(i)
            && t.kind == TokenKind::Ident
            && t.span.contains(&offset)
        {
            return Some(i);
        }
        let i = i.checked_sub(1)?;
        let t = &self.tokens[i];
        (t.kind == TokenKind::Ident && t.span.end == offset).then_some(i)
    }

    pub fn is_member(&self, i: usize) -> bool {
        i > 0
            && (self.token(i - 1) == "." && self.masked_dots.binary_search(&(i - 1)).is_err()
                || self.double_colon(i - 1) && self.receivers.contains_key(&i))
    }

    /// The parser distinguishes qualification from the two colons of a
    /// slice. Only use the raw tokens for a trailing completion request.
    pub fn double_colon(&self, i: usize) -> bool {
        i >= 2
            && self.token(i) == ":"
            && self.token(i - 1) == ":"
            && self.tokens[i - 1].span.end == self.tokens[i].span.start
            && self.tokens[i - 2].kind == TokenKind::Ident
            && (!self.complete || self.receivers.contains_key(&(i + 1)))
    }

    /// A dangling `Option::` has no parsed tag yet. Restrict suggestions to
    /// variants only at an arm boundary inside a recognizable match body.
    pub(crate) fn variant_position(&self, text: &str, dot: usize) -> bool {
        if self.flow.pattern_tags.contains_key(&(dot + 1)) {
            return true;
        }
        if self.complete {
            return false;
        }
        let Some(mut start) = dot.checked_sub(if self.double_colon(dot) { 2 } else { 1 }) else {
            return false;
        };
        let limit = start.saturating_sub(128);
        while start >= limit + 2 && self.token(start - 1) == "." {
            start -= 2;
        }
        if start == 0 {
            return false;
        }
        let before = &self.tokens[start - 1];
        let new_line = text
            .get(before.span.end..self.tokens[start].span.start)
            .is_some_and(|gap| gap.contains(['\r', '\n']));
        if before.text == ":" || !new_line && !matches!(before.text.as_str(), "{" | ";" | "}") {
            return false;
        }
        let mut body = false;
        while start > limit {
            start -= 1;
            match self.token(start) {
                "match" => return body,
                "{" if !body => body = true,
                "{" | "fn" => break,
                ";" if body => break,
                ")" | "]" | "}" => {
                    let Some(&open) = self.pairs.get(&start) else {
                        break;
                    };
                    start = open;
                }
                _ => (),
            }
        }
        false
    }

    pub fn token(&self, i: usize) -> &str {
        self.tokens.get(i).map_or("", |t| &t.text)
    }

    pub fn named<'a>(&'a self, name: &str) -> impl Iterator<Item = usize> + 'a {
        self.names.get(name).into_iter().flatten().copied()
    }

    pub fn local(&self, name: &str, offset: usize) -> Option<usize> {
        self.named(name)
            .filter_map(|id| {
                let s = &self.symbols[id];
                let scope = s.scope_at(offset)?;
                s.owner.is_none().then_some((
                    (scope.start, std::cmp::Reverse(scope.end), s.selection.start),
                    id,
                ))
            })
            .max()
            .map(|(_, id)| id)
    }

    /// Incomplete selectors can lack an AST. The dotted name following
    /// except denotes an exception class, so avoid inserting constructor ().
    pub fn exception_selector(&self, start: usize) -> bool {
        let mut head = self.first(start);
        while head >= 2 && self.is_member(head) && self.tokens[head - 2].kind == TokenKind::Ident {
            head -= 2;
        }
        head > 0 && self.token(head - 1) == "except"
    }

    pub fn in_loop(&self, offset: usize) -> bool {
        let Some(body) = self
            .flow
            .loops
            .iter()
            .filter(|body| body.contains(&offset))
            .max_by_key(|body| body.start)
        else {
            return false;
        };
        !self.symbols.iter().any(|item| {
            item.kind.is_function() && item.range.start > body.start && item.range.contains(&offset)
        }) && !self
            .flow
            .lambdas
            .keys()
            .any(|lambda| lambda.start >= body.start && lambda.contains(&offset))
            && !self
                .flow
                .comprehensions
                .iter()
                .any(|result| result.start >= body.start && result.contains(&offset))
    }

    pub fn enclosing(&self, offset: usize) -> Option<usize> {
        self.symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.range.contains(&offset) && (s.kind.is_function() || s.kind.is_type())
            })
            .min_by_key(|(_, s)| s.range.len())
            .map(|(id, _)| id)
    }

    pub(crate) fn find(&self, name: &str, span: &Span) -> Option<usize> {
        (self.first(span.start)..self.tokens.len())
            .take_while(|&i| self.tokens[i].span.start < span.end)
            .find(|&i| self.token(i) == name)
    }

    fn match_tag(&mut self, arm: &u_syntax::MatchArm, value: &Span) -> Option<usize> {
        let mut start = arm.span.start;
        let mut tag: Option<usize> = None;
        // MatchArm::tag is normalized, so its byte length cannot locate
        // either the final variant or the first binding in the source.
        for name in arm.tag.split('.') {
            let token = self.find(name, &(start..arm.body.span.start))?;
            if let Some(previous) = tag {
                self.receivers
                    .insert(token, self.tokens[previous].span.clone());
            }
            start = self.tokens[token].span.end;
            tag = Some(token);
        }
        let tag = tag?;
        if arm.tag != "_" {
            self.flow.pattern_tags.insert(tag, value.clone());
        }
        Some(tag)
    }

    fn declare(
        &mut self,
        text: &str,
        scope: &Scope,
        token: usize,
        kind: Kind,
        range: Span,
        public: bool,
    ) -> usize {
        let documentation = if matches!(kind, Kind::Parameter | Kind::TypeParameter) {
            String::new()
        } else {
            self.documentation(text, range.start).unwrap_or_default()
        };
        let t = &self.tokens[token];
        let id = self.symbols.len();
        self.names.entry(t.text.clone()).or_default().push(id);
        self.declarations.insert(token, id);
        self.symbols.push(Symbol {
            name: t.text.clone(),
            kind,
            selection: t.span.clone(),
            range,
            scope: scope.span.clone(),
            element_scope: None,
            parent: scope.parent,
            owner: scope.owner.clone(),
            public,
            signature: t.text.clone(),
            params: vec![],
            documentation,
            ty: None,
            initializer: None,
        });
        id
    }

    fn type_parameters(&mut self, text: &str, id: usize, token: usize) {
        if self.token(token + 1) != "<" {
            return;
        }
        let span = self.symbols[id].range.clone();
        let scope = Scope {
            span: span.clone(),
            parent: Some(id),
            owner: None,
        };
        for i in token + 2..self.tokens.len() {
            let t = &self.tokens[i];
            if t.span.start >= span.end || matches!(t.text.as_str(), ">" | "(" | "{") {
                break;
            }
            if t.kind == TokenKind::Ident {
                self.flow
                    .generics
                    .entry(id)
                    .or_default()
                    .push(t.text.clone());
                self.declare(text, &scope, i, Kind::TypeParameter, t.span.clone(), false);
            }
        }
    }

    fn parameters(&mut self, text: &str, scope: &Scope, params: &[Param]) {
        let mut preceding = Vec::<usize>::new();
        for (slot, p) in params.iter().enumerate() {
            if let Some(i) = self.find(&p.name, &p.span) {
                let id = self.declare(text, scope, i, Kind::Parameter, p.span.clone(), false);
                let symbol = &mut self.symbols[id];
                // Variadic annotations constrain each incoming argument. In
                // the body and later defaults the binding is a collection.
                let local = match p.kind {
                    ParameterKind::VarPositional => Some(format!("[{}]", p.annotation)),
                    ParameterKind::VarKeyword => Some(format!("dict<str, {}>", p.annotation)),
                    _ => None,
                };
                symbol.signature = match &local {
                    Some(ty) => format!("{}: {ty}", p.name),
                    None => Parameter::source(text, p).label,
                };
                symbol.ty =
                    local.or_else(|| (!p.annotation.is_empty()).then(|| p.annotation.clone()));
                if p.annotation.is_empty() {
                    self.flow.lambda_inputs.insert(
                        id,
                        LambdaInput {
                            declared: None,
                            position: slot,
                            call: None,
                        },
                    );
                }
                // Previous formals are visible in a default, never the current
                // or later formal, even when it shadows an outer binding.
                if let Some(default) = &p.default {
                    for earlier in preceding.drain(..) {
                        self.symbols[earlier].scope.start = default.span.start;
                    }
                    if let Some(function) = scope.parent {
                        self.flow.defaults.entry(function).or_default().push((
                            slot,
                            id,
                            default.span.clone(),
                        ));
                    }
                    self.expression(text, &scope.nested(&default.span), default);
                    self.expected_lambdas(id, default, Expected::Value, &[]);
                }
                preceding.push(id);
            }
        }
    }

    /// Keep just the spans of declared input types for inferred callback
    /// parameters. A repaired expression has no checker result. Reuse the
    /// indexed result edges so conditions, cleanup and map keys never acquire
    /// the expected type of a result expression.
    fn expected_lambdas(
        &mut self,
        owner: usize,
        expr: &Expr,
        context: Expected,
        path: &[Projection],
    ) {
        let symbol = &self.symbols[owner];
        let Some(annotation) = symbol.ty.as_deref() else {
            return;
        };
        if self.flow.lambda_inputs.is_empty()
            || !annotation.contains("fn(")
            || annotation.len() > 4096
        {
            return;
        }
        let Ok(tree) = u_syntax::parse_type_expr(annotation) else {
            return;
        };
        use u_syntax::TypeExprKind as T;
        let expected = match (&tree.kind, context) {
            // A return in a let-bound closure uses its result annotation.
            (T::Function(_, result), Expected::Return) if !symbol.kind.is_function() => {
                result.as_ref()
            }
            (_, Expected::Return) if !symbol.kind.is_function() => return,
            (T::Named(name, args), Expected::Yield | Expected::Delegate)
                if name == "Iterator" && args.len() == 1 =>
            {
                &args[0]
            }
            (_, Expected::Yield | Expected::Delegate) => return,
            _ => &tree,
        };
        let flow = &mut self.flow;
        // Parallel assignments can supply different callback contracts to
        // neighboring slots. A rest binding supplies its array element type.
        let mut spans = std::slice::from_ref(&expr.span);
        let mut expected = expected;
        for step in path {
            let [span] = spans else { return };
            let Some(Step::Array(items) | Step::Tuple(items)) = flow.steps.get(span) else {
                return;
            };
            let Some(selection) = step.select(items) else {
                return;
            };
            spans = selection;
            if matches!(step, Projection::Rest { .. }) {
                let T::Array(element) = &expected.kind else {
                    return;
                };
                expected = element;
            }
        }
        if matches!(context, Expected::Delegate) {
            // As in check_yield, each literal slot must match the yielded type.
            let Some(Step::Array(items) | Step::Tuple(items)) = flow.steps.get(&expr.span) else {
                return;
            };
            spans = items;
        }
        // The offset advances only along concatenations of fixed tuples.
        // Repetition types the source literal against the first copy.
        let mut pending: Vec<_> = spans.iter().map(|span| (span, expected, 0usize)).collect();
        while let Some((span, ty, offset)) = pending.pop() {
            if let Some((ids, body)) = flow.lambdas.get(span) {
                if let T::Function(inputs, result) = &ty.kind
                    && inputs.len() == ids.len()
                {
                    for (id, field) in ids.iter().zip(inputs) {
                        if let Some(input) = flow.lambda_inputs.get_mut(id) {
                            input.declared = Some((owner, field.span.clone()));
                        }
                    }
                    pending.push((body, result, 0));
                }
                continue;
            }
            match (flow.steps.get(span), &ty.kind) {
                (Some(Step::Join(arms)), _) => {
                    pending.extend(arms.iter().map(|arm| (arm, ty, offset)))
                }
                (Some(Step::Binary(u_syntax::BinaryOp::Add, left, right)), T::Tuple(fields)) => {
                    pending.push((left, ty, offset));
                    if let Some(next) = flow
                        .tuple_width(left, 0)
                        .and_then(|n| offset.checked_add(n))
                        && next < fields.len()
                    {
                        pending.push((right, ty, next));
                    }
                }
                (
                    Some(Step::Binary(u_syntax::BinaryOp::Mul, left, right)),
                    T::Tuple(_) | T::Array(_),
                )
                | (Some(Step::Binary(u_syntax::BinaryOp::Add, left, right)), T::Array(_)) => {
                    pending.push((left, ty, offset));
                    pending.push((right, ty, offset));
                }
                (Some(Step::Array(items)), T::Array(item)) => {
                    pending.extend(items.iter().map(|span| (span, item.as_ref(), 0)));
                }
                (Some(Step::Tuple(items)), T::Tuple(fields)) => pending.extend(
                    items
                        .iter()
                        .zip(fields.iter().skip(offset))
                        .map(|(span, ty)| (span, ty, 0)),
                ),
                (Some(Step::Dict(_, values)), T::Named(name, args))
                    if matches!(name.as_str(), "dict" | "Dict") && args.len() == 2 =>
                {
                    pending.extend(values.iter().map(|span| (span, &args[1], 0)));
                }
                _ => (),
            }
        }
    }

    /// Declarations and reassignments use identical tuple coordinates.
    /// A discard is syntax, even when an outer scope declares a literal _.
    fn pattern_targets(
        &mut self,
        pattern: &BindingPattern,
        mut target: impl FnMut(&mut Self, usize, &[Projection]),
    ) {
        fn visit(
            pattern: &BindingPattern,
            path: &mut Vec<Projection>,
            bind: &mut impl FnMut(&str, &Span, &[Projection]),
        ) {
            match pattern {
                BindingPattern::Name(name, span)
                | BindingPattern::Rest {
                    name,
                    name_span: span,
                    ..
                } => {
                    bind(name, span, path);
                }
                BindingPattern::Tuple(parts, _) => {
                    let mut suffix = false;
                    for (position, item) in parts.iter().enumerate() {
                        let step = if matches!(item, BindingPattern::Rest { .. }) {
                            suffix = true;
                            Projection::Rest {
                                before: position,
                                after: parts.len() - position - 1,
                            }
                        } else if suffix {
                            Projection::FromEnd(parts.len() - position)
                        } else {
                            Projection::Front(position)
                        };
                        path.push(step);
                        visit(item, path, bind);
                        path.pop();
                    }
                }
            }
        }
        visit(pattern, &mut Vec::new(), &mut |name, span, path| {
            let Some(i) = self.find(name, span) else {
                return;
            };
            if name == "_" && !path.is_empty() {
                self.tokens[i].kind = TokenKind::Keyword;
                return;
            }
            target(self, i, path);
        });
    }

    fn bind_pattern(
        &mut self,
        text: &str,
        scope: &Scope,
        pattern: &BindingPattern,
        source: Source,
        element: Option<&Span>,
    ) {
        self.pattern_targets(pattern, |index, i, path| {
            let kind = if matches!(source, Source::Value(_, true)) {
                Kind::Constant
            } else {
                Kind::Variable
            };
            let span = index.tokens[i].span.clone();
            let id = index.declare(text, scope, i, kind, span, false);
            let symbol = &mut index.symbols[id];
            symbol.element_scope = element.cloned();
            if let Source::Value(_, constant) = source {
                let keyword = if constant { "const" } else { "let" };
                symbol.signature = format!("{keyword} {}", symbol.name);
            }
            index.flow.bindings.insert(
                id,
                Binding {
                    source: source.clone(),
                    path: path.to_vec(),
                },
            );
        });
    }

    fn assign_pattern(
        &mut self,
        scope: &Scope,
        pattern: &BindingPattern,
        value: &Expr,
        span: &Span,
    ) {
        let mut pending = Vec::new();
        let mut valid = true;
        self.pattern_targets(pattern, |index, i, path| {
            index.writes.insert(i);
            let token = &index.tokens[i];
            let Some(id) = index
                .local(&token.text, token.span.start)
                .filter(|&id| matches!(index.symbols[id].kind, Kind::Variable | Kind::Parameter))
            else {
                valid = false;
                return;
            };
            pending.push((
                id,
                Write {
                    scope: span.end..scope.span.end,
                    value: value.span.clone(),
                    element: Some(Box::new(AssignedElement {
                        pattern: pattern.span().clone(),
                        name: token.span.clone(),
                        path: path.to_vec(),
                    })),
                },
            ));
        });
        // Never apply a partial swap when a target is missing or immutable.
        if valid {
            for (id, write) in pending {
                if let Some(element) = &write.element {
                    self.expected_lambdas(id, value, Expected::Value, &element.path);
                }
                self.flow.writes.entry(id).or_default().push(write);
            }
        }
    }

    fn statements(&mut self, text: &str, scope: &Scope, stmts: &[Stmt]) {
        for stmt in stmts {
            match stmt {
                Stmt::UnpackAssign {
                    pattern,
                    value,
                    span,
                } => {
                    self.expression(text, scope, value);
                    self.assign_pattern(scope, pattern, value, span);
                }
                Stmt::Unpack {
                    pattern,
                    value,
                    constant,
                    span,
                } => {
                    self.expression(text, scope, value);
                    let inner = scope.nested(&(span.end..scope.span.end));
                    self.bind_pattern(
                        text,
                        &inner,
                        pattern,
                        Source::Value(value.span.clone(), *constant),
                        None,
                    );
                }
                Stmt::Let {
                    name,
                    annotation,
                    value,
                    decorators,
                    constant,
                    lang,
                    span,
                    public,
                    ..
                } => {
                    let Some(token) = self.find(name, span) else {
                        continue;
                    };
                    let module = self.python_import(value);
                    let kind = if scope.owner.is_some() {
                        Kind::Field
                    } else if module.is_some() {
                        Kind::Module
                    } else if *constant {
                        Kind::Constant
                    } else {
                        Kind::Variable
                    };
                    let id = self.declare(text, scope, token, kind, span.clone(), *public);
                    if lang.is_some() {
                        self.linked.insert(id);
                    }
                    self.decorated_docs(text, id, decorators);
                    let s = &mut self.symbols[id];
                    s.ty = annotation.clone();
                    s.initializer = Some(value.span.clone());
                    // Grouping parentheses are not part of an initializer's AST span.
                    let prefix = &text[span.start..value.span.start.min(text.len())];
                    s.signature = prefix
                        .split_once('=')
                        .map_or(prefix, |(head, _)| head)
                        .trim_end()
                        .to_owned();
                    s.scope.start = span.end;
                    if let ExprKind::Lambda { params, body } = &value.kind {
                        s.params = params.iter().map(|p| Parameter::source(text, p)).collect();
                        // A lambda can name its locals in a positional fn
                        // projection. Those names cannot be passed as labels.
                        if s.ty.as_deref().is_some_and(|ty| {
                            ty.trim_start()
                                .strip_prefix("fn")
                                .is_some_and(|tail| tail.trim_start().starts_with('('))
                        }) {
                            for param in &mut s.params {
                                param.kind = ParameterKind::PositionalOnly;
                            }
                        }
                        s.signature = format!("{}({})", s.name, Parameter::list(&s.params));
                        self.flow.returns.insert(id, vec![body.span.clone()]);
                    }
                    if let Some((path, selection)) = module {
                        self.imports.push(Import {
                            path,
                            site: selection.clone(),
                            selection,
                            binding: Some(id),
                            scope: s.scope.clone(),
                            dynamic: true,
                            is_mod: false,
                        });
                    }
                    self.index_subclass(id, value);
                    if matches!(value.kind, ExprKind::Lambda { .. }) {
                        let mut inner = scope.nested(&scope.span);
                        inner.parent = Some(id);
                        self.expression(text, &inner, value);
                    } else {
                        self.expression(text, scope, value);
                    }
                    if decorators.is_empty() {
                        self.expected_lambdas(id, value, Expected::Value, &[]);
                    }
                }
                Stmt::Def {
                    name,
                    params,
                    return_type,
                    lang,
                    decorators,
                    span,
                    body,
                    public,
                    ..
                } => {
                    let Some(token) = self.find(name, span) else {
                        continue;
                    };
                    let kind = if scope.owner.is_some() {
                        Kind::Method
                    } else {
                        Kind::Function
                    };
                    let id = self.declare(text, scope, token, kind, span.clone(), *public);
                    if lang.is_some() {
                        self.linked.insert(id);
                    }
                    self.decorated_docs(text, id, decorators);
                    let s = &mut self.symbols[id];
                    s.ty = Some(return_type.clone());
                    s.signature = text[span.start..body.span.start.min(text.len())]
                        .trim_end()
                        .trim_end_matches(':')
                        .trim_end()
                        .to_owned();
                    s.params = params.iter().map(|p| Parameter::source(text, p)).collect();
                    if !matches!(lang.as_deref(), None | Some("range" | "batched")) {
                        for parameter in &mut s.params {
                            parameter.kind = ParameterKind::PositionalOnly;
                        }
                        // Bind the key input to Array's T in the declaration.
                        // A bound method keeps this type even through aliases.
                        if matches!(
                            lang.as_deref(),
                            Some(
                                "array.sort"
                                    | "array.as_sorted"
                                    | "array.to_sorted"
                                    | "array.is_sorted"
                            )
                        ) {
                            s.params.extend(Parameter::sort_options());
                        }
                        // Runtime-backed methods have an implicit positional
                        // contract. Show the same separator as signature help.
                        if kind == Kind::Method
                            && !s.params.is_empty()
                            && let Some((head, _)) = s.signature.split_once('(')
                        {
                            s.signature =
                                format!("{head}({}) -> {return_type}", Parameter::list(&s.params));
                        }
                    }
                    self.type_parameters(text, id, token);
                    let body_scope = Scope {
                        span: body.span.clone(),
                        parent: Some(id),
                        owner: None,
                    };
                    self.parameters(text, &body_scope, params);
                    if return_type == "any" && !matches!(body.kind, ExprKind::GeneratorBody(_)) {
                        self.flow
                            .returns
                            .entry(id)
                            .or_default()
                            .push(body.span.clone());
                    }
                    self.expression(text, &body_scope, body);
                    if !matches!(body.kind, ExprKind::GeneratorBody(_)) {
                        self.expected_lambdas(id, body, Expected::Value, &[]);
                    }
                }
                Stmt::Class {
                    name,
                    span,
                    public,
                    decorators,
                    ..
                }
                | Stmt::Enum {
                    name,
                    span,
                    public,
                    decorators,
                    ..
                }
                | Stmt::Interface {
                    name,
                    span,
                    public,
                    decorators,
                    ..
                } => {
                    let Some(token) = self.find(name, span) else {
                        continue;
                    };
                    let kind = match stmt {
                        Stmt::Class { .. } => Kind::Class,
                        Stmt::Enum { .. } => Kind::Enum,
                        _ => Kind::Interface,
                    };
                    let id = self.declare(text, scope, token, kind, span.clone(), *public);
                    self.decorated_docs(text, id, decorators);
                    if matches!(stmt, Stmt::Class { lang: Some(_), .. }) {
                        self.linked.insert(id);
                    }
                    let open = self.find("{", span).unwrap_or(token);
                    self.symbols[id].signature = text[span.start..self.tokens[open].span.start]
                        .trim()
                        .to_owned();
                    self.type_parameters(text, id, token);
                    let inner = Scope {
                        span: span.clone(),
                        parent: Some(id),
                        owner: Some(name.clone()),
                    };
                    match stmt {
                        Stmt::Class {
                            superclass, body, ..
                        } => {
                            if let Some(base) = superclass {
                                self.edges.push(Edge {
                                    target: name.clone(),
                                    interface: base.clone(),
                                    range: span.clone(),
                                });
                            }
                            self.statements(text, &inner, body);
                        }
                        Stmt::Enum {
                            variants, methods, ..
                        } => {
                            for variant in variants {
                                let Some(i) = self.find(&variant.name, &variant.span) else {
                                    continue;
                                };
                                let mut end = variant.span.end;
                                if matches!(self.token(i + 1), "(" | "{")
                                    && let Some(&close) = self.pairs.get(&(i + 1))
                                {
                                    end = self.tokens[close].span.end;
                                }
                                let child = self.declare(
                                    text,
                                    scope,
                                    i,
                                    Kind::EnumMember,
                                    variant.span.start..end,
                                    *public,
                                );
                                let s = &mut self.symbols[child];
                                s.parent = Some(id);
                                s.signature =
                                    text[variant.span.start..end.min(text.len())].to_owned();
                                s.ty = Some(name.clone());
                                s.params = match &variant.kind {
                                    EnumVariantKind::Unit => vec![],
                                    EnumVariantKind::Tuple(params) => params
                                        .iter()
                                        .map(|ty| Parameter {
                                            name: String::new(),
                                            label: ty.clone(),
                                            kind: ParameterKind::PositionalOnly,
                                        })
                                        .collect(),
                                    EnumVariantKind::Fields(fields) => fields
                                        .iter()
                                        .map(|(f, t)| {
                                            Parameter::named(
                                                f,
                                                t,
                                                ParameterSpec {
                                                    optional: false,
                                                    kind: ParameterKind::KeywordOnly,
                                                },
                                            )
                                        })
                                        .collect(),
                                };
                            }
                            self.statements(text, &inner, methods);
                        }
                        Stmt::Interface { methods, .. } => self.methods(text, &inner, methods),
                        _ => {}
                    }
                }
                Stmt::Impl {
                    target,
                    interface,
                    span,
                    body,
                    callable,
                    ..
                } => {
                    self.edges.push(Edge {
                        target: target.clone(),
                        interface: interface.clone(),
                        range: span.clone(),
                    });
                    let inner = Scope {
                        span: span.clone(),
                        parent: scope.parent,
                        owner: Some(target.clone()),
                    };
                    self.statements(text, &inner, body);
                    if let Some(call) = callable
                        && let Some(class) = self.local(target, span.start)
                        && let Some(token) = self.find("fn", span)
                    {
                        // A callable implementation has no member name. Keep its
                        // real signature and parameters for calls on an instance.
                        let id =
                            self.declare(text, &inner, token, Kind::Method, span.clone(), false);
                        self.flow.call_operators.insert(class, id);
                        self.symbols[id].ty = Some(call.return_type.clone());
                        self.symbols[id].params = call
                            .params
                            .iter()
                            .map(|p| Parameter::source(text, p))
                            .collect();
                        let generator = matches!(call.body.kind, ExprKind::GeneratorBody(_));
                        self.symbols[id].signature = format!(
                            "fn{} {target}({}) -> {}",
                            if generator { "*" } else { "" },
                            Parameter::list(&self.symbols[id].params),
                            call.return_type
                        );
                        let mut body = scope.nested(&call.body.span);
                        body.parent = Some(id);
                        self.parameters(text, &body, &call.params);
                        if call.return_type == "any" && !generator {
                            self.flow.returns.insert(id, vec![call.body.span.clone()]);
                        }
                        self.expression(text, &body, &call.body);
                    }
                }
                Stmt::Use { tree, span, .. } => {
                    let mut cursor = self.first(span.start);
                    self.use_tree(text, scope, tree, &mut cursor, 0, span);
                }
                Stmt::Mod {
                    paths,
                    span,
                    public,
                    ..
                } => {
                    let mut start = span.start;
                    for path in paths {
                        let Some(name) = path.last() else { continue };
                        let Some(i) = self.find(name, &(start..span.end)) else {
                            continue;
                        };
                        let selection = self.tokens[i].span.clone();
                        start = selection.end;
                        let id =
                            self.declare(text, scope, i, Kind::Module, selection.clone(), *public);
                        self.symbols[id].signature = format!("mod {}", path.join("."));
                        self.import_tokens.insert(i, self.imports.len());
                        self.imports.push(Import {
                            path: path.clone(),
                            site: selection.clone(),
                            selection,
                            binding: Some(id),
                            scope: scope.span.clone(),
                            dynamic: false,
                            is_mod: true,
                        });
                    }
                }
                Stmt::ExternC { functions, .. } => {
                    for f in functions {
                        let Some(i) = self.find(&f.name, &f.span) else {
                            continue;
                        };
                        let id =
                            self.declare(text, scope, i, Kind::Function, f.span.clone(), false);
                        self.linked.insert(id);
                        self.symbols[id].signature =
                            text[f.span.start..f.span.end.min(text.len())].to_string();
                        self.symbols[id].ty = Some(f.return_type.clone());
                        self.signature_parameters(
                            text,
                            id,
                            i,
                            &f.param_names
                                .iter()
                                .cloned()
                                .zip(f.params.iter().cloned())
                                .collect::<Vec<_>>(),
                            &[],
                        );
                    }
                }
                Stmt::Yield {
                    value,
                    delegated,
                    span,
                } => {
                    self.yield_statement(text, scope, span, value.as_ref(), *delegated);
                }
                Stmt::Expr(e) | Stmt::Return { value: Some(e), .. } => {
                    self.expression(text, scope, e);
                    if matches!(stmt, Stmt::Return { .. })
                        && let Some(id) = scope.parent
                    {
                        if let Some(returns) = self.flow.returns.get_mut(&id) {
                            returns.push(e.span.clone());
                        }
                        self.expected_lambdas(id, e, Expected::Return, &[]);
                    }
                }
                Stmt::Return { value: None, .. } => {}
            }
        }
    }

    fn use_tree(
        &mut self,
        text: &str,
        scope: &Scope,
        tree: &UseTree,
        cursor: &mut usize,
        prefix: usize,
        span: &Span,
    ) {
        let path = match tree {
            UseTree::Path { path, .. }
            | UseTree::Wildcard { path }
            | UseTree::Group { path, .. } => path,
        };
        let mut first = None;
        let mut last = None;
        for segment in &path[prefix.min(path.len())..] {
            let mut i = *cursor;
            while self
                .tokens
                .get(i)
                .is_some_and(|t| t.span.start < span.end && t.text != *segment)
            {
                i += 1;
            }
            if !self.tokens.get(i).is_some_and(|t| t.span.start < span.end) {
                return;
            }
            *cursor = i + 1;
            self.import_tokens.insert(i, self.imports.len());
            first.get_or_insert(i);
            last = Some(i);
        }
        if let UseTree::Group { items, .. } = tree {
            for item in items {
                self.use_tree(text, scope, item, cursor, path.len(), span);
            }
            return;
        }
        let (Some(first), Some(last)) = (first, last) else {
            return;
        };
        let selection = self.tokens[last].span.clone();
        let binding = if let UseTree::Path { alias, .. } = tree {
            let token = if let Some(name) = alias {
                let Some(token) = self.find(name, &(selection.end..span.end)) else {
                    return;
                };
                *cursor = token + 1;
                token
            } else {
                last
            };
            let id = self.declare(
                text,
                scope,
                token,
                Kind::Module,
                selection.start..self.tokens[token].span.end,
                false,
            );
            self.symbols[id].signature = text[span.start..span.end.min(text.len())].to_string();
            Some(id)
        } else {
            None
        };
        let site = if prefix == 0 {
            span.clone()
        } else {
            let end = if let Some(id) = binding {
                self.symbols[id].selection.end
            } else {
                // A wildcard's final path component precedes the dot and star.
                self.find("*", &(selection.end..span.end))
                    .map_or(selection.end, |i| self.tokens[i].span.end)
            };
            self.tokens[first].span.start..end
        };
        self.imports.push(Import {
            path: path.clone(),
            site,
            selection,
            binding,
            scope: scope.span.clone(),
            dynamic: false,
            is_mod: false,
        });
    }

    pub(super) fn python_import(&self, value: &Expr) -> Option<(Vec<String>, Span)> {
        let ExprKind::Call { callee, args } = &value.kind else {
            return None;
        };
        let ExprKind::Member { target, name, .. } = &callee.kind else {
            return None;
        };
        let ExprKind::Name(alias) = &target.kind else {
            return None;
        };
        if u_syntax::contracts::canonical_name("python", name) != "importModule"
            || args.len() != 1
            || args[0].spread.is_some()
        {
            return None;
        }
        let python = self.local(alias, target.span.start)?;
        if !self
            .imports
            .iter()
            .any(|imp| imp.binding == Some(python) && imp.path == ["python"])
        {
            return None;
        }
        let ExprKind::Str(name) = &args[0].value.kind else {
            return None;
        };
        Some((
            name.split('.').map(str::to_owned).collect(),
            args[0].value.span.clone(),
        ))
    }

    fn annotations(&mut self, annotations: &[u_syntax::TypeExpr]) {
        for ty in annotations {
            self.type_tokens
                .extend(self.first(ty.span.start)..self.first(ty.span.end));
        }
    }

    fn interface_program(
        &mut self,
        text: &str,
        scope: &Scope,
        program: u_syntax::InterfaceProgram,
    ) {
        use u_syntax::InterfaceItem;
        self.annotations(&program.annotations);
        self.module_name = Some(program.module.join("."));
        self.module_span = Some(program.module_span);
        for item in program.items {
            match item {
                InterfaceItem::Function {
                    name,
                    params,
                    param_specs,
                    return_type,
                    span,
                    ..
                } => {
                    let Some(i) = self.find(&name, &span) else {
                        continue;
                    };
                    let id = self.declare(text, scope, i, Kind::Function, span.clone(), true);
                    self.symbols[id].signature = text[span].to_string();
                    self.symbols[id].ty = Some(return_type);
                    self.type_parameters(text, id, i);
                    self.signature_parameters(text, id, i, &params, &param_specs);
                }
                InterfaceItem::Value {
                    name,
                    type_name,
                    constant,
                    span,
                    ..
                } => {
                    let Some(i) = self.find(&name, &span) else {
                        continue;
                    };
                    let kind = if constant {
                        Kind::Constant
                    } else {
                        Kind::Variable
                    };
                    let id = self.declare(text, scope, i, kind, span.clone(), true);
                    self.symbols[id].signature = text[span].to_string();
                    self.symbols[id].ty = Some(type_name);
                }
                InterfaceItem::Class {
                    name,
                    fields,
                    methods,
                    span,
                    ..
                } => {
                    let Some(i) = self.find(&name, &span) else {
                        continue;
                    };
                    let id = self.declare(text, scope, i, Kind::Class, span.clone(), true);
                    self.type_parameters(text, id, i);
                    let open = self.find("{", &span).unwrap_or(i);
                    self.symbols[id].signature = text[span.start..self.tokens[open].span.start]
                        .trim()
                        .to_string();
                    let inner = Scope {
                        span: span.clone(),
                        parent: Some(id),
                        owner: Some(name),
                    };
                    let mut cursor = open + 1;
                    for (field, ty, constant) in fields {
                        while self.tokens.get(cursor).is_some_and(|t| {
                            t.span.start < span.end && !matches!(t.text.as_str(), "let" | "const")
                        }) {
                            cursor += 1;
                        }
                        let Some(t) = self.tokens.get(cursor + 1) else {
                            break;
                        };
                        if t.text == field {
                            let kind = if constant { "const" } else { "let" };
                            let id = self.declare(
                                text,
                                &inner,
                                cursor + 1,
                                Kind::Field,
                                t.span.clone(),
                                true,
                            );
                            self.symbols[id].signature = format!("{kind} {field}: {ty}");
                            self.symbols[id].ty = Some(ty);
                        }
                        cursor += 2;
                    }
                    self.methods(text, &inner, &methods);
                }
            }
        }
    }

    fn methods(&mut self, text: &str, scope: &Scope, methods: &[u_syntax::InterfaceMethod]) {
        for method in methods {
            let Some(i) = self.find(&method.name, &method.span) else {
                continue;
            };
            let id = self.declare(text, scope, i, Kind::Method, method.span.clone(), true);
            self.symbols[id].signature = text[method.span.clone()].to_string();
            self.symbols[id].ty = Some(method.return_type.clone());
            self.type_parameters(text, id, i);
            self.signature_parameters(text, id, i, &method.params, &method.param_specs);
        }
    }

    fn signature_parameters(
        &mut self,
        text: &str,
        id: usize,
        i: usize,
        params: &[(String, String)],
        specs: &[ParameterSpec],
    ) {
        let end = self.symbols[id].range.end;
        let scope = Scope {
            span: end..end,
            parent: Some(id),
            owner: None,
        };
        let Some(mut cursor) = self.find("(", &(self.tokens[i].span.end..end)) else {
            return;
        };
        for (n, (name, ty)) in params.iter().enumerate() {
            let param = Parameter::named(name, ty, specs.get(n).copied().unwrap_or_default());
            let label = param.label.clone();
            self.symbols[id].params.push(param);
            let Some(j) = (cursor..self.tokens.len())
                .take_while(|&j| self.tokens[j].span.start < end)
                .find(|&j| self.token(j) == name && self.token(j + 1) == ":")
            else {
                break;
            };
            cursor = j + 1;
            let pid = self.declare(
                text,
                &scope,
                j,
                Kind::Parameter,
                self.tokens[j].span.clone(),
                false,
            );
            self.symbols[pid].signature = label;
            self.symbols[pid].ty = Some(ty.clone());
        }
    }

    fn infix(&mut self, op: ComparisonOp, left: &Expr, right: &Expr) {
        let gap = left.span.end..right.span.start;
        let operands = Operation::Infix(op, left.span.clone(), right.span.clone());
        if op == ComparisonOp::NotIn
            && let Some(i) = self.find("not", &gap)
        {
            self.tokens[i].kind = TokenKind::Keyword;
            self.operators.insert(i, operands.clone());
        }
        let token = match op {
            ComparisonOp::In | ComparisonOp::NotIn => self.find("in", &gap),
            // The parser has already identified the operator. Skip any
            // parentheses and comments between its two operand spans.
            ComparisonOp::Binary(_) => (self.first(gap.start)..self.first(gap.end)).find(|&i| {
                matches!(
                    self.tokens[i].kind,
                    TokenKind::Operator | TokenKind::Attribute
                )
            }),
        };
        if let Some(i) = token {
            if self.tokens[i].kind == TokenKind::Attribute {
                self.tokens[i].kind = TokenKind::Operator;
            }
            self.operators.insert(i, operands);
        }
    }

    fn expression(&mut self, text: &str, scope: &Scope, expr: &Expr) {
        use ExprKind::*;
        self.flow.record(expr);
        // The lexer preserves separate angle tokens for nested generic
        // arguments. Only a parsed shift can combine them for highlighting.
        if let Binary { left, op, right }
        | CompoundAssign {
            target: left,
            op,
            value: right,
        } = &expr.kind
            && matches!(op, u_syntax::BinaryOp::Shl | u_syntax::BinaryOp::Shr)
        {
            let mark = if *op == u_syntax::BinaryOp::Shl {
                "<"
            } else {
                ">"
            };
            if let Some(i) = self.find(mark, &(left.span.end..right.span.start))
                && self.token(i + 1).starts_with(mark)
                && self.tokens[i].span.end == self.tokens[i + 1].span.start
            {
                self.shifts.insert(i);
            }
        }
        match &expr.kind {
            Lambda { params, body } => {
                let mut inner = scope.nested(&body.span);
                if !scope
                    .parent
                    .is_some_and(|id| self.symbols[id].initializer.as_ref() == Some(&expr.span))
                {
                    // An anonymous lambda must never contribute its returns to the enclosing function.
                    inner.parent = None;
                }
                let first = self.symbols.len();
                self.parameters(text, &inner, params);
                self.flow.lambdas.insert(
                    expr.span.clone(),
                    ((first..self.symbols.len()).collect(), body.span.clone()),
                );
                self.expression(text, &inner, body);
            }
            GeneratorBody(items) => {
                self.generator_sites(expr);
                self.statements(text, &scope.nested(&expr.span), items);
            }
            Block(items) => self.statements(text, &scope.nested(&expr.span), items),
            Interpolated(parts) => {
                for part in parts {
                    if let u_syntax::StringPart::Field { expr, .. } = part {
                        self.expression(text, scope, expr);
                    }
                }
            }
            Array(items) | Tuple(items) => {
                for item in items {
                    self.expression(text, scope, item);
                }
            }
            Dict(pairs) => {
                for (key, value) in pairs {
                    self.expression(text, scope, key);
                    self.expression(text, scope, value);
                }
            }
            If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.expression(text, scope, condition);
                self.expression(text, &scope.nested(&then_branch.span), then_branch);
                if let Some(branch) = else_branch {
                    self.expression(text, &scope.nested(&branch.span), branch);
                }
            }
            Try {
                body,
                handlers,
                finally,
            } => {
                self.expression(text, &scope.nested(&body.span), body);
                for handler in handlers {
                    // A selector is evaluated before its binding exists. Each
                    // handler gets its own scope, also separate from finally.
                    if let Some(selector) = &handler.selector {
                        self.expression(text, scope, selector);
                    }
                    let inner = scope.nested(&handler.body.span);
                    if let Some((name, span)) = &handler.binding {
                        self.bind_pattern(
                            text,
                            &inner,
                            &BindingPattern::Name(name.clone(), span.clone()),
                            Source::Exception(handler.selector.as_ref().map(|s| s.span.clone())),
                            None,
                        );
                    }
                    self.expression(text, &inner, &handler.body);
                }
                if let Some(cleanup) = finally {
                    self.expression(text, &scope.nested(&cleanup.span), cleanup);
                }
            }
            Raise(error) => {
                if let Some(error) = error {
                    self.expression(text, scope, error);
                }
            }
            ComparisonChain { first, rest } => {
                self.expression(text, scope, first);
                let mut previous = first.as_ref();
                for (op, next) in rest {
                    self.infix(*op, previous, next);
                    self.expression(text, scope, next);
                    previous = next;
                }
            }
            Membership {
                needle,
                container,
                negated,
            } => {
                let op = if *negated {
                    ComparisonOp::NotIn
                } else {
                    ComparisonOp::In
                };
                self.infix(op, needle, container);
                self.expression(text, scope, needle);
                self.expression(text, scope, container);
            }
            While { condition, body } => {
                self.flow.loops.push(body.span.clone());
                self.expression(text, scope, condition);
                self.expression(text, &scope.nested(&body.span), body);
            }
            With {
                manager,
                binding,
                body,
            } => {
                self.expression(text, scope, manager);
                let inner = scope.nested(&body.span);
                if let Some(pattern) = binding {
                    self.bind_pattern(
                        text,
                        &inner,
                        pattern,
                        Source::Context(manager.span.clone()),
                        None,
                    );
                }
                self.expression(text, &inner, body);
            }
            Comprehension {
                kind,
                element,
                clauses,
            } => {
                self.flow.comprehensions.push(expr.span.clone());
                let mut inner = scope.nested(&expr.span);
                if matches!(kind, u_syntax::ComprehensionKind::Generator) {
                    // Deferred code cannot return from the defining function.
                    inner.parent = None;
                }
                // The key and the value share every comprehension binding,
                // even though they precede the clauses in source order.
                let key = match kind {
                    u_syntax::ComprehensionKind::Dict(key) => Some(key.as_ref()),
                    _ => None,
                };
                let result = key.map_or(element.span.start, |k| k.span.start)..element.span.end;
                for clause in clauses {
                    self.expression(text, &inner, &clause.iterable);
                    let after = inner.nested(&(clause.iterable.span.end..expr.span.end));
                    self.bind_pattern(
                        text,
                        &after,
                        &clause.binding,
                        Source::Iteration(clause.iterable.span.clone()),
                        Some(&result),
                    );
                    for filter in &clause.filters {
                        self.expression(text, &inner, filter);
                    }
                }
                if let Some(key) = key {
                    self.expression(text, &inner, key);
                }
                self.expression(text, &inner, element);
            }
            For {
                binding,
                iterable,
                body,
            } => {
                self.expression(text, scope, iterable);
                self.flow.loops.push(body.span.clone());
                let inner = scope.nested(&body.span);
                self.bind_pattern(
                    text,
                    &inner,
                    binding,
                    Source::Iteration(iterable.span.clone()),
                    None,
                );
                self.expression(text, &inner, body);
            }
            Match { value, arms } => {
                self.expression(text, scope, value);
                for arm in arms {
                    let inner = scope.nested(&arm.body.span);
                    let tag = self.match_tag(arm, &value.span);
                    let mut start = tag.map_or(arm.span.start, |i| self.tokens[i].span.end);
                    for (position, name) in arm.bindings.iter().enumerate() {
                        if let Some(i) = self.find(name, &(start..arm.body.span.start)) {
                            let span = self.tokens[i].span.clone();
                            start = span.end;
                            if name != "_" {
                                let id = self.declare(text, &inner, i, Kind::Variable, span, false);
                                if let Some(tag) = tag {
                                    self.flow.patterns.insert(id, (tag, position));
                                }
                            }
                        }
                    }
                    self.expression(text, &inner, &arm.body);
                }
            }
            Unary { op, expr: value } => {
                if let Some(i) = (self.first(expr.span.start)..self.first(value.span.start))
                    .find(|&i| self.tokens[i].kind == TokenKind::Operator)
                {
                    self.operators
                        .insert(i, Operation::Unary(*op, value.span.clone()));
                }
                self.expression(text, scope, value);
            }
            Slice { start, stop, step } => {
                for item in [start, stop, step].into_iter().flatten() {
                    self.expression(text, scope, item);
                }
            }
            Binary { left, right, .. }
            | Index {
                target: left,
                index: right,
            } => {
                if let Binary { op, .. } = &expr.kind {
                    self.infix(ComparisonOp::Binary(*op), left, right);
                }
                self.expression(text, scope, left);
                self.expression(text, scope, right);
            }
            Assign { target, .. } | Update { target, .. } | CompoundAssign { target, .. } => {
                if let Some(i) = self.before(target.span.end) {
                    self.writes.insert(i);
                }
                self.expression(text, scope, target);
                if let Assign { value, .. } | CompoundAssign { value, .. } = &expr.kind {
                    if let CompoundAssign { op, .. } = &expr.kind {
                        self.infix(ComparisonOp::Binary(*op), target, value);
                    }
                    let local = match &target.kind {
                        Name(name) => self.local(name, target.span.start),
                        _ => None,
                    };
                    if let Some(id) = local {
                        let result = if matches!(expr.kind, CompoundAssign { .. }) {
                            &expr.span
                        } else {
                            &value.span
                        };
                        self.flow.writes.entry(id).or_default().push(Write {
                            scope: result.end..scope.span.end,
                            value: result.clone(),
                            element: None,
                        });
                    }
                    self.expression(text, scope, value);
                    if let Some(id) = local
                        && matches!(expr.kind, Assign { .. })
                    {
                        self.expected_lambdas(id, value, Expected::Value, &[]);
                    }
                }
            }
            Member { target, name, .. } => {
                if let Some(i) = self.find(name, &(target.span.end..expr.span.end)) {
                    self.tokens[i].kind = TokenKind::Ident;
                    self.receivers.insert(i, target.span.clone());
                }
                self.expression(text, scope, target);
            }
            Call { callee, args } => {
                self.expression(text, scope, callee);
                let token = self.before(callee.span.end);
                if let Some(token) = token
                    && matches!(
                        self.tokens[token].kind,
                        TokenKind::Ident | TokenKind::Punct(')' | ']')
                    )
                {
                    self.flow.calls.insert(token, expr.span.clone());
                    for arg in args {
                        if let Some(name) = &arg.name
                            && let Some(i) = self.find(name, &arg.span)
                        {
                            self.tokens[i].kind = TokenKind::Ident;
                            self.named_args.insert(i, token);
                        }
                    }
                    self.calls.push(crate::index::Call {
                        callee: token,
                        parent: scope.parent,
                        arguments: args.iter().map(|a| a.span.clone()).collect(),
                    });
                }
                for (position, arg) in args.iter().enumerate() {
                    self.expression(text, scope, &arg.value);
                    if let Some((ids, _)) = self.flow.lambdas.get(&arg.value.span) {
                        for id in ids {
                            if let Some(input) = self.flow.lambda_inputs.get_mut(id) {
                                input.call = Some((expr.span.clone(), position));
                            }
                        }
                    }
                }
            }
            Int(_) | Float(_) | Bool(_) | Str(_) | Name(_) | Ellipsis | Break | Continue => {}
        }
    }

    pub fn semantic(&self, i: usize, external: Option<Kind>) -> Option<(u32, u32)> {
        let t = self.tokens.get(i)?;
        let simple = match t.kind {
            TokenKind::Comment => SEM_COMMENT,
            TokenKind::Number => SEM_NUMBER,
            TokenKind::String | TokenKind::FStringStart | TokenKind::FStringEnd => SEM_STRING,
            TokenKind::Field(_) => SEM_OPERATOR,
            TokenKind::Keyword => SEM_KEYWORD,
            TokenKind::Operator => SEM_OPERATOR,
            TokenKind::Attribute => SEM_MACRO,
            TokenKind::Punct(_) => return None,
            TokenKind::Ident => {
                let previous = i.checked_sub(1).map_or("", |j| self.token(j));
                let next = self.token(i + 1);
                if previous == "@" && self.tokens[i - 1].kind == TokenKind::Attribute {
                    return Some((SEM_MACRO, 0));
                }
                if let Some(&id) = self.declarations.get(&i) {
                    let s = &self.symbols[id];
                    let flags = MOD_DECLARATION
                        | if s.kind == Kind::Constant {
                            MOD_READONLY
                        } else {
                            0
                        };
                    return Some((s.kind.semantic_kind(), flags));
                }
                if self.import_tokens.contains_key(&i) {
                    return Some((SEM_NAMESPACE, 0));
                }
                if self.named_args.contains_key(&i) {
                    return Some((SEM_PARAMETER, 0));
                }
                if let Some(kind) = external {
                    return Some((
                        kind.semantic_kind(),
                        if kind == Kind::Constant {
                            MOD_READONLY
                        } else {
                            0
                        },
                    ));
                }
                if previous == "." {
                    if next == "(" {
                        SEM_METHOD
                    } else {
                        SEM_PROPERTY
                    }
                } else if let Some(id) = self.local(&t.text, t.span.start) {
                    let kind = self.symbols[id].kind;
                    return Some((
                        kind.semantic_kind(),
                        if kind == Kind::Constant {
                            MOD_READONLY
                        } else {
                            0
                        },
                    ));
                } else if self.type_tokens.contains(&i) {
                    SEM_TYPE
                } else if next == "(" {
                    SEM_FUNCTION
                } else {
                    SEM_VARIABLE
                }
            }
        };
        Some((simple, 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_scope_shadows_outer_binding_only_inside_body() {
        let text = "let count = 1\nfn inc(count: int) -> int: count + 1\nprint(inc(count))\n";
        let index = Index::new(text, None);
        let param = index.local("count", text.find("count +").unwrap()).unwrap();
        assert_eq!(index.symbols[param].kind, Kind::Parameter);
        let outer = index.local("count", text.rfind("count").unwrap()).unwrap();
        assert_eq!(index.symbols[outer].kind, Kind::Variable);
        assert_eq!(index.calls.len(), 2);
    }

    #[test]
    fn grouped_imports_track_paths_and_alias_separately() {
        let text = "use pkg.{nested.{a as b, c}, other.*}\n";
        let index = Index::new(text, None);
        assert_eq!(index.imports.len(), 3);
        assert_eq!(index.imports[0].path, ["pkg", "nested", "a"]);
        assert_eq!(&text[index.imports[0].selection.clone()], "a");
        assert_eq!(index.symbols[index.imports[0].binding.unwrap()].name, "b");
        assert_eq!(index.imports[2].path, ["pkg", "other"]);
        assert!(index.imports[2].binding.is_none());
    }

    #[test]
    fn minus_and_comparisons_are_operators_not_type_boundaries() {
        let text = "let a = 3\nlet b = 4\nif a < b { print(-b) }\n";
        let index = Index::new(text, None);
        let i = index.identifier(text.find("b {").unwrap()).unwrap();
        assert_eq!(index.semantic(i, None), Some((SEM_VARIABLE, 0)));
        assert_eq!(index.semantic(i + 4, None), Some((SEM_OPERATOR, 0)));
    }
}
