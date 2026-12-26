//! Optional naming diagnostics over checked U syntax. Never inspect a host
//! interface, resolve an attribute or execute a declaration to classify it.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use u_project::{Analysis, Problem};
use u_syntax::{
    BindingPattern, EnumVariantKind, Expr, ExprKind, Param, Span, Stmt, Token, TokenKind,
};
use u_types::Type;

/// Imports still get normal type checking. Only lint files selected by the
/// caller, so an external dependency cannot make a local style check fail.
pub fn check(graph: &mut Analysis, files: &[PathBuf]) {
    for file in files {
        let path = u_project::canonical(file);
        let (Some(program), Some(text)) = (graph.programs.get(&path), graph.sources.get(&path))
        else {
            continue;
        };
        if graph.parse_failures.contains(&path) {
            continue;
        }
        let types = graph
            .expr_types
            .get(&path)
            .into_iter()
            .flatten()
            .map(|(span, ty)| (span, ty))
            .collect();
        let bridge = (path.clone(), vec!["python".to_owned()]);
        let mut file = File {
            path: &path,
            text,
            tokens: u_syntax::lex_recovering(text),
            types,
            preferred_names: graph.preferred_names.get(&path),
            builtin_bridge: !graph.paths.contains_key(&bridge)
                && !graph.interfaces.contains_key(&bridge),
            problems: &mut graph.problems,
        };
        file.statements(&program.items, false);
    }
}

#[derive(Clone, Copy)]
enum Case {
    Lower,
    Upper,
}

impl Case {
    fn label(self) -> &'static str {
        match self {
            Self::Lower => "lowerCamelCase",
            Self::Upper => "UpperCamelCase",
        }
    }

    /// Identifiers in U are ASCII. Preserve interior capitals in already
    /// mixed-case words and keep a leading acronym together (HTTPClient).
    fn suggestion(self, name: &str) -> Option<String> {
        let first = name.as_bytes().first()?;
        if *first == b'_'
            || (!name.contains('_') && first.is_ascii_uppercase() == matches!(self, Self::Upper))
        {
            return None;
        }
        let mut result = String::new();
        for word in name.split('_').filter(|s| !s.is_empty()) {
            let mut capitals = word.bytes().take_while(u8::is_ascii_uppercase).count();
            if capitals > 1
                && word
                    .as_bytes()
                    .get(capitals)
                    .is_some_and(u8::is_ascii_lowercase)
            {
                capitals -= 1;
            }
            let mut part = word.to_owned();
            part[..capitals].make_ascii_lowercase();
            if !result.is_empty() || matches!(self, Self::Upper) {
                part[..1].make_ascii_uppercase();
            }
            result.push_str(&part);
        }
        // A case change can produce a keyword. Suggest a usable identifier.
        if !matches!(
            u_syntax::lex_recovering(&result).first().map(|t| &t.kind),
            Some(TokenKind::Ident(_))
        ) {
            result.push_str("Value");
        }
        Some(result)
    }
}

struct File<'a> {
    path: &'a Path,
    text: &'a str,
    tokens: Vec<Token>,
    types: HashMap<&'a Span, &'a Type>,
    preferred_names: Option<&'a HashMap<Span, &'static str>>,
    builtin_bridge: bool,
    problems: &'a mut Vec<Problem>,
}

