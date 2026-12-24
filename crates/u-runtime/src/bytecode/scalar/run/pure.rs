//! Short, side-effect-free arithmetic functions can run in scratch registers.
//! This pass reads the same lowered instructions as normal calls. Anything
//! that could expose a partial evaluation or depend on a caller is excluded.
use super::*;

pub(in crate::bytecode::scalar) const REGISTERS: usize = 16;

#[derive(Clone, Copy)]
enum ValueRef {
    Constant(Scalar),
    Register(usize),
}

impl ValueRef {
    fn bind(self, locals: &[Self; REGISTERS]) -> Self {
        match self {
            Self::Constant(_) => self,
            Self::Register(i) => locals[i],
        }
    }

    fn get(self, registers: &[Scalar; REGISTERS]) -> Scalar {
        match self {
            Self::Constant(v) => v,
            Self::Register(i) => registers[i],
        }
    }
}

#[derive(Clone, Copy)]
enum Step {
    Check(Guard, ValueRef),
    Unary(UnaryOp, ValueRef),
    Binary(ValueRef, ScalarOp, ValueRef),
}

pub(in crate::bytecode::scalar) struct StraightLine {
    parameters: usize,
    depth: usize,
    steps: Vec<Step>,
    output: ValueRef,
}

/// Only a previously proved straight-line callee can be substituted.
/// The caller retains no closure, lexical frame or references to the AST.
#[derive(Clone, Copy)]
pub(in crate::bytecode::scalar) struct Inline<'a> {
    pub(in crate::bytecode::scalar) params: &'a [Guard],
    pub(in crate::bytecode::scalar) result: Guard,
    pub(in crate::bytecode::scalar) plan: &'a StraightLine,
}

impl Inline<'_> {
    /// Map the callee's registers into the caller. A checked argument gets
    /// its own slot even if unused. In particular, int-to-float conversion
    /// must precede arithmetic, and sharing an operand cannot change it.
    fn expand(
        self,
        args: &[ValueRef],
        order: &[BoundArg<'_>],
        parameters: usize,
        steps: &mut Vec<Step>,
    ) -> Option<ValueRef> {
        if self.params.len() != args.len() {
            return None;
        }
        let mut emit = |step| {
            let index = parameters + steps.len();
            if index >= REGISTERS {
                return None;
            }
            steps.push(step);
            Some(ValueRef::Register(index))
        };
        let mut locals = [ValueRef::Constant(Scalar::Unit); REGISTERS];
        for (i, &guard) in self.params.iter().enumerate() {
            let value = args[order[i].input];
            locals[i] = match (guard, value) {
                (Guard::Any, _) => value,
                (_, ValueRef::Constant(v)) => ValueRef::Constant(guard.accept(v)?),
                _ => emit(Step::Check(guard, value))?,
            };
        }
        for (i, step) in self.plan.steps.iter().enumerate() {
            let source = |v: ValueRef| v.bind(&locals);
            let step = match *step {
                Step::Check(guard, a) => Step::Check(guard, source(a)),
                Step::Unary(op, a) => Step::Unary(op, source(a)),
                Step::Binary(a, op, b) => Step::Binary(source(a), op, source(b)),
            };
            locals[args.len() + i] = emit(step)?;
        }
        let value = self.plan.output.bind(&locals);
        match self.result {
            Guard::Unit => Some(ValueRef::Constant(Scalar::Unit)),
            Guard::Any => Some(value),
            guard => emit(Step::Check(guard, value)),
        }
    }
}

/// Binary arithmetic after input checks and register renaming. Direct VM
/// calls and projections over integer ranges use exactly the same evaluator.
struct Arithmetic {
    operations: Vec<(ValueRef, ScalarOp, ValueRef)>,
    output: ValueRef,
}

impl Arithmetic {
    #[inline(always)]
    fn run(&self, inputs: usize, registers: &mut [Scalar; REGISTERS]) -> Option<Scalar> {
        for (i, &(a, op, b)) in self.operations.iter().enumerate() {
            registers[inputs + i] = op.apply(a.get(registers), b.get(registers))?;
        }
        Some(self.output.get(registers))
    }
}

/// A native range supplies a known integer, including to an untyped row.
/// The original depth budget includes all inlined helper calls.
pub(in crate::bytecode::scalar) struct IntegerRange {
    depth: usize,
    body: Arithmetic,
}

