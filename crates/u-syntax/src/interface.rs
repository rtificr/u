//! Interface files share the source type grammar and formal parameters.
//! Keep declarations structurally complete even when they have no body.
use super::{
    InterfaceItem, InterfaceMethod, InterfaceProgram, Param, ParameterKind, ParameterSpec,
    ParseError, Parser, TokenKind,
};
use std::collections::HashSet;

pub fn parse_interface(
    source_name: impl Into<String>,
    text: &str,
) -> Result<InterfaceProgram, ParseError> {
    let mut parser = Parser::new(source_name.into(), text)?;
    parser.skip_separators();
    parser.expect(&TokenKind::Module, "interface files start with `module`")?;
    let module_start = parser.tokens[parser.pos].span.start;
    let module = parser.module_path()?;
    let module_span = module_start..parser.previous_end();
    parser.interface_boundary(false)?;
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    while !parser.at(&TokenKind::Eof) {
        let start = parser.tokens[parser.pos].span.clone();
        let item = match parser.peek() {
            TokenKind::Fn => {
                let method = parser.interface_signature()?;
                InterfaceItem::Function {
                    name: method.name,
                    span: method.span,
                    type_params: method.type_params,
                    params: method.params,
                    param_specs: method.param_specs,
                    return_type: method.return_type,
                }
            }
            TokenKind::Class => parser.interface_class()?,
            TokenKind::Let | TokenKind::Const => {
                let (name, type_name, constant) = parser.interface_field()?;
                InterfaceItem::Value {
                    name,
                    type_name,
                    span: start.start..parser.previous_end(),
                    constant,
                }
            }
            _ => {
                return Err(
                    parser.err("expected `fn`, `class`, `let` or `const` in interface file")
                );
            }
        };
        let name = match &item {
            InterfaceItem::Function { name, .. }
            | InterfaceItem::Class { name, .. }
            | InterfaceItem::Value { name, .. } => name,
        };
        if !seen.insert(name.clone()) {
            return Err(parser.at_span(start, "duplicate interface declaration"));
        }
        items.push(item);
        parser.interface_boundary(false)?;
    }
    Ok(InterfaceProgram {
        module,
        module_span,
        items,
        annotations: parser.annotations,
    })
}

