//! The parser identifies contextual keywords at each suspension point.
//! An identifier such as `row.yield` stays an identifier in a generator.
use super::{Expected, Expr, ExprKind, Index, Scope, Span, Stmt, TokenKind};

impl Index {
    pub(super) fn yield_statement(
        &mut self,
        text: &str,
        scope: &Scope,
        span: &Span,
        value: Option<&Expr>,
        delegated: bool,
    ) {
        let i = self.first(span.start);
        if self.token(i) == "yield" {
            self.tokens[i].kind = TokenKind::Keyword;
            // During recovery a dangling `yield from` was parsed as a bare
            // yield. A newline ends it, so the next statement may use `from`.
            if self.token(i + 1) == "from"
                && (delegated
                    || value.is_none()
                        && !text[self.tokens[i].span.end..self.tokens[i + 1].span.start]
                            .contains(['\n', '\r']))
            {
                self.tokens[i + 1].kind = TokenKind::Keyword;
            }
        }
        if let Some(value) = value {
            self.expression(text, scope, value);
            if let Some(owner) = scope.parent {
                let expected = if delegated {
                    Expected::Delegate
                } else {
                    Expected::Yield
                };
                self.expected_lambdas(owner, value, expected, &[]);
            }
        }
    }

    /// Only a discarded control-flow statement can suspend. Skip expression
    /// operands, protected blocks and nested functions entirely. A nested
    /// generator registers its own sites as a separate compilation unit.
    pub(super) fn generator_sites(&mut self, body: &Expr) {
        let mut pending = vec![body];
        while let Some(expr) = pending.pop() {
            match &expr.kind {
                ExprKind::GeneratorBody(items) | ExprKind::Block(items) => {
                    let mut start = expr.span.start + 1;
                    for stmt in items {
                        let span = match stmt {
                            Stmt::Expr(expr) => {
                                pending.push(expr);
                                &expr.span
                            }
                            Stmt::Let { span, .. }
                            | Stmt::Unpack { span, .. }
                            | Stmt::UnpackAssign { span, .. }
                            | Stmt::Def { span, .. }
                            | Stmt::Class { span, .. }
                            | Stmt::Mod { span, .. }
                            | Stmt::ExternC { span, .. }
                            | Stmt::Enum { span, .. }
                            | Stmt::Interface { span, .. }
                            | Stmt::Impl { span, .. }
                            | Stmt::Use { span, .. }
                            | Stmt::Return { span, .. }
                            | Stmt::Yield { span, .. } => span,
                        };
                        // Include the start of a partially typed identifier.
                        self.flow.yield_sites.push(start..span.start + 1);
                        start = span.end;
                    }
                    self.flow.yield_sites.push(start..expr.span.end);
                }
                ExprKind::If {
                    then_branch,
                    else_branch,
                    ..
                } => {
                    pending.push(then_branch);
                    if let Some(other) = else_branch {
                        pending.push(other);
                    }
                }
                ExprKind::While { body, .. } | ExprKind::For { body, .. } => pending.push(body),
                ExprKind::Match { arms, .. } => pending.extend(arms.iter().map(|arm| &arm.body)),
                _ => {}
            }
        }
    }

    pub fn generator_keyword(&self, text: &str, start: usize) -> Option<&'static str> {
        if self.flow.yield_sites.is_empty() {
            return None;
        }
        let previous = &self.tokens[self.before(start)?];
        let gap = text.get(previous.span.end..start)?;
        let (position, word) = if previous.kind == TokenKind::Keyword
            && previous.text == "yield"
            && !gap.contains(['\n', '\r'])
        {
            (previous.span.start, "from")
        } else if matches!(previous.text.as_str(), "{" | ";") || gap.contains(['\n', '\r']) {
            (start, "yield")
        } else {
            return None;
        };
        self.flow
            .yield_sites
            .iter()
            .any(|site| site.contains(&position) && self.same_level(site.start, position))
            .then_some(word)
    }

    // Parse recovery may skip an entire malformed statement. Its unfinished
    // nested function, protected block or dictionary then occupies what
    // looks like a gap in the surrounding generator. Never offer a suspension
    // across an opening delimiter, but resume after the dropped statement.
    fn same_level(&self, start: usize, position: usize) -> bool {
        if self.complete {
            return true;
        }
        let mut i = self.first(position);
        while i > 0 && self.tokens[i - 1].span.start >= start {
            i -= 1;
            match self.tokens[i].kind {
                TokenKind::Punct('(' | '{' | '[') | TokenKind::Field('{') => return false,
                TokenKind::Punct(')' | '}' | ']') | TokenKind::Field('}') => {
                    let Some(&open) = self.pairs.get(&i) else {
                        return false;
                    };
                    i = open;
                }
                _ => (),
            }
        }
        true
    }
}