impl IntegerRange {
    #[inline]
    pub(in crate::bytecode::scalar) fn run(
        &self,
        index: i64,
        registers: &mut [Scalar; REGISTERS],
        depth: usize,
    ) -> Option<Scalar> {
        if depth + self.depth > NESTING_LIMIT {
            return None;
        }
        registers[0] = Scalar::Int(index);
        self.body.run(1, registers)
    }
}

/// Bind an arithmetic helper to simple arguments at one call site. Literals
/// are converted once. Mutable inputs are read and checked on every execution,
/// including parameters unused in the body.
pub(super) struct Direct {
    depth: usize,
    // The first pending inputs have already been evaluated. Only these
    // entries have no address and refer to their original stack index.
    pub(super) pending: usize,
    inputs: Vec<(Option<Address>, Guard)>,
    body: Arithmetic,
    result: Guard,
}

impl Direct {
    pub(super) fn compile(
        fun: &FunctionCode<'_>,
        args: &[Input],
        order: &[BoundArg<'_>],
        depth: usize,
    ) -> Option<Self> {
        let plan = fun.inline.as_ref()?;
        if fun.params.len() != args.len() {
            return None;
        }
        // Previously evaluated operands stay on the stack in source
        // order. Their formal parameters can be in any order.
        let pending = args
            .iter()
            .take_while(|a| matches!(a, Input::Temporary))
            .count();
        let mut inputs = vec![(None, Guard::Any); pending];
        let mut locals = [ValueRef::Constant(Scalar::Unit); REGISTERS];
        for (i, &guard) in fun.params.iter().enumerate() {
            let pos = order[i].input;
            let address = match args[pos] {
                Input::Literal(value) => {
                    locals[i] = ValueRef::Constant(guard.accept(value)?);
                    continue;
                }
                Input::Read(slot) => Some(slot),
                Input::Temporary if pos < pending => {
                    locals[i] = ValueRef::Register(pos);
                    inputs[pos].1 = guard;
                    continue;
                }
                Input::Temporary => return None,
            };
            locals[i] = ValueRef::Register(inputs.len());
            inputs.push((address, guard));
        }
        let mut operations = Vec::with_capacity(plan.steps.len());
        for (i, step) in plan.steps.iter().enumerate() {
            let Step::Binary(a, op, b) = *step else {
                return None;
            };
            operations.push((a.bind(&locals), op, b.bind(&locals)));
            locals[args.len() + i] = ValueRef::Register(inputs.len() + i);
        }
        Some(Self {
            depth: depth + plan.depth,
            pending,
            inputs,
            body: Arithmetic {
                operations,
                output: plan.output.bind(&locals),
            },
            result: fun.result,
        })
    }

    #[inline(always)]
    pub(super) fn evaluate(
        &self,
        read: impl Fn(Address) -> Scalar,
        pending: &[Scalar],
        registers: &mut [Scalar; REGISTERS],
        depth: usize,
    ) -> Option<Scalar> {
        if depth + self.depth > NESTING_LIMIT {
            return None;
        }
        for (i, &(address, guard)) in self.inputs.iter().enumerate() {
            let value = match address {
                Some(slot) => read(slot),
                None => pending[i],
            };
            registers[i] = guard.accept(value)?;
        }
        let value = self.body.run(self.inputs.len(), registers)?;
        match self.result {
            Guard::Unit => Some(Scalar::Unit),
            guard => guard.accept(value),
        }
    }
}

impl StraightLine {
    /// Elide only identity checks on known numeric results. A conversion,
    /// a nonnumeric step or a second input keeps the ordinary row plan.
    /// All operators, even those with unused results, still run in order.
    pub(in crate::bytecode::scalar) fn integer_range(&self) -> Option<IntegerRange> {
        use BinaryOp::*;
        if self.parameters != 1 {
            return None;
        }
        let mut operations = Vec::with_capacity(self.steps.len());
        let mut slots = [None; REGISTERS];
        slots[0] = Some((ValueRef::Register(0), Guard::Int));
        for (i, &step) in self.steps.iter().enumerate() {
            let resolve = |source| match source {
                ValueRef::Register(i) => slots[i],
                ValueRef::Constant(Scalar::Int(_)) => Some((source, Guard::Int)),
                ValueRef::Constant(Scalar::Float(_)) => Some((source, Guard::Float)),
                _ => None,
            };
            let mapped = match step {
                Step::Check(expected, value) => {
                    let (input, actual) = resolve(value)?;
                    match (expected, actual) {
                        (Guard::Int, Guard::Int)
                        | (Guard::Float, Guard::Float)
                        | (Guard::Any, _) => (input, actual),
                        _ => return None,
                    }
                }
                Step::Binary(a, op, b)
                    if matches!(op.op, Add | Sub | Mul | Div | FloorDiv | Rem | Pow) =>
                {
                    let (left, x) = resolve(a)?;
                    let (right, y) = resolve(b)?;
                    // On success, mixed arithmetic has a floating-point result.
                    let kind = match (x, y) {
                        (Guard::Int, Guard::Int) => Guard::Int,
                        _ => Guard::Float,
                    };
                    operations.push((left, op, right));
                    (ValueRef::Register(operations.len()), kind)
                }
                _ => return None,
            };
            slots[i + 1] = Some(mapped);
        }
        let output = match self.output {
            ValueRef::Register(i) => slots[i]?.0,
            literal => literal,
        };
        Some(IntegerRange {
            depth: self.depth,
            body: Arithmetic { operations, output },
        })
    }

