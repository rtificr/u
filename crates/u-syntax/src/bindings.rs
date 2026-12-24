//! Tuple packing and shared patterns for bindings, assignments and iteration.
use super::*;
use std::collections::HashSet;

impl Parser {
    /// Parenthesized expressions, calls and patterns share an opener. Only
    /// inspect the possible pattern prefix; don't speculatively parse (and
    /// then roll back annotations or recovered errors from) an expression.
    fn starts_unpack_assignment(&self) -> bool {
        use TokenKind as K;
        match self.peek() {
            K::Ident(_) => return self.tokens[self.pos + 1].kind == K::Comma,
            K::Dot => return self.tokens[self.pos + 1].kind == K::Dot,
            K::LParen => {}
            _ => return false,
        }
        let mut depth = 0;
        let mut comma = false;
        for (index, token) in self.tokens.iter().enumerate().skip(self.pos) {
            match token.kind {
                K::LParen if depth < MAX_NESTING => depth += 1,
                K::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        let next = &self.tokens[index + 1].kind;
                        return *next == K::Comma || (comma && *next == K::Eq);
                    }
                }
                K::Comma if depth == 1 => comma = true,
                K::Ident(_) | K::Comma | K::Dot | K::Newline => {}
                _ => break,
            }
        }
        false
    }

    pub(super) fn expression_statement(&mut self) -> Result<Stmt, ParseError> {
        if !self.starts_unpack_assignment() {
            return self.statement_expr().map(Stmt::Expr);
        }
        let pattern = self.binding_pattern()?;
        self.expect(&TokenKind::Eq, "expected `=` after assignment pattern")?;
        let value = self.statement_value()?;
        Ok(Stmt::UnpackAssign {
            span: pattern.span().start..value.span.end,
            pattern,
            value,
        })
    }

    /// A bare tuple is only a statement value. Commas in parentheses, calls,
    /// subscripts and collection literals are owned by their own parsers.
    pub(super) fn statement_value(&mut self) -> Result<Expr, ParseError> {
        self.lines();
        let start = self.tokens[self.pos].span.start;
        let first = self.expr(0)?;
        if !self.at(&TokenKind::Comma) {
            return Ok(first);
        }
        self.nested(|parser| {
            let mut items = Vec::new();
            let mut item = first;
            loop {
                if matches!(
                    item.kind,
                    ExprKind::Assign { .. } | ExprKind::CompoundAssign { .. }
                ) {
                    return Err(parser.at_span(
                        item.span,
                        "parenthesize the tuple to include an assignment expression",
                    ));
                }
                items.push(item);
                if !parser.consume(&TokenKind::Comma) {
                    break;
                }
                parser.lines();
                if matches!(
                    parser.peek(),
                    TokenKind::Eof | TokenKind::Semi | TokenKind::RBrace
                ) {
                    return Err(parser.err(
                        "expected another tuple element after `,` (write `(value,)` for a singleton)",
                    ));
                }
                item = parser.expr(0)?;
            }
            Ok(Expr {
                span: start..parser.previous_end(),
                kind: ExprKind::Tuple(items),
            })
        })
    }

    pub(super) fn binding_pattern(&mut self) -> Result<BindingPattern, ParseError> {
        self.pattern(true)
    }

    fn pattern(&mut self, allow_bare_tuple: bool) -> Result<BindingPattern, ParseError> {
        let mut names = HashSet::new();
        let mut has_rest = false;
        let first = self.pattern_item(&mut names, &mut has_rest)?;
        if !allow_bare_tuple || !self.at(&TokenKind::Comma) {
            if has_rest {
                return Err(self.at_span(
                    first.span().clone(),
                    "a rest binding requires a tuple pattern, e.g. `(...items,)`",
                ));
            }
            return Ok(first);
        }
        let start = first.span().start;
        let mut items = vec![first];
        while self.consume(&TokenKind::Comma) {
            self.lines();
            items.push(self.pattern_item(&mut names, &mut has_rest)?);
        }
        Ok(BindingPattern::Tuple(items, start..self.previous_end()))
    }

    fn pattern_item(
        &mut self,
        names: &mut HashSet<String>,
        has_rest: &mut bool,
    ) -> Result<BindingPattern, ParseError> {
        if !self.consume(&TokenKind::LParen) {
            let start = self.tokens[self.pos].span.start;
            let rest = self.at(&TokenKind::Dot);
            if rest {
                self.ellipsis()?;
                if *has_rest {
                    return Err(self.at_span(
                        start..self.previous_end(),
                        "only one rest binding is allowed per tuple pattern",
                    ));
                }
                *has_rest = true;
            }
            let (name, span) = self.ident()?;
            if name != "_" && !names.insert(name.clone()) {
                return Err(self.at_span(span, &format!("duplicate binding `{name}` in pattern")));
            }
            if rest {
                return Ok(BindingPattern::Rest {
                    name,
                    span: start..span.end,
                    name_span: span,
                });
            }
            return Ok(BindingPattern::Name(name, span));
        }
        let start = self.tokens[self.pos - 1].span.start;
        self.nested(|parser| {
            parser.lines();
            let mut has_rest = false;
            let mut items = vec![parser.pattern_item(names, &mut has_rest)?];
            parser.lines();
            if !parser.at(&TokenKind::Comma) {
                return Err(parser.err("tuple binding requires a comma, e.g. `(value,)`"));
            }
            while parser.comma_more(&TokenKind::RParen) {
                items.push(parser.pattern_item(names, &mut has_rest)?);
            }
            let end = parser
                .expect(&TokenKind::RParen, "expected `)` after binding pattern")?
                .span
                .end;
            Ok(BindingPattern::Tuple(items, start..end))
        })
    }

    /// Only claim parentheses that enclose the entire header. In particular,
    /// `with (maker)(x)`, `with (a, b)[i]` and `with (m) as x, y` use the
    /// ordinary expression and binding parsers. Look ahead at tokens only,
    /// without parsing annotations or recovering a nested statement twice.
    fn manager_group(&self) -> bool {
        use TokenKind as K;
        if !self.at(&K::LParen) {
            return false;
        }
        let mut depth = 0;
        let mut grouped = false;
        for (index, token) in self.tokens.iter().enumerate().skip(self.pos + 1) {
            match token.kind {
                // An unfinished editor buffer can have many unmatched opens.
                // Hand excessive nesting to the ordinary parser to diagnose.
                K::LParen if depth >= MAX_NESTING => return false,
                K::LParen => depth += 1,
                K::RParen if depth == 0 => {
                    return grouped && matches!(self.tokens[index + 1].kind, K::LBrace | K::Colon);
                }
                K::RParen => depth -= 1,
                K::Comma | K::As if depth == 0 => grouped = true,
                _ => {}
            }
        }
        false
    }

    pub(super) fn with_expression(&mut self, mut start: usize) -> Result<Expr, ParseError> {
        let grouped = self.manager_group();
        if grouped {
            self.next();
            self.lines();
        }
        let mut managers = Vec::new();
        loop {
            let manager = self.expr(0)?;
            if grouped {
                self.lines();
            }
            let binding = if self.consume(&TokenKind::As) {
                // Inside a group the comma starts a new manager. A tuple
                // binding needs its own parentheses, just as a nested one does.
                if grouped {
                    self.lines();
                }
                Some(self.pattern(!grouped)?)
            } else {
                None
            };
            managers.push((start, manager, binding));
            if !grouped || !self.comma_more(&TokenKind::RParen) {
                break;
            }
            // Charge every additional With node to the syntax depth budget.
            self.deeper()?;
            start = self.tokens[self.pos].span.start;
        }
        if grouped {
            self.expect(&TokenKind::RParen, "expected `)` after context managers")?;
        }
        // A later manager is evaluated in the scope of the preceding one.
        // Reuse normal With handling for exits, errors and control transfer.
        let mut body = self.body()?;
        for (start, manager, binding) in managers.into_iter().rev() {
            body = Expr {
                span: start..body.span.end,
                kind: ExprKind::With {
                    manager: Box::new(manager),
                    binding,
                    body: Box::new(body),
                },
            };
        }
        Ok(body)
    }

    pub(super) fn comprehension(
        &mut self,
        kind: ComprehensionKind,
        element: Expr,
    ) -> Result<ExprKind, ParseError> {
        debug_assert!(self.at(&TokenKind::For));
        let mut clauses = Vec::new();
        while self.consume(&TokenKind::For) {
            // The evaluator nests one lexical frame per generator.
            self.deeper()?;
            self.lines();
            let binding = self.binding_pattern()?;
            self.expect(&TokenKind::In, "expected `in` in comprehension")?;
            self.lines();
            let iterable = self.expr(0)?;
            self.lines();
            let mut filters = Vec::new();
            while self.consume(&TokenKind::If) {
                self.lines();
                filters.push(self.expr(0)?);
                self.lines();
            }
            clauses.push(ComprehensionClause {
                binding,
                iterable,
                filters,
            });
        }
        Ok(ExprKind::Comprehension {
            kind,
            element: Box::new(element),
            clauses,
        })
    }

    pub(super) fn dict_or_comprehension(&mut self, start: usize) -> Result<Expr, ParseError> {
        self.lines();
        let mut entries = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            let key = self.expr(0)?;
            self.expect(
                &TokenKind::Colon,
                "expected colon between dictionary key and value",
            )?;
            self.lines();
            let value = self.expr(0)?;
            self.lines();
            if entries.is_empty() && self.at(&TokenKind::For) {
                let kind = self.comprehension(ComprehensionKind::Dict(Box::new(key)), value)?;
                let end = self
                    .expect(
                        &TokenKind::RBrace,
                        "expected closing brace after dictionary",
                    )?
                    .span
                    .end;
                return Ok(Expr {
                    kind,
                    span: start..end,
                });
            }
            entries.push((key, value));
            if !self.comma_more(&TokenKind::RBrace) {
                break;
            }
        }
        let end = self
            .expect(
                &TokenKind::RBrace,
                "expected closing brace after dictionary",
            )?
            .span
            .end;
        Ok(Expr {
            kind: ExprKind::Dict(entries),
            span: start..end,
        })
    }

    pub(super) fn array_or_comprehension(&mut self, start: usize) -> Result<Expr, ParseError> {
        self.lines();
        if self.consume(&TokenKind::RBracket) {
            return Ok(Expr {
                kind: ExprKind::Array(vec![]),
                span: start..self.previous_end(),
            });
        }
        let first = self.expr(0)?;
        self.lines();
        let kind = if self.at(&TokenKind::For) {
            self.comprehension(ComprehensionKind::Array, first)?
        } else {
            let mut values = vec![first];
            while self.comma_more(&TokenKind::RBracket) {
                values.push(self.expr(0)?);
            }
            ExprKind::Array(values)
        };
        let end = self
            .expect(&TokenKind::RBracket, "expected `]` after array")?
            .span
            .end;
        Ok(Expr {
            kind,
            span: start..end,
        })
    }
}
