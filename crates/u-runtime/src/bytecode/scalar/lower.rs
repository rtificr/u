//! Lexical name resolution and lowering. A failed proof discards the entire
//! plan; no declaration, argument or initializer has run at this point.
use super::*;

#[derive(Clone, Copy)]
enum Symbol<'a> {
    Slot(Address),
    Function(usize, Signature<'a>),
}

// Leaf-only operands. These are deliberately absent from the symbol table:
// a captured variable is never a writable local or a direct call target.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Read<'a> {
    Field(&'a str),
    Capture(&'a str),
}

#[derive(Clone, Copy, Default)]
struct Context {
    depth: usize,
    // Number of operands below this expression in the current activation.
    // A break/continue inside an expression must discard the partial result.
    held: usize,
}

impl Context {
    fn holding(self, n: usize) -> Self {
        Self {
            held: self.held + n,
            ..self
        }
    }
}

struct Loop {
    start: usize,
    held: usize,
    exits: Vec<usize>,
}

struct Compiler<'a, 's> {
    session: &'s Session,
    frame: &'s Frame,
    code: ProgramCode<'a>,
    scopes: Vec<HashMap<&'a str, Symbol<'a>>>,
    // Only a row projection can supply proven scalar subscript operands.
    indexed_inputs: &'s [&'a Expr],
    reads: Option<Vec<Read<'a>>>,
    loops: Vec<Loop>,
    function: bool,
    closed: bool,
    // The activation depth cannot change inside a basic block. Once a
    // deeper expression passed its guard, shallower ones are safe as well.
    proven_depth: usize,
    globals: usize,
    locals: usize,
}

fn compiler<'a, 's>(session: &'s Session, frame: &'s Frame) -> Compiler<'a, 's> {
    Compiler {
        session,
        frame,
        code: ProgramCode {
            ops: vec![],
            functions: vec![],
            fast: vec![],
            operands: vec![],
            checks: vec![],
            locals: 0,
        },
        scopes: vec![HashMap::new()],
        indexed_inputs: &[],
        reads: None,
        loops: vec![],
        function: false,
        closed: false,
        proven_depth: 0,
        globals: 0,
        locals: 0,
    }
}

pub(super) fn prelude_binding(session: &Session, env: &Env, name: &str, builtin: Builtin) -> bool {
    let Some(visible) = env.binding(name) else {
        return false;
    };
    let Some(original) = session.prelude.binding(name) else {
        return false;
    };
    Rc::ptr_eq(&visible, &original)
        && matches!(visible.borrow().value, Value::Builtin(b) if b == builtin)
}

pub(super) fn leaf<'a>(
    session: &Session,
    fun: &'a Function,
) -> Option<(ProgramCode<'a>, Vec<Read<'a>>)> {
    let frame = Frame {
        env: fun.env.clone(),
        source: fun.source.clone(),
        exports: None,
        top_level: false,
        caught: None,
    };
    let mut c = compiler(session, &frame);
    c.function = true;
    c.closed = true;
    c.reads = Some(Vec::new());
    c.scopes.push(HashMap::new());
    for (param, _) in &fun.params {
        c.local(param)?;
    }
    let generator::Body::Ordinary(body) = &fun.body else {
        return None;
    };
    c.expression(body, Context::default())?;
    c.emit(Op::Return(body.span.clone()));
    let reads = c.reads?;
    if !reads.is_empty() && c.locals != fun.params.len() {
        return None;
    }
    c.code.locals = c.locals + reads.len();
    Some((c.code, reads))
}

/// Bind row inputs to local registers without constructing a function or
/// changing the expression's control-flow boundary.
pub(super) fn projection<'a>(
    session: &Session,
    frame: &Frame,
    names: &[&'a str],
    indexed: &[&'a Expr],
    helpers: &'a [(&'a str, Rc<Function>)],
    expr: &'a Expr,
) -> Option<run::pure::StraightLine> {
    let mut c = compiler(session, frame);
    c.function = true;
    c.closed = true;
    for name in names {
        c.local(name)?;
    }
    for (id, (name, helper)) in helpers.iter().enumerate() {
        c.bind(name, Symbol::Function(id, Signature::Closure(helper)))?;
    }
    c.indexed_inputs = indexed;
    c.locals += indexed.len();
    c.expression(expr, Context::default())?;
    // A source-level return must leave the enclosing function. It may not
    // be mistaken for the end of a row's calculation.
    if c.code.ops.iter().any(|op| matches!(op, Op::Return(_))) {
        return None;
    }
    c.emit(Op::Return(expr.span.clone()));
    run::pure::StraightLine::compile_with(&c.code, 0, c.locals, |id| {
        Leaf::arithmetic(session, &helpers.get(id)?.1)
    })
}