    pub(in crate::bytecode::scalar) fn compile(
        code: &ProgramCode<'_>,
        start: usize,
        parameters: usize,
    ) -> Option<Self> {
        Self::compile_with(code, start, parameters, |id| {
            let fun = code.functions.get(id)?;
            Some(Inline {
                params: &fun.params,
                result: fun.result,
                plan: fun.inline.as_ref()?,
            })
        })
    }

    pub(in crate::bytecode::scalar) fn compile_with<'a>(
        code: &ProgramCode<'_>,
        start: usize,
        parameters: usize,
        callee: impl Fn(usize) -> Option<Inline<'a>>,
    ) -> Option<Self> {
        Self::lower(
            code,
            start,
            parameters,
            |address| match address {
                Address::Local(i) if i < parameters => Some(i),
                _ => None,
            },
            callee,
            |_, op| matches!(op, Op::Return(_)),
        )
    }

    // A pure expression can feed a return or an assignment. A loop binds
    // its live inputs to scratch registers independently of VM slot numbers.
    pub(super) fn lower<'a>(
        code: &ProgramCode<'_>,
        start: usize,
        parameters: usize,
        mut bind: impl FnMut(Address) -> Option<usize>,
        callee: impl Fn(usize) -> Option<Inline<'a>>,
        complete: impl Fn(usize, &Op<'_>) -> bool,
    ) -> Option<Self> {
        if parameters > REGISTERS {
            return None;
        }
        let mut depth = 2; // argument / result conversions
        let mut steps = Vec::new();
        let mut stack = Vec::new();
        for (pc, op) in code.ops.iter().enumerate().skip(start) {
            if complete(pc, op) {
                let [output] = stack.as_slice() else {
                    return None;
                };
                return Some(Self {
                    parameters,
                    depth,
                    steps,
                    output: *output,
                });
            }
            match *op {
                Op::Depth(max, _) => depth = depth.max(max),
                Op::Load(address) => stack.push(ValueRef::Register(bind(address)?)),
                Op::Constant(v) => stack.push(ValueRef::Constant(v)),
                Op::Unary(op, _) if parameters + steps.len() < REGISTERS => {
                    let input = stack.pop()?;
                    stack.push(ValueRef::Register(parameters + steps.len()));
                    steps.push(Step::Unary(op, input));
                }
                Op::Binary(op, inputs, _) => {
                    if parameters + steps.len() >= REGISTERS {
                        return None;
                    }
                    let (left, right) = match inputs {
                        Inputs::Stack => {
                            let right = stack.pop()?;
                            (stack.pop()?, right)
                        }
                        Inputs::Pair(i) => {
                            let (l, r) = code.operands[i];
                            let mut resolve = |input| match input {
                                Input::Read(address) => Some(ValueRef::Register(bind(address)?)),
                                Input::Literal(v) => Some(ValueRef::Constant(v)),
                                Input::Temporary => stack.pop(),
                            };
                            (resolve(l)?, resolve(r)?)
                        }
                    };
                    stack.push(ValueRef::Register(parameters + steps.len()));
                    steps.push(Step::Binary(left, op, right));
                }
                Op::Call(id, ref args, call_depth, _) => {
                    let helper = callee(id)?;
                    let start = stack.len().checked_sub(args.len())?;
                    let value = helper.expand(&stack[start..], args, parameters, &mut steps)?;
                    depth = depth.max(call_depth.checked_add(helper.plan.depth)?);
                    stack.truncate(start);
                    stack.push(value);
                }
                _ => return None,
            }
        }
        None
    }

