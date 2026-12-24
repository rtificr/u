//! The stack VM shares storage, typed stores and operators with the evaluator.
//! Compile the entire program before running any instruction so unsupported
//! statements can fall back without replaying side effects.
use super::*;

mod scalar;
pub(crate) use scalar::{Leaf, Projection, RowAssignment};

pub(super) enum Code<'a> {
    Values(Vec<Instruction<'a>>),
    Scalars(scalar::ProgramCode<'a>),
}

pub(super) fn compile<'a>(
    session: &Session,
    program: &'a Program,
    frame: &Frame,
) -> Option<Code<'a>> {
    // The general stack machine also supports arrays, tuples, strings and
    // names introduced by previous runs in the same interpreter.
    compile_values(program)
        .map(Code::Values)
        .or_else(|| scalar::compile(session, program, frame).map(Code::Scalars))
}

pub(super) enum Instruction<'a> {
    Constant(Value),
    Load(&'a str, &'a Span),
    Check(&'a str, bool, &'a Span),
    Store(&'a Stmt),
    Address(&'a Expr),
    Assign(&'a Span),
    Update(&'a Expr, bool, &'a Span),
    Array(usize, &'a Span),
    Tuple(usize, &'a Span),
    Unary(UnaryOp, &'a Span),
    Binary(BinaryOp, Span),
    Compare(BinaryOp, Span, &'a Span, usize),
    Branch(BinaryOp, usize),
    Result,
}

// Membership uses a different protocol, including host calls and cursor
// consumption. Decline such chains before evaluating any operand.
fn comparison(op: &u_syntax::ComparisonOp) -> Option<BinaryOp> {
    use BinaryOp::*;
    match op {
        u_syntax::ComparisonOp::Binary(op @ (Lt | Le | Gt | Ge | Eq | Ne)) => Some(*op),
        _ => None,
    }
}

fn compile_values(program: &Program) -> Option<Vec<Instruction<'_>>> {
    let mut compiler = Compiler(vec![]);
    for statement in &program.items {
        match statement {
            Stmt::Let {
                name,
                value,
                decorators,
                lang: None,
                span,
                public,
                ..
            } if decorators.is_empty() => {
                compiler.0.push(Instruction::Check(name, *public, span));
                compiler.expression(value, 0)?;
                compiler.0.push(Instruction::Store(statement));
            }
            Stmt::Expr(expr) => {
                compiler.expression(expr, 0)?;
                compiler.0.push(Instruction::Result);
            }
            _ => return None,
        }
    }
    Some(compiler.0)
}

struct Compiler<'a>(Vec<Instruction<'a>>);
impl<'a> Compiler<'a> {
    fn expression(&mut self, expr: &'a Expr, depth: usize) -> Option<()> {
        use Instruction::*;
        if depth >= NESTING_LIMIT {
            return None;
        }
        let span = &expr.span;
        let instruction = match &expr.kind {
            ExprKind::Int(n) => Constant(Value::Int(*n)),
            ExprKind::Float(n) => Constant(Value::Float(*n)),
            ExprKind::Str(s) => Constant(Value::Str(s.clone())),
            ExprKind::Bool(b) => Constant(Value::Bool(*b)),
            ExprKind::Name(n) => Load(n, span),
            ExprKind::Array(items) | ExprKind::Tuple(items) => {
                for item in items {
                    self.expression(item, depth + 1)?;
                }
                if matches!(expr.kind, ExprKind::Array(_)) {
                    Array(items.len(), span)
                } else if items.is_empty() {
                    Constant(Value::Unit)
                } else {
                    Tuple(items.len(), span)
                }
            }
            ExprKind::Unary {
                op: op @ (UnaryOp::Neg | UnaryOp::Not | UnaryOp::Invert),
                expr,
            } => {
                self.expression(expr, depth + 1)?;
                Unary(*op, span)
            }
            ExprKind::Binary { left, op, right } => {
                self.expression(left, depth + 1)?;
                let branch = self.0.len();
                let lazy = matches!(op, BinaryOp::And | BinaryOp::Or);
                if lazy {
                    self.0.push(Branch(*op, 0));
                }
                self.expression(right, depth + 1)?;
                if lazy {
                    self.0[branch] = Branch(*op, self.0.len() + 1);
                }
                Binary(*op, span.clone())
            }
            ExprKind::ComparisonChain { first, rest } => {
                let ((last, end), middle) = rest.split_last()?;
                self.expression(first, depth + 1)?;
                let mut start = first.span.start;
                let mut exits = Vec::with_capacity(middle.len());
                for (op, right) in middle {
                    self.expression(right, depth + 1)?;
                    exits.push(self.0.len());
                    self.0.push(Compare(
                        comparison(op)?,
                        start..right.span.end,
                        &right.span,
                        0,
                    ));
                    start = right.span.start;
                }
                self.expression(end, depth + 1)?;
                let after = self.0.len() + 1;
                for pc in exits {
                    let Compare(.., target) = &mut self.0[pc] else {
                        unreachable!()
                    };
                    *target = after;
                }
                Binary(comparison(last)?, start..end.span.end)
            }
            ExprKind::Assign { target, value } if matches!(target.kind, ExprKind::Name(_)) => {
                self.0.push(Address(target));
                self.expression(value, depth + 1)?;
                Assign(span)
            }
            ExprKind::Update { target, increment } if matches!(target.kind, ExprKind::Name(_)) => {
                Update(target, *increment, span)
            }
            _ => return None,
        };
        self.0.push(instruction);
        Some(())
    }
}

impl Session {
    pub(super) fn execute_bytecode(&self, code: &Code<'_>, frame: &Frame) -> Outcome<Value> {
        use Instruction::*;
        let code = match code {
            Code::Values(code) => code,
            Code::Scalars(code) => return code.run(self, frame),
        };
        let s = &frame.source;
        let mut stack = Vec::new();
        let mut places = Vec::new();
        let mut result = Value::Unit;
        let mut pc = 0;
        while let Some(instruction) = code.get(pc) {
            pc += 1;
            match *instruction {
                Constant(ref value) => stack.push(value.clone()),
                Load(name, span) => {
                    let value = frame
                        .env
                        .get(name)
                        .ok_or_else(|| s.error(span, format!("unknown variable {name}")))?;
                    s.at(span, value.check_depth())?;
                    stack.push(copy(&value));
                }
                Check(name, public, span) => {
                    frame.public(public, span)?;
                    frame.ensure_new(name, span)?;
                }
                Store(statement) => {
                    self.store(statement, frame, stack.pop().expect("initializer"))?;
                    result = Value::Unit;
                }
                Address(expr) => places.push(self.place(expr, frame)?),
                Assign(span) => {
                    let place = places.pop().expect("assignment target");
                    let value = stack.pop().expect("assigned value");
                    stack.push(s.at(span, place.set(self, value))?);
                }
                Update(expr, increment, span) => {
                    stack.push(self.update(self.place(expr, frame)?, increment, s, span)?)
                }
                Array(n, span) | Tuple(n, span) => {
                    let items = stack.split_off(stack.len() - n);
                    let value = if matches!(instruction, Array(..)) {
                        Value::Array(Rc::new(RefCell::new(items)))
                    } else {
                        Value::Tuple(items)
                    };
                    s.at(span, value.check_depth())?;
                    stack.push(value);
                }
                Unary(op, span) => {
                    let value = stack.pop().expect("unary operand");
                    stack.push(self.unary(op, value, s, span)?);
                }
                Compare(op, ref pair, right, exit) => {
                    let rhs = stack.pop().expect("middle operand");
                    let lhs = stack.pop().expect("left operand");
                    s.at(right, rhs.check_depth())?;
                    // An overloaded operator may mutate an array argument.
                    // Keep the original for the adjacent comparison.
                    let result = self.binary(lhs, op, copy(&rhs), s, pair)?;
                    if s.at(pair, result.truthy())? {
                        stack.push(rhs);
                    } else {
                        stack.push(result);
                        pc = exit;
                    }
                }
                Binary(op, ref span) => {
                    let rhs = stack.pop().expect("right operand");
                    let lhs = stack.pop().expect("left operand");
                    stack.push(self.binary(lhs, op, rhs, s, span)?);
                }
                Branch(op, next) => {
                    if ops::short_circuit(stack.last().expect("condition"), op) {
                        pc = next;
                    }
                }
                Result => result = stack.pop().expect("statement value"),
            }
        }
        Ok(result)
    }
}
