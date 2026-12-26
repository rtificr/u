//! A single type grammar for U source, interface files and host annotations.
//! String fields in the older AST remain canonical spellings for embedders.
//! The checker uses the structured tree, preserving nested delimiters.
use super::{ParseError, Parser, Span, TokenKind};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeExpr {
    pub span: Span,
    pub kind: TypeExprKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeExprKind {
    Named(String, Vec<TypeExpr>),
    Ref(Box<TypeExpr>),
    Array(Box<TypeExpr>),
    Tuple(Vec<TypeExpr>),
    Function(Vec<TypeExpr>, Box<TypeExpr>),
}

impl fmt::Display for TypeExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn list(f: &mut fmt::Formatter<'_>, items: &[TypeExpr]) -> fmt::Result {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    f.write_str(",")?;
                }
                write!(f, "{item}")?;
            }
            Ok(())
        }
        match &self.kind {
            TypeExprKind::Named(name, arguments) => {
                f.write_str(name)?;
                if !arguments.is_empty() {
                    f.write_str("<")?;
                    list(f, arguments)?;
                    f.write_str(">")?;
                }
                Ok(())
            }
            // Adjacent ampersands would be lexed as logical AND when
            // the runtime parses a declaration's canonical annotation.
            TypeExprKind::Ref(element) if matches!(element.kind, TypeExprKind::Ref(_)) => {
                write!(f, "& {element}")
            }
            TypeExprKind::Ref(element) => write!(f, "&{element}"),
            TypeExprKind::Array(element) => write!(f, "[{element}]"),
            TypeExprKind::Tuple(items) => {
                f.write_str("(")?;
                list(f, items)?;
                if items.len() == 1 {
                    f.write_str(",")?;
                }
                f.write_str(")")
            }
            TypeExprKind::Function(params, result) => {
                f.write_str("fn(")?;
                list(f, params)?;
                write!(f, ") -> {result}")
            }
        }
    }
}

pub fn parse_type_expr(text: &str) -> Result<TypeExpr, ParseError> {
    let mut parser = Parser::new("<type>".into(), text)?;
    parser.lines();
    let ty = parser.type_expr()?;
    parser.lines();
    parser.expect(&TokenKind::Eof, "unexpected token after type")?;
    Ok(ty)
}

impl Parser {
    pub(super) fn type_name(&mut self) -> Result<String, ParseError> {
        let ty = self.type_expr()?;
        let name = ty.to_string();
        self.annotations.push(ty);
        Ok(name)
    }
    pub(super) fn type_parameters(&mut self) -> Result<Vec<String>, ParseError> {
        if !self.consume(&TokenKind::Less) {
            return Ok(Vec::new());
        }
        self.lines();
        let mut parameters = Vec::new();
        loop {
            let (name, span) = self.ident()?;
            if parameters.contains(&name) {
                return Err(self.at_span(span, "duplicate type parameter"));
            }
            parameters.push(name);
            if !self.comma_more(&TokenKind::Greater) {
                break;
            }
        }
        self.close_angle()?;
        Ok(parameters)
    }
    pub(super) fn type_arguments(&mut self) -> Result<Vec<String>, ParseError> {
        let mut args = Vec::new();
        if self.consume(&TokenKind::Less) {
            self.lines();
            loop {
                args.push(self.type_name()?);
                if !self.comma_more(&TokenKind::Greater) {
                    break;
                }
            }
            self.close_angle()?;
        }
        Ok(args)
    }
    fn close_angle(&mut self) -> Result<(), ParseError> {
        // A binding can have no space between the annotation and the '='.
        // Split only in type context, leaving arithmetic '>=' untouched.
        if self.at(&TokenKind::GreaterEq) {
            let t = &mut self.tokens[self.pos];
            t.span.start += 1;
            t.kind = TokenKind::Eq;
            self.split_angle = Some(self.pos);
            return Ok(());
        }
        self.expect(&TokenKind::Greater, "expected `>` after type arguments")?;
        Ok(())
    }
    fn type_expr(&mut self) -> Result<TypeExpr, ParseError> {
        self.nested(Self::type_inner)
    }
    fn type_inner(&mut self) -> Result<TypeExpr, ParseError> {
        let start = self.tokens[self.pos].span.start;
        let kind = if self.consume(&TokenKind::LParen) {
            self.lines();
            let mut items = Vec::new();
            if !self.at(&TokenKind::RParen) {
                items.push(self.type_expr()?);
                self.lines();
                self.expect(&TokenKind::Comma, "tuple types require a comma")?;
                self.lines();
                while !self.at(&TokenKind::RParen) {
                    items.push(self.type_expr()?);
                    if !self.comma_more(&TokenKind::RParen) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RParen, "expected `)` after tuple type")?;
            TypeExprKind::Tuple(items)
        } else if self.consume(&TokenKind::Amp) {
            TypeExprKind::Ref(Box::new(self.type_expr()?))
        } else if self.consume(&TokenKind::LBracket) {
            self.lines();
            let element = self.type_expr()?;
            self.lines();
            self.expect(
                &TokenKind::RBracket,
                "expected `]` after array element type",
            )?;
            TypeExprKind::Array(Box::new(element))
        } else if self.consume(&TokenKind::Fn) {
            self.expect(
                &TokenKind::LParen,
                "expected `(` after `fn` in a function type",
            )?;
            self.lines();
            let mut params = Vec::new();
            while !self.at(&TokenKind::RParen) {
                params.push(self.type_expr()?);
                if !self.comma_more(&TokenKind::RParen) {
                    break;
                }
            }
            let end = self
                .expect(&TokenKind::RParen, "expected `)` after function parameters")?
                .span
                .end;
            let result = if self.consume(&TokenKind::Arrow) {
                self.type_expr()?
            } else {
                TypeExpr {
                    kind: TypeExprKind::Tuple(Vec::new()),
                    span: end..end,
                }
            };
            TypeExprKind::Function(params, Box::new(result))
        } else {
            let name = self.module_path()?.join(".");
            let mut args = Vec::new();
            if self.consume(&TokenKind::Less) {
                self.lines();
                loop {
                    args.push(self.type_expr()?);
                    if !self.comma_more(&TokenKind::Greater) {
                        break;
                    }
                }
                self.close_angle()?;
            }
            TypeExprKind::Named(name, args)
        };
        let end = self.previous_end();
        Ok(TypeExpr {
            kind,
            span: start..end,
        })
    }
}