pub(super) fn compile<'a>(
    session: &Session,
    program: &'a Program,
    frame: &Frame,
) -> Option<ProgramCode<'a>> {
    let mut c = compiler(session, frame);
    c.items(&program.items, Context::default())?;
    c.code.locals = c.locals;
    Some(c.code)
}

impl<'a> Compiler<'a, '_> {
    fn find(&self, name: &str) -> Option<Symbol<'a>> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    fn address(&self, expr: &Expr) -> Option<Address> {
        let ExprKind::Name(name) = &expr.kind else {
            return None;
        };
        let Symbol::Slot(slot) = self.find(name)? else {
            return None;
        };
        Some(slot)
    }

    fn input(&self, expr: &Expr) -> Option<Input> {
        match expr.kind {
            ExprKind::Int(i) => Some(Input::Literal(Scalar::Int(i))),
            ExprKind::Float(f) => Some(Input::Literal(Scalar::Float(f))),
            ExprKind::Bool(b) => Some(Input::Literal(Scalar::Bool(b))),
            ExprKind::Name(_) => Some(Input::Read(self.address(expr)?)),
            _ => None,
        }
    }

    fn pair(&mut self, left: Input, right: Input) -> Inputs {
        let index = self.code.operands.len();
        self.code.operands.push((left, right));
        Inputs::Pair(index)
    }

    // A missing left expression means the preceding comparison already
    // put that value on the stack. Evaluate any other left operand before
    // an effectful right, even if the left is a simple variable read.
    fn inputs(&mut self, left: Option<&'a Expr>, right: &'a Expr, ctx: Context) -> Option<Inputs> {
        if let Some(b) = self.input(right) {
            let mut a = Input::Temporary;
            if let Some(left) = left {
                if let Some(input) = self.input(left) {
                    self.depth(ctx.depth + 1, &left.span);
                    a = input;
                } else {
                    self.expression(left, ctx)?;
                }
            }
            self.depth(ctx.depth + 1, &right.span);
            Some(self.pair(a, b))
        } else {
            if let Some(left) = left {
                self.expression(left, ctx)?;
            }
            self.expression(right, ctx.holding(1))?;
            Some(Inputs::Stack)
        }
    }

    fn bind(&mut self, name: &'a str, value: Symbol<'a>) -> Option<()> {
        self.scopes
            .last_mut()?
            .insert(name, value)
            .is_none()
            .then_some(())
    }

    fn local(&mut self, name: &'a str) -> Option<usize> {
        let slot = self.locals;
        self.locals += 1;
        self.bind(name, Symbol::Slot(Address::Local(slot)))?;
        Some(slot)
    }

    fn read(&mut self, input: Read<'a>) -> Option<()> {
        let reads = self.reads.as_mut()?;
        let offset = reads
            .iter()
            .position(|entry| *entry == input)
            .unwrap_or_else(|| {
                reads.push(input);
                reads.len() - 1
            });
        let slot = self.locals + offset;
        if slot >= run::pure::REGISTERS {
            return None;
        }
        self.emit(Op::Load(Address::Local(slot)));
        Some(())
    }

    fn builtin(&self, name: &str, builtin: Builtin) -> Option<()> {
        if self.find(name).is_some() {
            return None;
        }
        // The embedding API can run a script after another script shadowed
        // a prelude name. Check the lexical cell, not just its spelling.
        prelude_binding(self.session, &self.frame.env, name, builtin).then_some(())
    }

    fn here(&self) -> usize {
        self.code.ops.len()
    }

    fn emit(&mut self, op: Op<'a>) {
        self.code.ops.push(op);
    }

    fn patch(&mut self, at: usize) {
        self.proven_depth = 0;
        let end = self.here();
        match &mut self.code.ops[at] {
            Op::Jump(to)
            | Op::Lazy(_, to)
            | Op::Compare(_, _, _, to)
            | Op::False(to, _)
            | Op::Next(_, to, ..) => *to = end,
            _ => unreachable!("branch fixup"),
        }
    }

    fn depth(&mut self, depth: usize, span: &'a Span) {
        if depth > self.proven_depth
            && (self.function || self.session.depth.get() + depth > NESTING_LIMIT)
        {
            // Preserve all individual spans on the failure path, but check
            // a consecutive run of expression entries in one instruction.
            if self.proven_depth != 0
                && let Some(Op::Depth(max, _)) = self.code.ops.last_mut()
            {
                *max = depth;
            } else {
                self.emit(Op::Depth(depth, self.code.checks.len()));
            }
            self.code.checks.push((depth, span.clone()));
            self.proven_depth = depth;
        }
    }

    fn items(&mut self, items: &'a [Stmt], ctx: Context) -> Option<()> {
        if items.is_empty() {
            self.emit(Op::Constant(Scalar::Unit));
        }
        for (i, item) in items.iter().enumerate() {
            if i != 0 {
                self.emit(Op::Drop(1));
            }
            let root = self.scopes.len() == 1;
            match item {
                Stmt::Expr(expr) => self.expression(expr, ctx)?,
                Stmt::Return { value, span } if self.function => {
                    if let Some(value) = value {
                        self.expression(value, ctx)?;
                    } else {
                        self.emit(Op::Constant(Scalar::Unit));
                    }
                    self.emit(Op::Return(span.clone()));
                }
                Stmt::Let {
                    name,
                    annotation,
                    value,
                    constant,
                    decorators,
                    lang: None,
                    public,
                    span,
                } if decorators.is_empty() && (root || !public) => {
                    if self.closed && annotation.is_none() {
                        // A cached mutable slot must never depend on source
                        // metadata that can change during a host callback.
                        return None;
                    }
                    let guard = if let Some(ty) = annotation {
                        Guard::for_type(&u_types::parse_type(ty))?
                    } else {
                        match self.session.inferred(&self.frame.source, &value.span) {
                            None => Guard::Infer,
                            Some(Type::Any) => Guard::Untyped,
                            Some(ty) => Guard::for_type(&ty)?,
                        }
                    };
                    if root {
                        self.emit(Op::Check(name, *public, span));
                    }
                    // A shadowing initializer sees the old lexical slot.
                    self.expression(value, ctx)?;
                    if root {
                        self.bind(name, Symbol::Slot(Address::Global(self.globals)))?;
                        self.globals += 1;
                        self.emit(Op::Publish(item));
                    } else {
                        let local = self.local(name)?;
                        self.emit(Op::Define(
                            local,
                            guard,
                            *constant,
                            ctx.depth,
                            value.span.clone(),
                        ));
                    }
                }
                Stmt::Def {
                    name,
                    params,
                    return_type,
                    body,
                    decorators,
                    type_params,
                    lang: None,
                    ..
                } if root && decorators.is_empty() && type_params.is_empty() => {
                    self.emit(Op::Publish(item));
                    self.function(name, params, return_type, body)?;
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn function(
        &mut self,
        name: &'a str,
        params: &'a [Param],
        result: &str,
        body: &'a Expr,
    ) -> Option<()> {
        let id = self.code.functions.len();
        self.bind(name, Symbol::Function(id, Signature::Declaration(params)))?;
        let skip = self.here();
        self.emit(Op::Jump(0));
        let outer = std::mem::take(&mut self.locals);
        self.scopes.push(HashMap::new());
        let mut guards = Vec::new();
        for param in params {
            if param.default.is_some() || !binding::fixed(param.kind) {
                return None;
            }
            self.local(&param.name)?;
            guards.push(Guard::for_type(&u_types::parse_type(&param.annotation))?);
        }
        // Reserve the signature first so a direct recursive call resolves to
        // this function. No later declaration is visible in the body.
        self.code.functions.push(FunctionCode {
            name,
            params: guards,
            inline: None,
            result: Guard::for_type(&u_types::parse_type(result))?,
            start: self.here(),
            locals: 0,
        });
        self.proven_depth = 0;
        self.function = true;
        self.expression(body, Context::default())?;
        self.emit(Op::Return(body.span.clone()));
        self.function = false;
        self.code.functions[id].inline = run::pure::StraightLine::compile(
            &self.code,
            self.code.functions[id].start,
            self.code.functions[id].params.len(),
        );
        self.code.functions[id].locals = std::mem::replace(&mut self.locals, outer);
        self.scopes.pop();
        self.patch(skip);
        Some(())
    }

    fn expression(&mut self, expr: &'a Expr, mut ctx: Context) -> Option<()> {
        use ExprKind::*;
        ctx.depth += 1;
        if ctx.depth > NESTING_LIMIT {
            return None;
        }
        let span = &expr.span;
        self.depth(ctx.depth, span);
        match &expr.kind {
            Int(n) => self.emit(Op::Constant(Scalar::Int(*n))),
            Float(n) => self.emit(Op::Constant(Scalar::Float(*n))),
            Bool(b) => self.emit(Op::Constant(Scalar::Bool(*b))),
            Tuple(items) if items.is_empty() => self.emit(Op::Constant(Scalar::Unit)),
            Name(name) => match self.find(name) {
                Some(Symbol::Slot(slot)) => self.emit(Op::Load(slot)),
                None if !matches!(name.as_str(), "self" | "super") => {
                    self.read(Read::Capture(name))?;
                }
                _ => return None,
            },
            Member {
                target,
                name,
                qualified: false,
            } if matches!(&target.kind, Name(receiver) if receiver == "self")
                && self.find("self").is_none() =>
            {
                self.depth(ctx.depth + 1, &target.span);
                self.read(Read::Field(name))?;
            }
            Index { .. } if !self.indexed_inputs.is_empty() => {
                let offset = self
                    .indexed_inputs
                    .iter()
                    .position(|source| std::ptr::eq(*source, expr))?;
                // Both the receiver and the subscript are simple names.
                self.depth(ctx.depth + 1, span);
                let index = self.locals - self.indexed_inputs.len() + offset;
                self.emit(Op::Load(Address::Local(index)));
            }
            Unary {
                op: op @ (UnaryOp::Neg | UnaryOp::Not | UnaryOp::Invert),
                expr,
            } => {
                self.expression(expr, ctx)?;
                self.emit(Op::Unary(*op, span.clone()));
            }
            Binary { left, op, right } if matches!(op, BinaryOp::And | BinaryOp::Or) => {
                self.expression(left, ctx)?;
                let branch = self.here();
                self.emit(Op::Lazy(*op == BinaryOp::Or, 0));
                self.expression(right, ctx.holding(1))?;
                self.emit(Op::Binary(ScalarOp::new(*op), Inputs::Stack, span.clone()));
                self.patch(branch);
            }
            Binary { left, op, right } => {
                let inputs = self.inputs(Some(left), right, ctx)?;
                self.emit(Op::Binary(ScalarOp::new(*op), inputs, span.clone()));
            }
            ComparisonChain { first, rest } => {
                let ((last, end), middle) = rest.split_last()?;
                let mut left = Some(first.as_ref());
                let mut start = first.span.start;
                let mut exits = Vec::with_capacity(middle.len());
                for (op, right) in middle {
                    let inputs = self.inputs(left.take(), right, ctx)?;
                    let op = ScalarOp::new(comparison(op)?);
                    exits.push(self.here());
                    self.emit(Op::Compare(op, inputs, start..right.span.end, 0));
                    start = right.span.start;
                }
                let inputs = self.inputs(left, end, ctx)?;
                let op = ScalarOp::new(comparison(last)?);
                self.emit(Op::Binary(op, inputs, start..end.span.end));
                for pc in exits {
                    self.patch(pc);
                }
            }
            Assign { target, value } | CompoundAssign { target, value, .. } => {
                let address = self.address(target)?;
                self.depth(ctx.depth + 1, &target.span);
                if let CompoundAssign { op, .. } = expr.kind {
                    if let Some(rhs) = self.input(value) {
                        let inputs = self.pair(Input::Read(address), rhs);
                        self.emit(Op::Binary(ScalarOp::new(op), inputs, span.clone()));
                    } else {
                        self.emit(Op::Load(address));
                        self.expression(value, ctx.holding(1))?;
                        self.emit(Op::Binary(ScalarOp::new(op), Inputs::Stack, span.clone()));
                    }
                } else {
                    self.expression(value, ctx)?;
                }
                self.emit(Op::Assign(address, ctx.depth, span.clone()));
            }
            Update { target, increment } => {
                let address = self.address(target)?;
                self.depth(ctx.depth + 1, &target.span);
                let op = if *increment {
                    BinaryOp::Add
                } else {
                    BinaryOp::Sub
                };
                self.emit(Op::Update(
                    address,
                    ScalarOp::new(op),
                    ctx.depth,
                    span.clone(),
                ));
            }
            Block(items) => {
                self.scopes.push(HashMap::new());
                self.items(items, ctx)?;
                self.scopes.pop();
            }
            If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.expression(condition, ctx)?;
                let branch = self.here();
                self.emit(Op::False(0, condition.span.clone()));
                self.expression(then_branch, ctx)?;
                let end = self.here();
                self.emit(Op::Jump(0));
                self.patch(branch);
                if let Some(other) = else_branch {
                    self.expression(other, ctx)?;
                } else {
                    self.emit(Op::Constant(Scalar::Unit));
                }
                self.patch(end);
            }
            While { condition, body } => {
                let start = self.here();
                self.expression(condition, ctx)?;
                let exit = self.here();
                self.emit(Op::False(0, condition.span.clone()));
                self.emit(Op::Safepoint(ctx.depth));
                self.loop_body(body, ctx, start, exit)?;
                self.emit(Op::Constant(Scalar::Unit));
            }
            For {
                binding: BindingPattern::Name(name, binding_span),
                iterable,
                body,
            } => {
                let Call { callee, args } = &iterable.kind else {
                    return None;
                };
                let Name(input) = &callee.kind else {
                    return None;
                };
                if input != "range" {
                    return None;
                }
                self.builtin(input, Builtin::Range)?;
                self.depth(ctx.depth + 1, &iterable.span);
                self.arguments(
                    callee,
                    args,
                    false,
                    Context {
                        depth: ctx.depth + 1,
                        ..ctx
                    },
                )?;
                self.depth(ctx.depth + 4, &iterable.span);
                self.emit(Op::Intrinsic(
                    Builtin::Range,
                    args.len(),
                    iterable.span.clone(),
                ));
                self.scopes.push(HashMap::new());
                let slot = self.local(name)?;
                let start = self.here();
                let guard = match self.session.inferred(&self.frame.source, binding_span) {
                    Some(Type::Int) => Guard::Int,
                    None | Some(Type::Any) => Guard::Untyped,
                    _ => return None,
                };
                self.emit(Op::Next(
                    slot,
                    0,
                    guard,
                    ctx.depth.try_into().ok()?,
                    binding_span.clone(),
                ));
                if matches!(guard, Guard::Int) {
                    self.depth(ctx.depth + 2, binding_span);
                }
                self.loop_body(body, ctx, start, start)?;
                self.emit(Op::EndRange);
                self.scopes.pop();
            }
            Break | Continue => {
                let here = self.here();
                let active = self.loops.last_mut()?;
                let drop = ctx.held.checked_sub(active.held)?;
                let to = if matches!(expr.kind, Break) {
                    active.exits.push(here + usize::from(drop > 0));
                    0
                } else {
                    active.start
                };
                if drop > 0 {
                    self.emit(Op::Drop(drop));
                }
                self.emit(Op::Jump(to));
            }
            Call { callee, args } => {
                let Name(name) = &callee.kind else {
                    return None;
                };
                let target = self.find(name);
                self.arguments(
                    callee,
                    args,
                    matches!(target, Some(Symbol::Function(..))),
                    ctx,
                )?;
                let depth = ctx.depth + 3;
                self.depth(depth, span);
                if let Some(Symbol::Function(id, signature)) = target {
                    self.emit(Op::Call(id, signature.bind(args)?, depth, span));
                } else if matches!(name.as_str(), "print" | "assert") {
                    let builtin = if name == "print" {
                        Builtin::Print
                    } else {
                        Builtin::Assert
                    };
                    self.builtin(name, builtin)?;
                    self.emit(Op::Intrinsic(builtin, args.len(), span.clone()));
                } else {
                    return None;
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn arguments(
        &mut self,
        callee: &'a Expr,
        args: &'a [CallArg],
        named: bool,
        ctx: Context,
    ) -> Option<()> {
        self.depth(ctx.depth + 1, &callee.span);
        for (i, arg) in args.iter().enumerate() {
            if (!named && arg.name.is_some()) || arg.spread.is_some() {
                return None;
            }
            self.expression(&arg.value, ctx.holding(i))?;
        }
        Some(())
    }

    fn loop_body(&mut self, body: &'a Expr, ctx: Context, start: usize, exit: usize) -> Option<()> {
        self.loops.push(Loop {
            start,
            held: ctx.held,
            exits: vec![exit],
        });
        self.expression(body, ctx)?;
        self.emit(Op::Drop(1));
        self.emit(Op::Jump(start));
        for branch in self.loops.pop()?.exits {
            self.patch(branch);
        }
        Some(())
    }
}