impl File<'_> {
    fn tokens(&self, span: &Span) -> &[Token] {
        let start = self.tokens.partition_point(|t| t.span.start < span.start);
        let end = self.tokens.partition_point(|t| t.span.start < span.end);
        &self.tokens[start..end]
    }

    fn name(&mut self, case: Case, role: &str, name: &str, span: &Span) {
        let Some(suggestion) = case.suggestion(name) else {
            return;
        };
        // Some AST nodes retain the full declaration span. Use identifier
        // tokens, never substring matching in comments or string literals.
        let span = if self.text.get(span.clone()) == Some(name) {
            span.clone()
        } else {
            let Some(token) = self
                .tokens(span)
                .iter()
                .find(|t| matches!(&t.kind, TokenKind::Ident(n) if n == name))
            else {
                return;
            };
            token.span.clone()
        };
        self.problems.push(Problem {
            path: self.path.to_owned(),
            span,
            message: format!(
                "style: {role} `{name}` should use {}. Try `{suggestion}`",
                case.label()
            ),
        });
    }

    fn value(&mut self, role: &str, name: &str, span: &Span) {
        self.name(Case::Lower, role, name, span);
    }

    /// Interface parameters and named variant payloads retain their names
    /// but not individual spans. Only the declarations precede a colon.
    fn labels(&mut self, role: &str, span: &Span) {
        let labels: Vec<_> = self
            .tokens(span)
            .windows(2)
            .filter_map(|pair| match (&pair[0].kind, &pair[1].kind) {
                (TokenKind::Ident(_), TokenKind::Colon) => Some(pair[0].span.clone()),
                _ => None,
            })
            .collect();
        for span in labels {
            self.value(role, &self.text[span.clone()], &span);
        }
    }

    /// Known class objects can have type aliases. A dynamic host factory
    /// can also explicitly supply the bound class name as its first argument.
    fn runtime_type(&self, name: &str, value: &Expr) -> bool {
        if !name.starts_with(char::is_uppercase) {
            return false;
        }
        match self.types.get(&value.span).copied() {
            Some(Type::Object(_)) => true,
            Some(Type::Any) => match &value.kind {
                ExprKind::Call { args, .. } => args.first().is_some_and(
                    |a| matches!(&a.value.kind, ExprKind::Str(label) if label == name),
                ),
                ExprKind::Member { name, .. } | ExprKind::Name(name) => {
                    name.starts_with(char::is_uppercase)
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn parameters(&mut self, params: &[Param], external: bool) {
        for param in params {
            if !external {
                self.value("parameter", &param.name, &param.span);
            }
            if let Some(default) = &param.default {
                self.expression(default);
            }
        }
    }

    fn statements(&mut self, items: &[Stmt], members: bool) {
        let text = self.text;
        for stmt in items {
            let decorators = u_syntax::decorators(stmt);
            for arg in decorators.iter().flat_map(|d| &d.arguments) {
                self.expression(arg);
            }
            // A declared compatibility alias intentionally retains the old
            // entry point and labels. Its implementation still gets checked.
            let alias = |span: &Span| {
                let at = decorators.first().map_or(span.start, |d| d.span.start);
                u_syntax::documentation(text, at).is_some_and(|doc| doc.alias.is_some())
            };
            match stmt {
                Stmt::Let {
                    name, value, span, ..
                } => {
                    if !alias(span) {
                        if self.runtime_type(name, value) {
                            self.name(Case::Upper, "type binding", name, span);
                        } else {
                            self.value(if members { "field" } else { "binding" }, name, span);
                        }
                    }
                    self.expression(value);
                }
                Stmt::Def {
                    name,
                    params,
                    body,
                    span,
                    ..
                } => {
                    let external = alias(span) || (name.starts_with("__") && name.ends_with("__"));
                    if !external {
                        self.value(if members { "method" } else { "function" }, name, span);
                    }
                    self.parameters(params, external);
                    self.expression(body);
                }
                Stmt::Class {
                    name,
                    lang,
                    body,
                    span,
                    ..
                } => {
                    let primitive = lang.as_deref() == Some(name.as_str())
                        && matches!(name.as_str(), "int" | "float" | "str" | "bool" | "any");
                    if !primitive && !alias(span) {
                        self.name(Case::Upper, "class", name, span);
                    }
                    self.statements(body, true);
                }
                Stmt::Enum {
                    name,
                    variants,
                    methods,
                    span,
                    ..
                } => {
                    if !alias(span) {
                        self.name(Case::Upper, "enum", name, span);
                    }
                    for variant in variants {
                        self.name(Case::Upper, "variant", &variant.name, &variant.span);
                        if matches!(variant.kind, EnumVariantKind::Fields(_)) {
                            self.labels("field", &variant.declaration_span);
                        }
                    }
                    self.statements(methods, true);
                }
                Stmt::Interface {
                    name,
                    methods,
                    span,
                    ..
                } => {
                    if !alias(span) {
                        self.name(Case::Upper, "interface", name, span);
                    }
                    for method in methods {
                        if !(method.name.starts_with("__") && method.name.ends_with("__"))
                            && !u_syntax::documentation(text, method.span.start)
                                .is_some_and(|doc| doc.alias.is_some())
                        {
                            self.value("method", &method.name, &method.span);
                            self.labels("parameter", &method.span);
                        }
                    }
                }
                Stmt::Impl { body, callable, .. } => {
                    self.statements(body, true);
                    if let Some(call) = callable {
                        self.parameters(&call.params, false);
                        self.expression(&call.body);
                    }
                }
                Stmt::Unpack { pattern, value, .. } => {
                    self.pattern(pattern);
                    self.expression(value);
                }
                Stmt::UnpackAssign { value, .. }
                | Stmt::Return {
                    value: Some(value), ..
                }
                | Stmt::Yield {
                    value: Some(value), ..
                }
                | Stmt::Expr(value) => self.expression(value),
                Stmt::Use { .. }
                | Stmt::Mod { .. }
                | Stmt::ExternC { .. }
                | Stmt::Return { value: None, .. }
                | Stmt::Yield { value: None, .. } => {}
            }
        }
    }

    fn pattern(&mut self, pattern: &BindingPattern) {
        match pattern {
            BindingPattern::Name(name, span)
            | BindingPattern::Rest {
                name,
                name_span: span,
                ..
            } => self.value("binding", name, span),
            BindingPattern::Tuple(items, _) => {
                for item in items {
                    self.pattern(item);
                }
            }
        }
    }

    fn preferred_name(&self, span: &Span) -> Option<&'static str> {
        self.preferred_names?.get(span).copied()
    }

    fn migration(&mut self, name: &str, range: Span, current: Option<&str>) {
        if let Some(current) = current
            && let Some(token) = self
                .tokens(&range)
                .iter()
                .find(|token| self.text.get(token.span.clone()) == Some(name))
        {
            self.problems.push(Problem {
                path: self.path.to_owned(),
                span: token.span.clone(),
                message: format!("style: use `{current}` for the standard spelling of `{name}`"),
            });
        }
    }

    fn expression(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Name(name) => {
                self.migration(name, expr.span.clone(), self.preferred_name(&expr.span));
            }
            ExprKind::Member { target, name, .. } => {
                let suggestion = if self.builtin_bridge
                    && matches!(self.types.get(&target.span), Some(Type::Module(id)) if id == "python")
                {
                    u_syntax::contracts::renamed_member("python", name)
                } else {
                    self.preferred_name(&expr.span)
                };
                self.migration(name, target.span.end..expr.span.end, suggestion);
            }
            ExprKind::Call { args, .. } => {
                for arg in args {
                    if let Some(label) = &arg.name {
                        self.migration(
                            label,
                            arg.span.start..arg.value.span.start,
                            self.preferred_name(&arg.span),
                        );
                    }
                }
            }
            ExprKind::Block(items) | ExprKind::GeneratorBody(items) => {
                self.statements(items, false)
            }
            ExprKind::Lambda { params, .. } => self.parameters(params, false),
            ExprKind::For { binding, .. }
            | ExprKind::With {
                binding: Some(binding),
                ..
            } => self.pattern(binding),
            ExprKind::Comprehension { clauses, .. } => {
                for clause in clauses {
                    self.pattern(&clause.binding);
                }
            }
            ExprKind::Try { handlers, .. } => {
                for (name, span) in handlers.iter().filter_map(|h| h.binding.as_ref()) {
                    self.value("binding", name, span);
                }
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms.iter().filter(|a| !a.bindings.is_empty()) {
                    let tokens = self.tokens(&(arm.span.start..arm.body.span.start));
                    let spans = tokens
                        .iter()
                        .skip_while(|t| !matches!(t.kind, TokenKind::LParen))
                        .filter(|t| matches!(t.kind, TokenKind::Ident(_)))
                        .map(|t| t.span.clone())
                        .collect::<Vec<_>>();
                    for (name, span) in arm.bindings.iter().zip(spans) {
                        self.value("binding", name, &span);
                    }
                }
            }
            _ => {}
        }
        u_syntax::child_expressions(expr, |child| self.expression(child));
    }
}
