//! Source representation, Logos lexer, and hand-written parser for U.
mod ast;
mod bindings;
mod c_abi;
pub mod contracts;
mod documentation;
mod expression;
pub mod format_spec;
mod generator;
mod interface;
mod lexer;
mod types;
mod walk;

pub use ast::*;
pub use c_abi::validate_c_signature;
pub use contracts::{CORE_SOURCES, core_programs, validate_argument_labels, validate_lang_link};
pub use documentation::{Documentation, doc_comment, documentation, module_documentation};
pub use generator::{generator_body_errors, validate_generator_body};
pub use interface::parse_interface;
pub use lexer::*;
pub use types::{TypeExpr, TypeExprKind, parse_type_expr};
pub use walk::{child_expressions, decorators, statements};

use miette::{Diagnostic, NamedSource, SourceSpan};
use thiserror::Error;

pub type Span = std::ops::Range<usize>;

#[derive(Debug, Error, Diagnostic)]
#[error("{message}")]
#[diagnostic(code(u::parse))]
pub struct ParseError {
    pub message: String,
    #[source_code]
    pub src: NamedSource<String>,
    #[label]
    pub span: SourceSpan,
}

pub fn parse(source_name: impl Into<String>, text: &str) -> Result<Program, ParseError> {
    let mut parser = Parser::new(source_name.into(), text)?;
    let items = parser.statement_list(false)?;
    Ok(Program {
        items,
        annotations: parser.annotations,
    })
}

/// Best-effort parsing for editors. Applications executing code must call
/// `parse` instead. A failed statement is never executed as partial syntax.
pub fn parse_recovering(source_name: impl Into<String>, text: &str) -> (Program, Vec<ParseError>) {
    let mut parser = Parser::from_tokens(source_name.into(), text, lexer::scan(text, true));
    parser.recover = true;
    let items = match parser.statement_list(false) {
        Ok(items) => items,
        Err(error) => {
            parser.errors.push(error);
            Vec::new()
        }
    };
    // Synchronization can skip tokens inside a broken statement. Preserve
    // lexical diagnostics from those skipped ranges as well.
    for token in &parser.tokens {
        if parser.errors.len() >= 64 {
            break;
        }
        if let TokenKind::Invalid(message) = &token.kind
            && !parser
                .errors
                .iter()
                .any(|e| e.span.offset() == token.span.start && e.span.len() == token.span.len())
        {
            parser
                .errors
                .push(parser.at_span(token.span.clone(), message));
        }
    }
    parser.errors.sort_by_key(|e| e.span.offset());
    (
        Program {
            items,
            annotations: parser.annotations,
        },
        parser.errors,
    )
}