impl Parser {
    fn interface_boundary(&mut self, member: bool) -> Result<(), ParseError> {
        if self.is_separator() {
            self.skip_separators();
        } else if !self.at(&TokenKind::Eof) && !(member && self.at(&TokenKind::RBrace)) {
            return Err(self.err("expected a newline or `;` after interface declaration"));
        }
        Ok(())
    }
    fn interface_field(&mut self) -> Result<(String, String, bool), ParseError> {
        let constant = matches!(self.next().kind, TokenKind::Const);
        let (name, _) = self.ident()?;
        self.expect(&TokenKind::Colon, "expected `:` after interface field")?;
        Ok((name, self.type_name()?, constant))
    }
    fn interface_class(&mut self) -> Result<InterfaceItem, ParseError> {
        let start = self.next().span.start;
        let name = self.ident()?.0;
        let type_params = self.type_parameters()?;
        self.expect(&TokenKind::LBrace, "expected class body")?;
        self.skip_separators();
        let mut methods = Vec::new();
        let mut fields = Vec::new();
        let mut field_spans = Vec::new();
        let mut seen = HashSet::new();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            let start = self.tokens[self.pos].span.clone();
            let name = match self.peek() {
                TokenKind::Let | TokenKind::Const => {
                    let field = self.interface_field()?;
                    let name = field.0.clone();
                    field_spans.push(start.start..self.previous_end());
                    fields.push(field);
                    name
                }
                TokenKind::Fn => {
                    let method = self.interface_signature()?;
                    let name = method.name.clone();
                    methods.push(method);
                    name
                }
                _ => {
                    return Err(
                        self.err("interface classes contain fields and method declarations")
                    );
                }
            };
            if !seen.insert(name) {
                return Err(self.at_span(start, "duplicate interface class member"));
            }
            self.interface_boundary(true)?;
        }
        self.expect(&TokenKind::RBrace, "expected `}` after interface class")?;
        Ok(InterfaceItem::Class {
            name,
            type_params,
            span: start..self.previous_end(),
            methods,
            fields,
            field_spans,
        })
    }
    pub(super) fn interface_signature(&mut self) -> Result<InterfaceMethod, ParseError> {
        let start = self
            .expect(&TokenKind::Fn, "expected interface method")?
            .span
            .start;
        let name = self.ident()?.0;
        let type_params = self.type_parameters()?;
        let (params, param_specs) = self.call_parameters(true)?;
        let params = params.into_iter().map(|p| (p.name, p.annotation)).collect();
        let return_type = self.return_type()?;
        Ok(InterfaceMethod {
            name,
            type_params,
            params,
            param_specs,
            return_type,
            span: start..self.previous_end(),
        })
    }

    fn host_default(&mut self) -> Result<bool, ParseError> {
        if !self.consume(&TokenKind::Eq) {
            return Ok(false);
        }
        if !self.at(&TokenKind::Dot) {
            return Err(self.err("expected `...` for an omitted host default"));
        }
        self.ellipsis()?;
        Ok(true)
    }

    pub(super) fn ellipsis(&mut self) -> Result<(), ParseError> {
        let first = self.expect(&TokenKind::Dot, "expected `...`")?;
        for offset in 1..3 {
            let dot = self.expect(&TokenKind::Dot, "expected three dots in `...`")?;
            if dot.span.start != first.span.start + offset {
                return Err(self.at_span(dot.span, "the dots of `...` must be adjacent"));
            }
        }
        Ok(())
    }

    /// Shared shape grammar. Interfaces mark defaults by ellipsis. U
    /// declarations store the unevaluated expression on the parameter.
    pub(super) fn call_parameters(
        &mut self,
        host: bool,
    ) -> Result<(Vec<Param>, Vec<ParameterSpec>), ParseError> {
        self.expect(&TokenKind::LParen, "expected `(` before parameters")?;
        self.lines();
        let mut params = Vec::new();
        let mut specs = Vec::<ParameterSpec>::new();
        let mut names = HashSet::new();
        let mut slash = false;
        let mut keyword_only = false;
        let mut bare_star = None;
        let mut default_seen = false;
        let mut finished = false;
        while !self.at(&TokenKind::RParen) {
            if finished {
                return Err(self.err("no parameters can follow a variadic keyword parameter"));
            }
            if self.at(&TokenKind::Slash) {
                let span = self.next().span;
                if slash || params.is_empty() || keyword_only {
                    return Err(self.at_span(
                        span,
                        "`/` must follow positional parameters once, before `*`",
                    ));
                }
                for spec in &mut specs {
                    spec.kind = ParameterKind::PositionalOnly;
                }
                slash = true;
            } else if self.at(&TokenKind::Star) || self.at(&TokenKind::Power) {
                let marker = self.next();
                let kind = if marker.kind == TokenKind::Power {
                    finished = true;
                    Some(ParameterKind::VarKeyword)
                } else {
                    if keyword_only {
                        return Err(self.at_span(
                            marker.span,
                            "duplicate `*` or variadic positional parameter",
                        ));
                    }
                    keyword_only = true;
                    if matches!(self.peek(), TokenKind::Ident(_)) {
                        Some(ParameterKind::VarPositional)
                    } else {
                        bare_star = Some(marker.span);
                        None
                    }
                };
                if let Some(kind) = kind {
                    let param = self.parameter(&mut names, false)?;
                    if self.at(&TokenKind::Eq) {
                        return Err(self.err("variadic parameters cannot have defaults"));
                    }
                    params.push(param);
                    specs.push(ParameterSpec {
                        kind,
                        optional: false,
                    });
                }
            } else {
                let mut param = self.parameter(&mut names, false)?;
                let optional = if host {
                    self.host_default()?
                } else if self.consume(&TokenKind::Eq) {
                    self.lines();
                    param.default = Some(Box::new(self.expr(0)?));
                    true
                } else {
                    false
                };
                let kind = if keyword_only {
                    bare_star = None;
                    ParameterKind::KeywordOnly
                } else {
                    if !optional && default_seen {
                        return Err(self.at_span(
                            param.span,
                            "required positional parameter follows an optional parameter",
                        ));
                    }
                    default_seen = optional;
                    ParameterKind::PositionalOrNamed
                };
                params.push(param);
                specs.push(ParameterSpec { kind, optional });
            }
            if !self.comma_more(&TokenKind::RParen) {
                break;
            }
        }
        if let Some(span) = bare_star {
            return Err(self.at_span(span, "`*` must be followed by a keyword-only parameter"));
        }
        self.expect(
            &TokenKind::RParen,
            "expected closing delimiter after parameters",
        )?;
        for (param, spec) in params.iter_mut().zip(&specs) {
            param.kind = spec.kind;
        }
        Ok((params, specs))
    }
}
