use super::*;

const POWER_PRECEDENCE: u8 = 12;

impl Parser {
    pub(super) fn expr(&mut self, min: u8) -> Result<Expr, ParseError> {
        self.nested(|parser| parser.expr_inner(min, false))
    }

    pub(super) fn statement_expr(&mut self) -> Result<Expr, ParseError> {
        self.nested(|parser| parser.expr_inner(0, true))
    }

    fn expr_inner(&mut self, min: u8, statement: bool) -> Result<Expr, ParseError> {
        let mut left = self.prefix()?;
        loop {
            self.deeper()?;
            if matches!(self.peek(), TokenKind::PlusPlus | TokenKind::MinusMinus) {
                let tok = self.next();
                if matches!(
                    &left.kind,
                    ExprKind::Name(_)
                        | ExprKind::Index { .. }
                        | ExprKind::Member {
                            qualified: false,
                            ..
                        }
                        | ExprKind::Unary {
                            op: UnaryOp::Deref,
                            ..
                        }
                ) {
                    left = Expr {
                        span: left.span.start..tok.span.end,
                        kind: ExprKind::Update {
                            target: Box::new(left),
                            increment: matches!(tok.kind, TokenKind::PlusPlus),
                        },
                    };
                    continue;
                } else {
                    return Err(self.err("`++` and `--` require a variable"));
                }
            }
            if self.consume(&TokenKind::LBracket) {
                self.lines();
                let index = self.subscript()?;
                self.lines();
                let end = self
                    .expect(&TokenKind::RBracket, "expected `]` after index")?
                    .span
                    .end;
                let start = left.span.start;
                left = Expr {
                    kind: ExprKind::Index {
                        target: Box::new(left),
                        index: Box::new(index),
                    },
                    span: start..end,
                };
                continue;
            }
            let qualified = self.at_qualifier() && !self.is_slice_separator();
            if qualified || self.consume_member_dot() {
                if qualified {
                    self.pos += 2;
                }
                let (name, name_span) = self.label()?;
                let start = left.span.start;
                left = Expr {
                    kind: ExprKind::Member {
                        target: Box::new(left),
                        name,
                        qualified,
                    },
                    span: start..name_span.end,
                };
                continue;
            }
            if self.consume(&TokenKind::LParen) {
                let mut args = Vec::new();
                self.lines();
                if !self.at(&TokenKind::RParen) {
                    loop {
                        let mut arg = self.call_argument()?;
                        self.lines();
                        if self.at(&TokenKind::For) {
                            // A sole positional argument can borrow the call's
                            // parentheses for a generator expression.
                            if !args.is_empty() || arg.name.is_some() || arg.spread.is_some() {
                                return Err(
                                    self.err("parenthesize a generator alongside other arguments")
                                );
                            }
                            let kind =
                                self.comprehension(ComprehensionKind::Generator, arg.value)?;
                            if !self.at(&TokenKind::RParen) {
                                return Err(
                                    self.err("parenthesize a generator alongside other arguments")
                                );
                            }
                            arg.span.end = self.previous_end();
                            arg.value = Expr {
                                kind,
                                span: arg.span.clone(),
                            };
                            args.push(arg);
                            break;
                        }
                        args.push(arg);
                        if !self.comma_more(&TokenKind::RParen) {
                            break;
                        }
                    }
                }
                let end = self
                    .expect(&TokenKind::RParen, "expected `)` after arguments")?
                    .span
                    .end;
                let start = left.span.start;
                left = Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(left),
                        args,
                    },
                    span: start..end,
                };
                continue;
            }
            if let Some(compound) = self.assignment_operator() {
                if min > 0 {
                    break;
                }
                self.pos += if matches!(compound, Some(BinaryOp::Shl | BinaryOp::Shr)) {
                    2
                } else {
                    1
                };
                if !matches!(
                    &left.kind,
                    ExprKind::Name(_)
                        | ExprKind::Index { .. }
                        | ExprKind::Member {
                            qualified: false,
                            ..
                        }
                        | ExprKind::Unary {
                            op: UnaryOp::Deref,
                            ..
                        }
                ) {
                    return Err(self.err("assignment requires a writable place"));
                }
                // Only the outermost plain assignment of a statement can
                // pack its RHS. An expression like f(a = x, y) has two args.
                let value = Box::new(if statement && compound.is_none() {
                    self.statement_value()?
                } else {
                    self.lines();
                    self.expr(0)?
                });
                let span = left.span.start..value.span.end;
                let target = Box::new(left);
                let kind = match compound {
                    Some(op) => ExprKind::CompoundAssign { target, op, value },
                    None => ExprKind::Assign { target, value },
                };
                left = Expr { kind, span };
                continue;
            }
            if min <= 3
                && let Some(op) = self.comparison_op()
            {
                left = self.comparisons(left, op)?;
                continue;
            }
            let Some((op, prec)) = self.binary() else {
                break;
            };
            if prec < min {
                break;
            }
            self.pos += if matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
                2
            } else {
                1
            };
            self.lines();
            // Exponentiation associates to the right and binds more tightly
            // than a prefix minus. Other infix operators associate left.
            let right = self.expr(if op == BinaryOp::Pow { prec } else { prec + 1 })?;
            let start = left.span.start;
            let end = right.span.end;
            left = Expr {
                kind: ExprKind::Binary {
                    left: Box::new(left),
                    op,
                    right: Box::new(right),
                },
                span: start..end,
            };
        }
        Ok(left)
    }

    // A member dot can continue an expression on the next line.
    // Three dots can instead start a rest assignment.
    pub(super) fn consume_member_dot(&mut self) -> bool {
        let before_lines = self.pos;
        self.lines();
        if self.at(&TokenKind::Dot) && !self.adjacent(&TokenKind::Dot) {
            self.pos += 1;
            true
        } else {
            self.pos = before_lines;
            false
        }
    }

    fn prefix(&mut self) -> Result<Expr, ParseError> {
        let token = self.next();
        let span = token.span.clone();
        match token.kind {
            TokenKind::MinMagnitude => {
                Err(self.at_span(span, "integer literal is outside the signed 64-bit range"))
            }
            TokenKind::Int(x) => Ok(Expr {
                kind: ExprKind::Int(x),
                span,
            }),
            TokenKind::Float(x) => Ok(Expr {
                kind: ExprKind::Float(x),
                span,
            }),
            TokenKind::True => Ok(Expr {
                kind: ExprKind::Bool(true),
                span,
            }),
            TokenKind::False => Ok(Expr {
                kind: ExprKind::Bool(false),
                span,
            }),
            TokenKind::FStringStart => self.interpolated(span.start),
            TokenKind::Str(x) => Ok(Expr {
                kind: ExprKind::Str(x),
                span,
            }),
            TokenKind::Ident(x) => Ok(Expr {
                kind: ExprKind::Name(x),
                span,
            }),
            TokenKind::Pipe => self.lambda(span, false),
            TokenKind::OrOr => self.lambda(span, true),
            TokenKind::LBracket => self.array_or_comprehension(span.start),
            TokenKind::Break => Ok(Expr {
                kind: ExprKind::Break,
                span,
            }),
            TokenKind::Continue => Ok(Expr {
                kind: ExprKind::Continue,
                span,
            }),
            TokenKind::Try => self.try_expression(span),
            TokenKind::Raise => {
                let value = if matches!(
                    self.peek(),
                    TokenKind::Newline
                        | TokenKind::Semi
                        | TokenKind::Comma
                        | TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::RBracket
                        | TokenKind::FStringClose
                        | TokenKind::FStringFormat(_)
                        | TokenKind::Else
                        | TokenKind::Except
                        | TokenKind::Finally
                        | TokenKind::Eof
                ) {
                    None
                } else {
                    Some(Box::new(self.expr(0)?))
                };
                let end = value.as_ref().map_or(span.end, |e| e.span.end);
                Ok(Expr {
                    kind: ExprKind::Raise(value),
                    span: span.start..end,
                })
            }
            TokenKind::With => self.with_expression(span.start),
            TokenKind::LBrace => self.dict_or_comprehension(span.start),
            TokenKind::Minus if self.at(&TokenKind::MinMagnitude) => {
                // Only fold the sign when the entire operand of unary minus
                // is the magnitude. Power and postfix operators bind first
                // and would need the positive, unrepresentable 2^63.
                let magnitude = self.next().span;
                if matches!(
                    self.peek(),
                    TokenKind::Power
                        | TokenKind::LBracket
                        | TokenKind::LParen
                        | TokenKind::PlusPlus
                        | TokenKind::MinusMinus
                ) || self.consume_member_dot()
                {
                    return Err(self.at_span(
                        magnitude,
                        "integer literal is outside the signed 64-bit range before negation. Group the minimum as `(-9223372036854775808)`",
                    ));
                }
                Ok(Expr {
                    kind: ExprKind::Int(i64::MIN),
                    span: span.start..magnitude.end,
                })
            }
            TokenKind::Minus | TokenKind::Bang | TokenKind::Amp | TokenKind::Tilde => {
                let op = match token.kind {
                    TokenKind::Minus => UnaryOp::Neg,
                    TokenKind::Bang => UnaryOp::Not,
                    TokenKind::Amp => UnaryOp::Ref,
                    TokenKind::Tilde => UnaryOp::Invert,
                    _ => unreachable!(),
                };
                let expr = Box::new(self.expr(POWER_PRECEDENCE)?);
                let end = expr.span.end;
                Ok(Expr {
                    kind: ExprKind::Unary { op, expr },
                    span: span.start..end,
                })
            }
            TokenKind::Star | TokenKind::Power => {
                // Adjacent prefix stars retain their old double-dereference
                // meaning. Only an infix pair denotes exponentiation.
                let mut e = self.expr(POWER_PRECEDENCE + 1)?;
                if matches!(token.kind, TokenKind::Power) {
                    e = Expr {
                        span: span.start + 1..e.span.end,
                        kind: ExprKind::Unary {
                            op: UnaryOp::Deref,
                            expr: Box::new(e),
                        },
                    };
                }
                let end = e.span.end;
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Deref,
                        expr: Box::new(e),
                    },
                    span: span.start..end,
                })
            }
            TokenKind::LParen => {
                self.lines();
                if self.consume(&TokenKind::RParen) {
                    return Ok(Expr {
                        kind: ExprKind::Tuple(Vec::new()),
                        span: span.start..self.previous_end(),
                    });
                }
                let first = self.expr(0)?;
                self.lines();
                if self.at(&TokenKind::For) {
                    let kind = self.comprehension(ComprehensionKind::Generator, first)?;
                    let end = self
                        .expect(
                            &TokenKind::RParen,
                            "expected closing parenthesis after generator",
                        )?
                        .span
                        .end;
                    return Ok(Expr {
                        kind,
                        span: span.start..end,
                    });
                }
                if !self.consume(&TokenKind::Comma) {
                    self.expect(&TokenKind::RParen, "expected closing parenthesis")?;
                    return Ok(first);
                }
                self.lines();
                let mut values = vec![first];
                if !self.at(&TokenKind::RParen) {
                    loop {
                        values.push(self.expr(0)?);
                        if !self.comma_more(&TokenKind::RParen) {
                            break;
                        }
                    }
                }
                let end = self
                    .expect(&TokenKind::RParen, "expected closing parenthesis")?
                    .span
                    .end;
                Ok(Expr {
                    kind: ExprKind::Tuple(values),
                    span: span.start..end,
                })
            }
            TokenKind::If => {
                let cond = self.expr(0)?;
                let then_branch = self.body()?;
                let checkpoint = self.pos;
                self.lines();
                let else_branch = if self.consume(&TokenKind::Else) {
                    let next = if self.at(&TokenKind::If) {
                        self.expr(0)?
                    } else {
                        self.body()?
                    };
                    Some(Box::new(next))
                } else {
                    self.pos = checkpoint;
                    None
                };
                let end = else_branch
                    .as_ref()
                    .map_or(then_branch.span.end, |x| x.span.end);
                Ok(Expr {
                    kind: ExprKind::If {
                        condition: Box::new(cond),
                        then_branch: Box::new(then_branch),
                        else_branch,
                    },
                    span: span.start..end,
                })
            }
            TokenKind::While => {
                let cond = self.expr(0)?;
                let body = self.body()?;
                let end = body.span.end;
                Ok(Expr {
                    kind: ExprKind::While {
                        condition: Box::new(cond),
                        body: Box::new(body),
                    },
                    span: span.start..end,
                })
            }
            TokenKind::For => {
                let binding = self.binding_pattern()?;
                self.expect(&TokenKind::In, "expected `in` after for-loop binding")?;
                let iterable = self.expr(0)?;
                let body = self.body()?;
                let end = body.span.end;
                Ok(Expr {
                    kind: ExprKind::For {
                        binding,
                        iterable: Box::new(iterable),
                        body: Box::new(body),
                    },
                    span: span.start..end,
                })
            }
            TokenKind::Match => {
                let value = self.expr(0)?;
                self.expect(&TokenKind::LBrace, "expected match body")?;
                self.skip_separators();
                let mut arms = Vec::new();
                while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
                    let start = self.tokens[self.pos].span.clone();
                    // Keep a single lookup path for both Enum::Case and the
                    // older Enum.Case spelling, including imported enums.
                    let mut path = self.module_path()?;
                    if self.at_qualifier() {
                        self.pos += 2;
                        path.push(self.ident()?.0);
                    }
                    let tag = path.join(".");
                    let mut bindings = Vec::new();
                    if self.consume(&TokenKind::LParen) {
                        self.lines();
                        if !self.at(&TokenKind::RParen) {
                            loop {
                                bindings.push(self.ident()?.0);
                                if !self.comma_more(&TokenKind::RParen) {
                                    break;
                                }
                            }
                        }
                        self.expect(&TokenKind::RParen, "expected `)` in pattern")?;
                    }
                    let body = self.body()?;
                    let end = body.span.end;
                    arms.push(MatchArm {
                        tag,
                        bindings,
                        body,
                        span: start.start..end,
                    });
                    self.skip_separators();
                }
                let end = self
                    .expect(&TokenKind::RBrace, "expected `}` after match")?
                    .span
                    .end;
                Ok(Expr {
                    kind: ExprKind::Match {
                        value: Box::new(value),
                        arms,
                    },
                    span: span.start..end,
                })
            }
            _ => Err(self.at_span(span, "expected an expression")),
        }
    }
    fn interpolated(&mut self, start: usize) -> Result<Expr, ParseError> {
        let mut parts = Vec::new();
        while !self.at(&TokenKind::FStringEnd) {
            let token = self.next();
            match token.kind {
                TokenKind::FStringText(text) => parts.push(StringPart::Text(text)),
                TokenKind::FStringOpen => {
                    self.lines();
                    let expr = Box::new(self.expr(0)?);
                    self.lines();
                    // Debug spelling is literal text including any horizontal
                    // space around the equals sign. Evaluate the field once.
                    if self.consume(&TokenKind::FStringDebug) {
                        let end = self.tokens[self.pos].span.start;
                        parts.push(StringPart::Text(
                            self.source.inner()[token.span.end..end].to_owned(),
                        ));
                    }
                    let (format, format_span) =
                        if matches!(self.peek(), TokenKind::FStringFormat(_)) {
                            let spec = self.next();
                            let TokenKind::FStringFormat(text) = spec.kind else {
                                unreachable!()
                            };
                            (text, Some(spec.span.start + 1..spec.span.end))
                        } else {
                            (String::new(), None)
                        };
                    self.expect(
                        &TokenKind::FStringClose,
                        "expected closing brace after interpolation field",
                    )?;
                    parts.push(StringPart::Field {
                        expr,
                        format,
                        format_span,
                    });
                }
                TokenKind::Invalid(message) => return Err(self.at_span(token.span, &message)),
                _ => {
                    return Err(self.at_span(token.span, "expected formatted string text or field"));
                }
            }
        }
        let end = self.next().span.end;
        Ok(Expr {
            kind: ExprKind::Interpolated(parts),
            span: start..end,
        })
    }

    fn try_expression(&mut self, start: Span) -> Result<Expr, ParseError> {
        let body = Box::new(self.body()?);
        let mut handlers = Vec::new();
        let mut catch_all = false;
        let mut finally = None;
        loop {
            let checkpoint = self.pos;
            self.lines();
            if self.consume(&TokenKind::Finally) {
                finally = Some(Box::new(self.body()?));
                break;
            }
            if !self.at(&TokenKind::Except) {
                self.pos = checkpoint;
                break;
            }
            let keyword = self.next().span;
            if catch_all {
                return Err(self.at_span(keyword, "an unconditional handler must be last"));
            }
            let selector = if matches!(
                self.peek(),
                TokenKind::As | TokenKind::LBrace | TokenKind::Colon
            ) {
                catch_all = true;
                None
            } else {
                Some(self.expr(0)?)
            };
            let binding = if self.consume(&TokenKind::As) {
                Some(self.ident()?)
            } else {
                None
            };
            let arm = self.body()?;
            handlers.push(ExceptClause {
                span: keyword.start..arm.span.end,
                selector,
                binding,
                body: arm,
            });
        }
        if handlers.is_empty() && finally.is_none() {
            return Err(self.at_span(start, "try requires an except or finally clause"));
        }
        Ok(Expr {
            span: start.start..self.previous_end(),
            kind: ExprKind::Try {
                body,
                handlers,
                finally,
            },
        })
    }

    fn subscript(&mut self) -> Result<Expr, ParseError> {
        let first = self.subscript_component()?;
        self.lines();
        if !self.consume(&TokenKind::Comma) {
            return Ok(first);
        }
        self.lines();
        let start = first.span.start;
        let mut components = vec![first];
        while !self.at(&TokenKind::RBracket) {
            components.push(self.subscript_component()?);
            if !self.comma_more(&TokenKind::RBracket) {
                break;
            }
        }
        Ok(Expr {
            span: start..self.previous_end(),
            kind: ExprKind::Tuple(components),
        })
    }
    // At the outer level of a subscript `start::step` has always been a
    // slice. Inside calls or parentheses the qualifier is unambiguous.
    // Only inspect delimiters when we actually encounter a double colon.
    fn is_slice_separator(&self) -> bool {
        let Some(start) = self.subscript_start else {
            return false;
        };
        let mut depth = 0;
        for token in &self.tokens[start..self.pos] {
            match token.kind {
                TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::FStringOpen => depth += 1,
                TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::RBrace
                | TokenKind::FStringClose => depth -= 1,
                _ => {}
            }
        }
        depth == 0
    }

    fn subscript_component(&mut self) -> Result<Expr, ParseError> {
        let offset = self.tokens[self.pos].span.start;
        if self.at(&TokenKind::Dot) {
            self.ellipsis()?;
            return Ok(Expr {
                kind: ExprKind::Ellipsis,
                span: offset..self.previous_end(),
            });
        }
        let start = if self.at(&TokenKind::Colon) {
            None
        } else {
            let outer = self.subscript_start.replace(self.pos);
            let bound = self.expr(0);
            self.subscript_start = outer;
            Some(Box::new(bound?))
        };
        self.lines();
        if !self.consume(&TokenKind::Colon) {
            return start
                .map(|e| *e)
                .ok_or_else(|| self.err("expected subscript expression"));
        }
        let stop = self.slice_bound()?;
        let step = if self.consume(&TokenKind::Colon) {
            self.slice_bound()?
        } else {
            None
        };
        Ok(Expr {
            span: offset..self.previous_end(),
            kind: ExprKind::Slice { start, stop, step },
        })
    }
    fn slice_bound(&mut self) -> Result<Option<Box<Expr>>, ParseError> {
        self.lines();
        if matches!(
            self.peek(),
            TokenKind::Colon | TokenKind::Comma | TokenKind::RBracket
        ) {
            return Ok(None);
        }
        let bound = self.expr(0)?;
        self.lines();
        Ok(Some(Box::new(bound)))
    }
    fn lambda(&mut self, start: Span, empty: bool) -> Result<Expr, ParseError> {
        let params = if empty {
            Vec::new()
        } else {
            self.formals(TokenKind::Pipe)?
        };
        let body = self.generator_scope(false, |p| {
            if p.at(&TokenKind::LBrace) {
                p.body()
            } else {
                p.expr(0)
            }
        })?;
        let end = body.span.end;
        Ok(Expr {
            kind: ExprKind::Lambda {
                params,
                body: Box::new(body),
            },
            span: start.start..end,
        })
    }
    fn label(&mut self) -> Result<(String, Span), ParseError> {
        if !self.peek().is_word() {
            return Err(self.err("expected identifier"));
        }
        let span = self.next().span;
        Ok((self.source.inner()[span.clone()].to_owned(), span))
    }

    fn call_argument(&mut self) -> Result<CallArg, ParseError> {
        let start = self.tokens[self.pos].span.start;
        let mut name = None;
        let mut spread = None;
        if self.at(&TokenKind::Dot) {
            self.ellipsis()?;
            spread = Some(if self.consume(&TokenKind::Colon) {
                Spread::Keyword
            } else {
                Spread::Positional
            });
        } else if self.peek().is_word()
            && matches!(
                self.tokens.get(self.pos + 1).map(|t| &t.kind),
                Some(TokenKind::Colon)
            )
            && !self.tokens.get(self.pos + 2).is_some_and(|second| {
                second.kind == TokenKind::Colon
                    && second.span.start == self.tokens[self.pos + 1].span.end
            })
        {
            name = Some(self.label()?.0);
            self.next();
        }
        if name.is_some() || spread.is_some() {
            self.lines();
        }
        let value = self.expr(0)?;
        Ok(CallArg {
            span: start..value.span.end,
            name,
            spread,
            value,
        })
    }

    // Keep angles separate in the lexer. Nested type annotations such as
    // Option<Option<int>>=... use exactly the same punctuation as shifts.
    fn at_qualifier(&self) -> bool {
        self.at(&TokenKind::Colon) && self.adjacent(&TokenKind::Colon)
    }

    fn adjacent(&self, kind: &TokenKind) -> bool {
        self.tokens.get(self.pos + 1).is_some_and(|next| {
            next.span.start == self.tokens[self.pos].span.end && &next.kind == kind
        })
    }

    fn assignment_operator(&self) -> Option<Option<BinaryOp>> {
        use TokenKind::*;
        Some(match self.peek() {
            Eq => None,
            PlusEq => Some(BinaryOp::Add),
            MinusEq => Some(BinaryOp::Sub),
            StarEq => Some(BinaryOp::Mul),
            SlashEq => Some(BinaryOp::Div),
            FloorDivEq => Some(BinaryOp::FloorDiv),
            AmpEq => Some(BinaryOp::BitAnd),
            PipeEq => Some(BinaryOp::BitOr),
            CaretEq => Some(BinaryOp::BitXor),
            Less if self.adjacent(&LessEq) => Some(BinaryOp::Shl),
            Greater if self.adjacent(&GreaterEq) => Some(BinaryOp::Shr),
            PercentEq => Some(BinaryOp::Rem),
            PowerEq => Some(BinaryOp::Pow),
            AtEq => Some(BinaryOp::MatMul),
            _ => return None,
        })
    }

    /// Only collect consecutive comparisons in this invocation of the Pratt
    /// loop. A parenthesized expression has already completed its own loop.
    fn comparisons(&mut self, first: Expr, op: ComparisonOp) -> Result<Expr, ParseError> {
        let start = first.span.start;
        let right = self.comparison_operand(op)?;
        let mut end = right.span.end;
        let first = Box::new(first);
        let kind = if self.comparison_op().is_some() {
            let mut rest = vec![(op, right)];
            while let Some(next) = self.comparison_op() {
                self.deeper()?;
                let right = self.comparison_operand(next)?;
                end = right.span.end;
                rest.push((next, right));
            }
            ExprKind::ComparisonChain { first, rest }
        } else {
            match op {
                ComparisonOp::Binary(op) => ExprKind::Binary {
                    left: first,
                    op,
                    right: Box::new(right),
                },
                ComparisonOp::In | ComparisonOp::NotIn => ExprKind::Membership {
                    needle: first,
                    container: Box::new(right),
                    negated: op == ComparisonOp::NotIn,
                },
            }
        };
        Ok(Expr {
            kind,
            span: start..end,
        })
    }

    fn comparison_operand(&mut self, op: ComparisonOp) -> Result<Expr, ParseError> {
        self.pos += if op == ComparisonOp::NotIn { 2 } else { 1 };
        self.lines();
        self.expr(4)
    }

    fn comparison_op(&self) -> Option<ComparisonOp> {
        use TokenKind::*;
        Some(match self.peek() {
            EqEq => ComparisonOp::Binary(BinaryOp::Eq),
            NotEq => ComparisonOp::Binary(BinaryOp::Ne),
            Less if !self.adjacent(&Less) && !self.adjacent(&LessEq) => {
                ComparisonOp::Binary(BinaryOp::Lt)
            }
            LessEq => ComparisonOp::Binary(BinaryOp::Le),
            Greater if !self.adjacent(&Greater) && !self.adjacent(&GreaterEq) => {
                ComparisonOp::Binary(BinaryOp::Gt)
            }
            GreaterEq => ComparisonOp::Binary(BinaryOp::Ge),
            In => ComparisonOp::In,
            // Keep 'not' contextual, including in 'for not in xs'.
            Ident(name)
                if name == "not"
                    && self
                        .tokens
                        .get(self.pos + 1)
                        .is_some_and(|t| matches!(t.kind, In)) =>
            {
                ComparisonOp::NotIn
            }
            _ => return None,
        })
    }

    fn binary(&self) -> Option<(BinaryOp, u8)> {
        Some(match self.peek() {
            TokenKind::OrOr => (BinaryOp::Or, 1),
            TokenKind::AndAnd => (BinaryOp::And, 2),
            TokenKind::Less if self.adjacent(&TokenKind::Less) => (BinaryOp::Shl, 8),
            TokenKind::Greater if self.adjacent(&TokenKind::Greater) => (BinaryOp::Shr, 8),
            TokenKind::Pipe => (BinaryOp::BitOr, 5),
            TokenKind::Caret => (BinaryOp::BitXor, 6),
            TokenKind::Amp => (BinaryOp::BitAnd, 7),
            TokenKind::Plus => (BinaryOp::Add, 9),
            TokenKind::Minus => (BinaryOp::Sub, 9),
            TokenKind::Star => (BinaryOp::Mul, 10),
            TokenKind::At => (BinaryOp::MatMul, 10),
            TokenKind::Power => (BinaryOp::Pow, POWER_PRECEDENCE),
            TokenKind::Slash => (BinaryOp::Div, 10),
            TokenKind::FloorDiv => (BinaryOp::FloorDiv, 10),
            TokenKind::Percent => (BinaryOp::Rem, 10),
            _ => return None,
        })
    }
}