// Bound both recursive descent and left-associated chains. The AST is walked
// recursively by the checker and the interpreter, including on editor input.
const MAX_NESTING: usize = 48;
struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    split_angle: Option<usize>,
    subscript_start: Option<usize>,
    depth: usize,
    generator: bool,
    source: NamedSource<String>,
    recover: bool,
    errors: Vec<ParseError>,
    annotations: Vec<TypeExpr>,
}
impl Parser {
    fn new(name: String, text: &str) -> Result<Self, ParseError> {
        let tokens = lex(name.clone(), text).map_err(|e| ParseError {
            message: e.message,
            src: e.src,
            span: e.span,
        })?;
        Ok(Self::from_tokens(name, text, tokens))
    }
    fn from_tokens(name: String, text: &str, tokens: Vec<Token>) -> Self {
        Self {
            recover: false,
            errors: Vec::new(),
            tokens,
            pos: 0,
            split_angle: None,
            subscript_start: None,
            depth: 0,
            generator: false,
            source: NamedSource::new(name, text.into()),
            annotations: Vec::new(),
        }
    }
    fn nested<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        let saved = self.depth;
        self.deeper()?;
        let result = f(self);
        self.depth = saved;
        result
    }
    fn deeper(&mut self) -> Result<(), ParseError> {
        if self.depth >= MAX_NESTING {
            return Err(self.err("syntax nesting limit exceeded"));
        }
        self.depth += 1;
        Ok(())
    }
    fn statement_list(&mut self, block: bool) -> Result<Vec<Stmt>, ParseError> {
        let mut items = Vec::new();
        self.skip_separators();
        while !self.at(&TokenKind::Eof) && !(block && self.at(&TokenKind::RBrace)) {
            let saved = self.pos;
            let count = self.annotations.len();
            match self.statement().and_then(|stmt| {
                self.boundary(block)?;
                Ok(stmt)
            }) {
                Ok(stmt) => items.push(stmt),
                Err(error) if self.recover => {
                    if self.errors.len() >= 64 {
                        self.pos = self.tokens.len() - 1;
                        break;
                    }
                    // A truncated function can unwind through several open
                    // blocks. Avoid repeating the same missing brace at EOF.
                    if !self.errors.last().is_some_and(|previous| {
                        previous.span == error.span && previous.message == error.message
                    }) {
                        self.errors.push(error);
                    }
                    self.annotations.truncate(count);
                    self.synchronize(saved, block);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(items)
    }
    fn synchronize(&mut self, saved: usize, block: bool) {
        // Resume in the same scope. A failed expression can already have
        // consumed a newline or a closing brace, so rescan the failed item
        // from its first token and leave the enclosing brace for its parser.
        self.pos = saved;
        let mut braces = 0usize;
        while !self.at(&TokenKind::Eof) {
            match self.peek() {
                TokenKind::RBrace if braces == 0 && block => break,
                TokenKind::LBrace => braces += 1,
                TokenKind::RBrace => braces = braces.saturating_sub(1),
                TokenKind::Newline if braces == 0 => {
                    // A continuation of the failed operand belongs to the
                    // same statement. Leave a new rest assignment intact.
                    if self.consume_member_dot() {
                        continue;
                    }
                    break;
                }
                TokenKind::Semi if braces == 0 => break,
                _ => {}
            }
            self.pos += 1;
        }
        self.skip_separators();
    }
    fn member_boundary(&mut self) -> Result<(), ParseError> {
        // Preserve the compact class syntax (`let x=0 fn init(...) ...`)
        // without accepting a second expression as another member.
        if matches!(
            self.peek(),
            TokenKind::Fn | TokenKind::Let | TokenKind::Const | TokenKind::At
        ) {
            Ok(())
        } else {
            self.boundary(true)
        }
    }
    fn boundary(&mut self, block: bool) -> Result<(), ParseError> {
        if self.is_separator() {
            self.skip_separators();
        } else if !self.at(&TokenKind::Eof) && !(block && self.at(&TokenKind::RBrace)) {
            return Err(self.err("expected a newline or `;` between statements"));
        }
        Ok(())
    }
    fn statement(&mut self) -> Result<Stmt, ParseError> {
        self.nested(|this| {
            let decorators = this.decorators()?;
            this.declaration(decorators)
        })
    }
    // A contextual keyword must not escape the current function, even
    // when the editor recovers from an error in a nested declaration.
    fn generator_scope<T>(
        &mut self,
        enabled: bool,
        parse: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        let previous = std::mem::replace(&mut self.generator, enabled);
        let result = parse(self);
        self.generator = previous;
        result
    }
    fn parameters(&mut self) -> Result<Vec<Param>, ParseError> {
        self.expect(&TokenKind::LParen, "expected `(` before parameters")?;
        self.formals(TokenKind::RParen)
    }
    // Lambdas share the fixed parameter list of intrinsic and native
    // declarations. Only a pipe-delimited list permits inferred types.
    fn formals(&mut self, end: TokenKind) -> Result<Vec<Param>, ParseError> {
        self.lines();
        let mut params = Vec::new();
        let mut names = std::collections::HashSet::new();
        while !self.at(&end) {
            params.push(self.parameter(&mut names, end == TokenKind::Pipe)?);
            if !self.comma_more(&end) {
                break;
            }
        }
        self.expect(&end, "expected closing delimiter after parameters")?;
        Ok(params)
    }
    fn parameter(
        &mut self,
        names: &mut std::collections::HashSet<String>,
        lambda: bool,
    ) -> Result<Param, ParseError> {
        let (name, span) = self.ident()?;
        if !names.insert(name.clone()) {
            return Err(self.at_span(span, "duplicate parameter name"));
        }
        let annotation = if self.consume(&TokenKind::Colon) {
            self.type_name()?
        } else if lambda {
            String::new()
        } else {
            return Err(self.err("expected `:` and a type after parameter name"));
        };
        Ok(Param {
            kind: ParameterKind::default(),
            default: None,
            name,
            span,
            annotation,
        })
    }
    fn return_type(&mut self) -> Result<String, ParseError> {
        if self.consume(&TokenKind::Arrow) {
            self.type_name()
        } else {
            Ok("()".into())
        }
    }
    fn lines(&mut self) {
        while self.consume(&TokenKind::Newline) {}
    }
    fn comma_more(&mut self, end: &TokenKind) -> bool {
        self.lines();
        if !self.consume(&TokenKind::Comma) {
            return false;
        }
        self.lines();
        !self.at(end)
    }
    fn previous_end(&self) -> usize {
        if self.split_angle == Some(self.pos) {
            self.tokens[self.pos].span.start
        } else {
            self.tokens[self.pos.saturating_sub(1)].span.end
        }
    }
    fn declaration(&mut self, decorators: Vec<Decorator>) -> Result<Stmt, ParseError> {
        let lang = self.language_intrinsic(&decorators)?;
        match self.peek() {
            TokenKind::Let | TokenKind::Const => self.let_stmt(lang, decorators),
            TokenKind::Fn => self.generator_scope(false, |p| p.def_stmt(lang, decorators)),
            TokenKind::Class => self.generator_scope(false, |p| p.class_stmt(lang, decorators)),
            TokenKind::Mod => self.mod_stmt(decorators),
            TokenKind::Extern => self.extern_c_stmt(decorators),
            TokenKind::Enum => self.generator_scope(false, |p| p.enum_stmt(decorators)),
            TokenKind::Interface => self.generator_scope(false, |p| p.interface_stmt(decorators)),
            TokenKind::Impl => self.generator_scope(false, |p| p.impl_stmt(decorators)),
            TokenKind::Use => self.use_stmt(decorators),
            TokenKind::Pub => self.public_stmt(decorators),
            TokenKind::Return if decorators.is_empty() => self.return_stmt(),
            TokenKind::Ident(name)
                if self.generator && name == "yield" && decorators.is_empty() =>
            {
                self.yield_stmt()
            }
            _ if decorators.is_empty() => self.expression_statement(),
            _ => Err(self.err("decorators must annotate a declaration")),
        }
    }
    fn decorators(&mut self) -> Result<Vec<Decorator>, ParseError> {
        let mut decorators = Vec::new();
        while self.at(&TokenKind::At) {
            let start = self.next().span.start;
            let name = self.module_path()?.join(".");
            let mut arguments = Vec::new();
            let factory = self.consume(&TokenKind::LParen);
            let end = if factory {
                self.lines();
                if !self.at(&TokenKind::RParen) {
                    loop {
                        arguments.push(self.expr(0)?);
                        if !self.comma_more(&TokenKind::RParen) {
                            break;
                        }
                    }
                }
                self.expect(&TokenKind::RParen, "expected `)` after decorator arguments")?
                    .span
                    .end
            } else {
                self.tokens[self.pos.saturating_sub(1)].span.end
            };
            decorators.push(Decorator {
                name,
                arguments,
                factory,
                span: start..end,
            });
            self.skip_separators();
        }
        Ok(decorators)
    }
    fn language_intrinsic(&self, decorators: &[Decorator]) -> Result<Option<String>, ParseError> {
        let mut links = decorators
            .iter()
            .filter(|decorator| decorator.name == "lang");
        let Some(decorator) = links.next() else {
            return Ok(None);
        };
        if let Some(extra) = links.next() {
            return Err(self.at_span(extra.span.clone(), "duplicate `@lang` attribute"));
        }
        match decorator.arguments.as_slice() {
            [
                Expr {
                    kind: ExprKind::Str(name),
                    ..
                },
            ] => Ok(Some(name.clone())),
            _ => Err(self.at_span(
                decorator.span.clone(),
                "`@lang` requires exactly one string intrinsic name",
            )),
        }
    }
    fn let_stmt(
        &mut self,
        lang: Option<String>,
        decorators: Vec<Decorator>,
    ) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        let constant = matches!(self.tokens[self.pos - 1].kind, TokenKind::Const);
        if self.at(&TokenKind::LParen)
            || self.at(&TokenKind::Dot)
            || matches!(
                self.tokens.get(self.pos + 1).map(|t| &t.kind),
                Some(TokenKind::Comma)
            )
        {
            if !decorators.is_empty() {
                return Err(self.err("an unpacking declaration cannot have decorators"));
            }
            let pattern = self.binding_pattern()?;
            self.expect(&TokenKind::Eq, "expected `=` after binding pattern")?;
            let value = self.statement_value()?;
            return Ok(Stmt::Unpack {
                pattern,
                span: start..value.span.end,
                value,
                constant,
            });
        }
        let (name, _) = self.ident()?;
        let annotation = if self.consume(&TokenKind::Colon) {
            Some(self.type_name()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "expected `=` after binding name")?;
        let value = self.statement_value()?;
        let end = value.span.end;
        Ok(Stmt::Let {
            name,
            annotation,
            value,
            constant,
            lang,
            decorators,
            span: start..end,
            public: false,
        })
    }
    fn def_stmt(
        &mut self,
        lang: Option<String>,
        decorators: Vec<Decorator>,
    ) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        let generator = self.consume(&TokenKind::Star);
        if generator && lang.is_some() {
            return Err(self.err("@lang functions cannot be generators"));
        }
        let (name, _) = self.ident()?;
        let type_params = self.type_parameters()?;
        let params = if lang.is_some() {
            self.parameters()?
        } else {
            self.call_parameters(false)?.0
        };
        let return_type = self.return_type()?;
        let body = if lang.is_some()
            && (self.is_separator() || self.at(&TokenKind::Eof) || self.at(&TokenKind::RBrace))
        {
            let offset = self.tokens[self.pos].span.start;
            Expr {
                kind: ExprKind::Tuple(Vec::new()),
                span: offset..offset,
            }
        } else {
            self.function_body(generator)?
        };
        let end = body.span.end;
        Ok(Stmt::Def {
            name,
            type_params,
            params,
            return_type,
            body,
            lang,
            decorators,
            span: start..end,
            public: false,
        })
    }
    fn class_stmt(
        &mut self,
        lang: Option<String>,
        decorators: Vec<Decorator>,
    ) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        let name = self.ident()?.0;
        let type_params = self.type_parameters()?;
        let superclass = if self.consume(&TokenKind::Colon) {
            Some(self.ident()?.0)
        } else {
            None
        };
        self.expect(&TokenKind::LBrace, "expected class body")?;
        let mut body = Vec::new();
        self.skip_separators();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            body.push(self.statement()?);
            self.member_boundary()?;
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected closing brace after class")?
            .span
            .end;
        Ok(Stmt::Class {
            name,
            superclass,
            type_params,
            body,
            lang,
            decorators,
            span: start..end,
            public: false,
        })
    }
    fn use_stmt(&mut self, decorators: Vec<Decorator>) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        let tree = self.use_tree(Vec::new())?;
        let end = self.tokens[self.pos - 1].span.end;
        Ok(Stmt::Use {
            tree,
            decorators,
            span: start..end,
        })
    }
    fn use_tree(&mut self, prefix: Vec<String>) -> Result<UseTree, ParseError> {
        self.nested(|parser| parser.use_tree_inner(prefix))
    }
    fn use_tree_inner(&mut self, mut prefix: Vec<String>) -> Result<UseTree, ParseError> {
        prefix.push(self.ident()?.0);
        while self.consume(&TokenKind::Dot) {
            if self.consume(&TokenKind::LBrace) {
                let mut items = Vec::new();
                self.lines();
                if !self.at(&TokenKind::RBrace) {
                    loop {
                        items.push(self.use_tree(prefix.clone())?);
                        if !self.comma_more(&TokenKind::RBrace) {
                            break;
                        }
                    }
                }
                self.expect(&TokenKind::RBrace, "expected `}` after use group")?;
                return Ok(UseTree::Group {
                    path: prefix,
                    items,
                });
            }
            if self.consume(&TokenKind::Star) {
                return Ok(UseTree::Wildcard { path: prefix });
            }
            prefix.push(self.ident()?.0);
        }
        let alias = if self.consume(&TokenKind::As) {
            Some(self.ident()?.0)
        } else {
            None
        };
        Ok(UseTree::Path {
            path: prefix,
            alias,
        })
    }
    fn mod_stmt(&mut self, decorators: Vec<Decorator>) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        let mut paths = Vec::new();
        if self.consume(&TokenKind::LBrace) {
            self.lines();
            loop {
                paths.push(self.module_path()?);
                if !self.comma_more(&TokenKind::RBrace) {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace, "expected `}` after module group")?;
        } else {
            paths.push(self.module_path()?);
        }
        let end = self.tokens[self.pos - 1].span.end;
        Ok(Stmt::Mod {
            paths,
            decorators,
            span: start..end,
            public: false,
        })
    }
    fn extern_c_stmt(&mut self, decorators: Vec<Decorator>) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        let (backend, span) = self.ident()?;
        if backend != "c" {
            return Err(self.at_span(span, "only `extern c` is supported"));
        }
        let token = self.next();
        let library = match token.kind {
            TokenKind::Str(value) => value,
            _ => return Err(self.at_span(token.span, "expected C library name")),
        };
        self.expect(&TokenKind::LBrace, "expected extern body")?;
        self.skip_separators();
        let mut functions = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            let function_start = self
                .expect(&TokenKind::Fn, "expected function declaration")?
                .span
                .start;
            let (name, _) = self.ident()?;
            let (param_names, params) = self
                .parameters()?
                .into_iter()
                .map(|p| (p.name, p.annotation))
                .unzip();
            self.expect(&TokenKind::Arrow, "expected return type")?;
            let return_type = self.type_name()?;
            let symbol = if self.consume(&TokenKind::As) {
                let token = self.next();
                match token.kind {
                    TokenKind::Str(value) => value,
                    _ => {
                        return Err(self.at_span(
                            token.span,
                            "expected a quoted foreign symbol name after `as`",
                        ));
                    }
                }
            } else {
                name.clone()
            };
            let end = self.tokens[self.pos - 1].span.end;
            functions.push(ForeignFunction {
                name,
                symbol,
                param_names,
                params,
                return_type,
                span: function_start..end,
            });
            self.skip_separators();
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected `}` after extern body")?
            .span
            .end;
        Ok(Stmt::ExternC {
            library,
            functions,
            decorators,
            span: start..end,
        })
    }
    fn enum_stmt(&mut self, decorators: Vec<Decorator>) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        let (name, _) = self.ident()?;
        let type_params = self.type_parameters()?;
        let discriminator_type = if self.consume(&TokenKind::Colon) {
            Some(self.type_name()?)
        } else {
            None
        };
        self.expect(&TokenKind::LBrace, "expected enum body")?;
        self.skip_separators();
        let mut variants = Vec::new();
        let mut methods = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            if self.at(&TokenKind::Fn) {
                methods.push(self.def_stmt(None, Vec::new())?);
                self.skip_separators();
                continue;
            }
            let declaration_start = self.tokens[self.pos].span.start;
            let discriminator = if discriminator_type.is_some() {
                let neg = self.consume(&TokenKind::Minus);
                let token = self.next();
                let literal = match token.kind {
                    TokenKind::Int(value) if neg => EnumDiscriminant::Int(-value),
                    TokenKind::MinMagnitude if neg => EnumDiscriminant::Int(i64::MIN),
                    TokenKind::Float(value) if neg => EnumDiscriminant::Float(-value),
                    _ if neg => return Err(self.at_span(token.span, "expected a number after `-`")),
                    TokenKind::Int(value) => EnumDiscriminant::Int(value),
                    TokenKind::Float(value) => EnumDiscriminant::Float(value),
                    TokenKind::True => EnumDiscriminant::Bool(true),
                    TokenKind::False => EnumDiscriminant::Bool(false),
                    TokenKind::Str(value) => EnumDiscriminant::Str(value),
                    _ => {
                        return Err(
                            self.at_span(token.span, "expected a literal enum discriminator")
                        );
                    }
                };
                self.expect(&TokenKind::Colon, "expected `:` after enum discriminator")?;
                Some(literal)
            } else {
                None
            };
            let (variant, span) = self.ident()?;
            let kind = if self.consume(&TokenKind::LParen) {
                let mut fields = Vec::new();
                self.lines();
                if !self.at(&TokenKind::RParen) {
                    loop {
                        fields.push(self.type_name()?);
                        if !self.comma_more(&TokenKind::RParen) {
                            break;
                        }
                    }
                }
                self.expect(&TokenKind::RParen, "expected `)` after tuple variant")?;
                EnumVariantKind::Tuple(fields)
            } else if self.consume(&TokenKind::LBrace) {
                let mut fields = Vec::new();
                self.skip_separators();
                while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
                    let (field, _) = self.ident()?;
                    self.expect(&TokenKind::Colon, "field variants require a field type")?;
                    let ty = self.type_name()?;
                    fields.push((field, ty));
                    self.consume(&TokenKind::Comma);
                    self.skip_separators();
                }
                self.expect(&TokenKind::RBrace, "expected `}` after field variant")?;
                EnumVariantKind::Fields(fields)
            } else {
                EnumVariantKind::Unit
            };
            variants.push(EnumVariant {
                name: variant,
                kind,
                discriminator,
                declaration_span: declaration_start..self.previous_end(),
                span,
            });
            self.consume(&TokenKind::Comma);
            self.skip_separators();
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected `}` after enum")?
            .span
            .end;
        Ok(Stmt::Enum {
            name,
            type_params,
            discriminator_type,
            variants,
            methods,
            decorators,
            span: start..end,
            public: false,
        })
    }
    fn interface_stmt(&mut self, decorators: Vec<Decorator>) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        let name = self.ident()?.0;
        let type_params = self.type_parameters()?;
        self.expect(&TokenKind::LBrace, "expected interface body")?;
        self.skip_separators();
        let mut methods = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            methods.push(self.interface_signature()?);
            self.skip_separators();
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected `}` after interface")?
            .span
            .end;
        Ok(Stmt::Interface {
            name,
            type_params,
            methods,
            decorators,
            span: start..end,
            public: false,
        })
    }
    fn impl_stmt(&mut self, decorators: Vec<Decorator>) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        if self.consume(&TokenKind::Fn) {
            return self.callable_impl_stmt(start, decorators);
        }
        let interface = self.ident()?.0;
        let interface_args = self.type_arguments()?;
        self.expect(&TokenKind::For, "expected `for` in implementation")?;
        let target = self.ident()?.0;
        let target_args = self.type_arguments()?;
        self.expect(&TokenKind::LBrace, "expected implementation body")?;
        let mut body = Vec::new();
        self.skip_separators();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            body.push(self.statement()?);
            self.member_boundary()?;
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected `}` after implementation")?
            .span
            .end;
        Ok(Stmt::Impl {
            interface,
            interface_args,
            target,
            target_args,
            body,
            callable: None,
            decorators,
            span: start..end,
        })
    }
    fn callable_impl_stmt(
        &mut self,
        start: usize,
        decorators: Vec<Decorator>,
    ) -> Result<Stmt, ParseError> {
        let generator = self.consume(&TokenKind::Star);
        let params = self.call_parameters(false)?.0;
        let return_type = self.return_type()?;
        let interface_args = Vec::new();
        self.expect(&TokenKind::For, "expected `for` in callable implementation")?;
        let target = self.ident()?.0;
        let target_args = self.type_arguments()?;
        let body = self.function_body(generator)?;
        let end = body.span.end;
        let interface = format!(
            "fn({}) -> {return_type}",
            params
                .iter()
                .map(|parameter| parameter.annotation.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
        Ok(Stmt::Impl {
            interface,
            interface_args,
            target,
            target_args,
            body: Vec::new(),
            callable: Some(CallableImpl {
                params,
                return_type,
                body,
            }),
            decorators,
            span: start..end,
        })
    }
    fn module_path(&mut self) -> Result<Vec<String>, ParseError> {
        let mut path = vec![self.ident()?.0];
        while self.consume(&TokenKind::Dot) {
            path.push(self.ident()?.0);
        }
        Ok(path)
    }
    fn public_stmt(&mut self, mut decorators: Vec<Decorator>) -> Result<Stmt, ParseError> {
        let modifier = self.next().span;
        decorators.extend(self.decorators()?);
        if self.at(&TokenKind::Pub) {
            return Err(self.err("duplicate `pub` modifier"));
        }
        let mut statement = self.declaration(decorators)?;
        match &mut statement {
            Stmt::Let { public, .. }
            | Stmt::Def { public, .. }
            | Stmt::Class { public, .. }
            | Stmt::Enum { public, .. }
            | Stmt::Interface { public, .. }
            | Stmt::Mod { public, .. } => *public = true,
            _ => return Err(self.at_span(modifier, "pub requires a declaration")),
        }
        Ok(statement)
    }
    fn return_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        if self.is_separator() || self.at(&TokenKind::RBrace) || self.at(&TokenKind::Eof) {
            return Ok(Stmt::Return {
                value: None,
                span: start..self.previous_end(),
            });
        }
        let value = self.statement_value()?;
        Ok(Stmt::Return {
            value: Some(value),
            span: start..self.previous_end(),
        })
    }
    fn yield_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span.start;
        let delegated = matches!(self.peek(), TokenKind::Ident(name) if name == "from");
        if delegated {
            self.next();
        }
        let value =
            if self.is_separator() || self.at(&TokenKind::RBrace) || self.at(&TokenKind::Eof) {
                if delegated {
                    return Err(self.at_span(
                        start..self.previous_end(),
                        "yield from requires an iterable",
                    ));
                }
                None
            } else {
                Some(self.statement_value()?)
            };
        Ok(Stmt::Yield {
            value,
            delegated,
            span: start..self.previous_end(),
        })
    }
    fn function_body(&mut self, generator: bool) -> Result<Expr, ParseError> {
        if !generator {
            return self.body();
        }
        if !self.at(&TokenKind::LBrace) {
            return Err(self.err("a generator function requires a brace body"));
        }
        self.generator_scope(true, |p| p.brace_body(ExprKind::GeneratorBody))
    }
    fn body(&mut self) -> Result<Expr, ParseError> {
        if self.consume(&TokenKind::Colon) {
            self.expr(0)
        } else if self.at(&TokenKind::LBrace) {
            self.brace_body(ExprKind::Block)
        } else {
            Err(self.err("expected `:` expression or `{` block"))
        }
    }
    fn brace_body(&mut self, kind: fn(Vec<Stmt>) -> ExprKind) -> Result<Expr, ParseError> {
        let start = self.next().span.start;
        let stmts = self.statement_list(true)?;
        let end = self
            .expect(&TokenKind::RBrace, "expected `}` to close block")?
            .span
            .end;
        Ok(Expr {
            kind: kind(stmts),
            span: start..end,
        })
    }
    fn ident(&mut self) -> Result<(String, Span), ParseError> {
        let t = self.next();
        match t.kind {
            TokenKind::Ident(n) => Ok((n, t.span)),
            _ => Err(self.at_span(t.span, "expected identifier")),
        }
    }
    fn peek(&self) -> &TokenKind {
        &self.tokens[self.pos.min(self.tokens.len() - 1)].kind
    }
    fn next(&mut self) -> Token {
        let t = self.tokens[self.pos.min(self.tokens.len() - 1)].clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        t
    }
    fn at(&self, k: &TokenKind) -> bool {
        std::mem::discriminant(self.peek()) == std::mem::discriminant(k)
    }
    fn consume(&mut self, k: &TokenKind) -> bool {
        if self.at(k) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, k: &TokenKind, msg: &str) -> Result<Token, ParseError> {
        if self.at(k) {
            Ok(self.next())
        } else {
            Err(self.err(msg))
        }
    }
    fn is_separator(&self) -> bool {
        self.at(&TokenKind::Newline) || self.at(&TokenKind::Semi)
    }
    fn skip_separators(&mut self) {
        while self.is_separator() {
            self.pos += 1
        }
    }
    fn err(&self, msg: &str) -> ParseError {
        self.at_span(
            self.tokens[self.pos.min(self.tokens.len() - 1)]
                .span
                .clone(),
            msg,
        )
    }
    fn at_span(&self, span: Span, msg: &str) -> ParseError {
        let message = if self.recover
            && let Ok(pos) = self
                .tokens
                .binary_search_by_key(&span.start, |token| token.span.start)
            && let TokenKind::Invalid(message) = &self.tokens[pos].kind
        {
            message.clone()
        } else {
            msg.into()
        };
        ParseError {
            message,
            src: self.source.clone(),
            span: (span.start, span.len()).into(),
        }
    }
}
