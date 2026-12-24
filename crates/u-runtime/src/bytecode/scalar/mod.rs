//! Scalar bytecode for closed programs. No user/host function values or
//! references enter a scalar slot. Escaping globals are still real lexical
//! cells, and top-level function declarations still install real closures.
use super::*;
use ops::{Scalar, ScalarOp};
use u_syntax::{BindingPattern, CallArg};

mod binding;
use binding::{BoundArg, Signature};
mod leaf;
mod lower;
pub(crate) use leaf::Leaf;
mod projection;
pub(crate) use projection::{Projection, RowAssignment};
mod run;

pub(crate) struct ProgramCode<'a> {
    ops: Vec<Op<'a>>,
    functions: Vec<FunctionCode<'a>>,
    fast: Vec<run::hot::Fast>,
    operands: Vec<(Input, Input)>,
    checks: Vec<(usize, Span)>,
    locals: usize,
}

struct FunctionCode<'a> {
    name: &'a str,
    params: Vec<Guard>,
    inline: Option<run::pure::StraightLine>,
    result: Guard,
    start: usize,
    locals: usize,
}

#[derive(Clone, Copy)]
enum Address {
    Local(usize),
    Global(usize),
}

// These operands have no side effects and always resolve to scalars.
// Read a pair directly rather than push and pop it around an operation.
#[derive(Clone, Copy)]
enum Input {
    Temporary,
    Literal(Scalar),
    Read(Address),
}

#[derive(Clone, Copy)]
enum Inputs {
    Stack,
    Pair(usize),
}

#[derive(Clone, Copy)]
enum Guard {
    // Only the unchecked embedding API infers storage from the first value.
    Infer,
    Untyped,
    Any,
    Int,
    Float,
    Bool,
    Unit,
}

impl Guard {
    fn for_type(ty: &Type) -> Option<Self> {
        Some(match ty {
            Type::Int => Self::Int,
            Type::Float => Self::Float,
            Type::Bool => Self::Bool,
            Type::Unit => Self::Unit,
            Type::Any => Self::Any,
            _ => return None,
        })
    }
}

// A branch target is the instruction index after a skipped section. Only
// call and coercion sites need the relative expression depth at execution.
// Spans for local operations are small owned ranges. Only whole-program
// declarations and direct calls refer to the source tree.
enum Op<'a> {
    Constant(Scalar),
    Load(Address),
    Drop(usize),
    Unary(UnaryOp, Span),
    Binary(ScalarOp, Inputs, Span),
    Compare(ScalarOp, Inputs, Span, usize),
    Lazy(bool, usize),
    False(usize, Span),
    Jump(usize),
    Safepoint(usize),
    Depth(usize, usize),
    Check(&'a str, bool, &'a Span),
    Publish(&'a Stmt),
    Define(usize, Guard, bool, usize, Span),
    Assign(Address, usize, Span),
    Update(Address, ScalarOp, usize, Span),
    Call(usize, Box<[BoundArg<'a>]>, usize, &'a Span),
    Return(Span),
    Intrinsic(Builtin, usize, Span),
    Next(usize, usize, Guard, u8, Span),
    EndRange,
}

pub(super) fn compile<'a>(
    session: &Session,
    program: &'a Program,
    frame: &Frame,
) -> Option<ProgramCode<'a>> {
    let mut code = lower::compile(session, program, frame)?;
    code.fast = run::hot::Fast::compile(&code);
    Some(code)
}
