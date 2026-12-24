//! Lower control flow that can span a yield. Keep the ordinary steps even
//! for a loop with a guarded native prefix. Its first ineligible row must
//! still support arbitrary control transfers and suspend at the exact site.
use super::*;
use u_syntax::BindingPattern;

pub(super) struct Arm {
    pub(super) label: String,
    pub(super) bindings: Vec<String>,
    pub(super) site: Span,
    pub(super) target: usize,
}

pub(super) enum Op {
    Statement(Box<Stmt>),
    Yield(Option<Box<Expr>>),
    Delegate(Box<Expr>),
    Enter,
    Leave,
    Jump(usize),
    Test(Box<Expr>, usize),
    Match(Box<Expr>, Vec<Arm>),
    While(Box<Expr>, usize),
    Open(Box<Expr>, usize),
    Next(BindingPattern, Option<Box<append::Plan>>),
    Repeat,
}

pub(super) struct Step {
    pub(super) depth: usize,
    pub(super) site: Span,
    pub(super) op: Op,
}

pub(crate) struct Program {
    pub(super) span: Span,
    pub(super) steps: Vec<Step>,
}

impl Program {
    pub(super) fn compile(items: &[Stmt], span: &Span) -> Result<Self, Span> {
        let mut code = Self {
            span: span.clone(),
            steps: Vec::new(),
        };
        code.block(items, 1, span)?;
        Ok(code)
    }

    fn emit(&mut self, depth: usize, site: &Span, op: Op) -> usize {
        let offset = self.steps.len();
        self.steps.push(Step {
            depth,
            site: site.clone(),
            op,
        });
        offset
    }

    fn patch(&mut self, at: usize) {
        let next = self.steps.len();
        match &mut self.steps[at].op {
            Op::Jump(pc) | Op::Test(_, pc) | Op::While(_, pc) | Op::Open(_, pc) => *pc = next,
            _ => unreachable!("patch requires a branch"),
        }
    }

    fn block(&mut self, items: &[Stmt], depth: usize, span: &Span) -> Result<(), Span> {
        let scoped = items.iter().any(|stmt| {
            !matches!(
                stmt,
                Stmt::Expr(_) | Stmt::Return { .. } | Stmt::Yield { .. }
            )
        });
        if scoped {
            self.emit(depth, span, Op::Enter);
        }
        for item in items {
            match item {
                Stmt::Yield {
                    value,
                    delegated,
                    span,
                } => {
                    let op = match (delegated, value) {
                        (true, Some(source)) => Op::Delegate(Box::new(source.clone())),
                        _ => Op::Yield(value.clone().map(Box::new)),
                    };
                    self.emit(depth, span, op);
                }
                Stmt::Expr(expr) => self.effect(expr, depth)?,
                _ => {
                    self.emit(depth, span, Op::Statement(Box::new(item.clone())));
                }
            }
        }
        if scoped {
            self.emit(depth, span, Op::Leave);
        }
        Ok(())
    }

    fn effect(&mut self, expr: &Expr, parent: usize) -> Result<(), Span> {
        // Parsed syntax is shallower than the evaluation limit. Embedders
        // may construct a deeper tree without going through the parser.
        if parent >= NESTING_LIMIT {
            return Err(expr.span.clone());
        }
        let depth = parent + 1;
        let site = &expr.span;
        match &expr.kind {
            ExprKind::Block(items) => self.block(items, depth, site)?,
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let test = self.emit(depth, site, Op::Test(condition.clone(), 0));
                self.effect(then_branch, depth)?;
                if let Some(other) = else_branch {
                    let end = self.emit(depth, site, Op::Jump(0));
                    self.patch(test);
                    self.effect(other, depth)?;
                    self.patch(end);
                } else {
                    self.patch(test);
                }
            }
            ExprKind::Match { value, arms } => {
                let start = self.emit(depth, site, Op::Match(value.clone(), Vec::new()));
                let mut patterns = Vec::with_capacity(arms.len());
                let mut exits = Vec::with_capacity(arms.len());
                for arm in arms {
                    patterns.push(Arm {
                        label: arm.tag.clone(),
                        bindings: arm.bindings.clone(),
                        site: arm.span.clone(),
                        target: self.steps.len(),
                    });
                    self.effect(&arm.body, depth)?;
                    self.emit(depth, site, Op::Leave);
                    exits.push(self.emit(depth, site, Op::Jump(0)));
                }
                for exit in exits {
                    self.patch(exit);
                }
                let Op::Match(_, targets) = &mut self.steps[start].op else {
                    unreachable!()
                };
                *targets = patterns;
            }
            ExprKind::While { condition, body } => {
                let test = self.emit(depth, site, Op::While(condition.clone(), 0));
                self.effect(body, depth)?;
                self.emit(depth, site, Op::Repeat);
                self.patch(test);
            }
            ExprKind::For {
                binding,
                iterable,
                body,
            } => {
                let open = self.emit(depth, site, Op::Open(iterable.clone(), 0));
                let appends = append::Plan::compile(binding, body);
                self.emit(depth, &iterable.span, Op::Next(binding.clone(), appends));
                self.effect(body, depth)?;
                self.emit(depth, site, Op::Repeat);
                self.patch(open);
            }
            _ => {
                // Session::eval enters the expression itself.
                self.emit(
                    parent,
                    site,
                    Op::Statement(Box::new(Stmt::Expr(expr.clone()))),
                );
            }
        }
        Ok(())
    }
}