    #[inline]
    pub(in crate::bytecode::scalar) fn evaluate(
        &self,
        params: &[Guard],
        result: Guard,
        input: impl Fn(usize) -> Option<Scalar>,
        registers: &mut [Scalar; REGISTERS],
        depth: usize,
    ) -> Option<Scalar> {
        for (i, &guard) in params.iter().enumerate() {
            registers[i] = guard.accept(input(i)?)?;
        }
        let value = self.run(params.len(), registers, depth)?;
        match result {
            Guard::Unit => Some(Scalar::Unit),
            guard => guard.accept(value),
        }
    }

    /// Registers before `parameters` are read-only. A row can reuse its
    /// checked inputs for each predicate and its final expression.
    #[inline]
    pub(in crate::bytecode::scalar) fn run(
        &self,
        parameters: usize,
        registers: &mut [Scalar; REGISTERS],
        depth: usize,
    ) -> Option<Scalar> {
        if self.depth + depth > NESTING_LIMIT {
            return None;
        }
        for (i, &step) in self.steps.iter().enumerate() {
            registers[parameters + i] = match step {
                Step::Check(guard, input) => guard.accept(input.get(registers))?,
                Step::Unary(op, input) => input.get(registers).unary(op).ok()?,
                Step::Binary(a, op, b) => op.apply(a.get(registers), b.get(registers))?,
            };
        }
        Some(self.output.get(registers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inspect(text: &str, check: impl FnOnce(&StraightLine)) {
        let file = "range-plan.u";
        let ast = u_syntax::parse(file, text).unwrap();
        Interpreter::default()
            .run_frame(file.into(), text.into(), |session, frame| {
                let code = crate::bytecode::scalar::compile(session, &ast, frame).unwrap();
                check(code.functions.last().unwrap().inline.as_ref().unwrap());
                Ok(Value::Unit)
            })
            .unwrap();
    }

    #[test]
    fn integer_range_elides_identity_checks_and_keeps_helper_depth() {
        inspect(
            "fn scale(x:int)->float: x*0.75; fn item(i:int)->float: scale(i)-scale(i-1)",
            |linear| {
                let plan = linear.integer_range().unwrap();
                assert_eq!(plan.body.operations.len(), 4);
                let mut registers = [Scalar::Unit; REGISTERS];
                let limit = NESTING_LIMIT - linear.depth;
                for index in [-7, 0, 1, (1 << 53) + 1, i64::MAX] {
                    registers[0] = Scalar::Int(index);
                    let Some(Scalar::Float(expected)) = linear.run(1, &mut registers, limit) else {
                        panic!()
                    };
                    let Some(Scalar::Float(actual)) = plan.run(index, &mut registers, limit) else {
                        panic!()
                    };
                    assert_eq!(actual.to_bits(), expected.to_bits());
                }
                assert!(plan.run(i64::MIN, &mut registers, limit).is_none());
                assert!(plan.run(1, &mut registers, limit + 1).is_none());
            },
        );
    }

    #[test]
    fn integer_range_preserves_unused_failures_and_declines_coercions() {
        inspect(
            "fn discard(x:int) {x+1}; fn item(i:int) {discard(i)}",
            |linear| {
                let plan = linear.integer_range().unwrap();
                let mut registers = [Scalar::Unit; REGISTERS];
                assert!(matches!(plan.run(0, &mut registers, 0), Some(Scalar::Unit)));
                assert!(plan.run(i64::MAX, &mut registers, 0).is_none());
            },
        );
        for text in [
            "fn wide(x:float)->float: x/2; fn item(i:int)->float: wide(i)",
            "fn wide(x:int)->float: x; fn item(i:int)->float: wide(i)",
            "fn unused(x:bool)->int: 7; fn item(i:int)->int: unused(i)",
            "fn item(i:int, other:int)->int: i+other",
        ] {
            inspect(text, |plan| {
                assert!(plan.integer_range().is_none(), "{text}")
            });
        }
    }
}
