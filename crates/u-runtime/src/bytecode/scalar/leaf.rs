//! Accelerate a scalar helper inside an interpreted caller. The function
//! owns its plan, which never keeps the function or environment alive.
use super::*;
use std::rc::Weak;

pub(crate) struct Leaf {
    params: Vec<Guard>,
    reads: Box<[Live]>,
    positional: std::ops::RangeInclusive<usize>,
    result: Guard,
    plan: Plan,
}

// The arithmetic plan receives these inputs after the formal parameters.
// A function owns its captured environment. A cached read adds no GC edge.
enum Live {
    Field(Box<str>),
    Capture(Weak<RefCell<Binding>>),
}

impl Live {
    fn bind(env: &Env, read: lower::Read<'_>) -> Option<Self> {
        let name = match read {
            lower::Read::Field(name) => return Some(Self::Field(name.into())),
            lower::Read::Capture(name) => name,
        };
        // Capture freezes the lexical scope chain, not its cells' values.
        // Require an actual binding in that chain and verify ordinary lookup
        // agrees. This excludes wildcard fallbacks and private recursion.
        let mut here = Some(env.clone());
        while let Some(frame) = here {
            let scope = frame.0.try_borrow().ok()?;
            if let Some(cell) = scope.bindings.get(name) {
                if cell.try_borrow().ok()?.dynamic_import || !Rc::ptr_eq(cell, &env.binding(name)?)
                {
                    return None;
                }
                return Some(Self::Capture(Rc::downgrade(cell)));
            }
            here = scope.parent.clone();
        }
        None
    }

    fn read(&self, receiver: Option<&RefCell<Instance>>) -> Option<Scalar> {
        match self {
            Self::Field(name) => {
                let object = receiver?.try_borrow().ok()?;
                let cell = object.fields.get(name.as_ref())?.try_borrow().ok()?;
                Scalar::from_value(&cell.value)
            }
            Self::Capture(link) => {
                let cell = link.upgrade()?;
                Scalar::from_value(&cell.try_borrow().ok()?.value)
            }
        }
    }
}

enum Plan {
    Arithmetic(run::pure::StraightLine),
    Body(Box<Body>),
}

struct Body {
    revision: Rc<()>,
    uses_range: bool,
    depth: usize,
    code: ProgramCode<'static>,
}

impl Op<'_> {
    /// This is both a purity check and the proof that a cached instruction
    /// borrows nothing. Disallow global cells, unchecked locals, function
    /// calls and all effects except a private, non-escaping range cursor.
    fn into_local(self) -> Option<Op<'static>> {
        use Op::*;
        Some(match self {
            Constant(v) => Constant(v),
            Load(a @ Address::Local(_)) => Load(a),
            Drop(n) => Drop(n),
            Unary(op, s) => Unary(op, s),
            Binary(op, pair, s) => Binary(op, pair, s),
            Compare(op, pair, s, to) => Compare(op, pair, s, to),
            Lazy(b, to) => Lazy(b, to),
            False(to, s) => False(to, s),
            Jump(to) => Jump(to),
            Safepoint(d) => Safepoint(d),
            Depth(depth, site) => Depth(depth, site),
            Define(i, g @ (Guard::Int | Guard::Float | Guard::Bool | Guard::Unit), fixed, d, s) => {
                Define(i, g, fixed, d, s)
            }
            Assign(a @ Address::Local(_), d, s) => Assign(a, d, s),
            Update(a @ Address::Local(_), op, d, s) => Update(a, op, d, s),
            Return(s) => Return(s),
            Intrinsic(Builtin::Range, count, s) => Intrinsic(Builtin::Range, count, s),
            Next(i, to, Guard::Int, d, s) => Next(i, to, Guard::Int, d, s),
            EndRange => EndRange,
            _ => return None,
        })
    }
}

impl Body {
    fn compile(session: &Session, code: ProgramCode<'_>) -> Option<Box<Self>> {
        if !code.functions.is_empty()
            || code.operands.iter().any(|(a, b)| {
                matches!(a, Input::Read(Address::Global(_)))
                    || matches!(b, Input::Read(Address::Global(_)))
            })
        {
            return None;
        }
        // A range index is the only inferred binding. If collection
        // replaces the graph, a read-only index can be checked again at
        // the next pull without changing the policy of a live mutable slot.
        let mut indices = HashSet::new();
        for op in &code.ops {
            match op {
                Op::Next(i, ..) => {
                    indices.insert(*i);
                }
                Op::Assign(Address::Local(i), ..) | Op::Update(Address::Local(i), ..)
                    if indices.contains(i) =>
                {
                    return None;
                }
                _ => (),
            }
        }
        let mut code = ProgramCode {
            ops: code
                .ops
                .into_iter()
                .map(Op::into_local)
                .collect::<Option<_>>()?,
            functions: vec![],
            operands: code.operands,
            checks: code.checks,
            locals: code.locals,
            fast: vec![],
        };
        code.fast = run::hot::Fast::compile(&code);
        Some(Box::new(Self {
            revision: session.config.borrow().inferred_revision.clone(),
            uses_range: !indices.is_empty(),
            depth: 2 + code
                .checks
                .iter()
                .map(|(depth, _)| *depth)
                .max()
                .unwrap_or(0),
            code,
        }))
    }

    fn eligible(&self, session: &Session, fun: &Function) -> bool {
        // A host may retain a callable across type-graph replacements or
        // pass it to another interpreter. Never reuse stale storage hints.
        session.depth.get() + self.depth <= NESTING_LIMIT
            && Rc::ptr_eq(&self.revision, &session.config.borrow().inferred_revision)
            && (!self.uses_range
                || lower::prelude_binding(session, &fun.env, "range", Builtin::Range))
    }
}

impl Leaf {
    /// The row compiler checks the helper's expression separately for
    /// purity. Reuse the closed signature proof, including the original
    /// session's storage and prelude guards for a cached body.
    pub(super) fn projection_signature<'a>(
        session: &Session,
        fun: &'a Function,
    ) -> Option<(&'a [Guard], Guard)> {
        let leaf = fun
            .leaf
            .get_or_init(|| Self::compile(session, fun))
            .as_ref()?;
        if !leaf.reads.is_empty() {
            return None;
        }
        if let Plan::Body(body) = &leaf.plan
            && !body.eligible(session, fun)
        {
            return None;
        }
        Some((&leaf.params, leaf.result))
    }

    pub(super) fn arithmetic<'a>(
        session: &Session,
        fun: &'a Function,
    ) -> Option<run::pure::Inline<'a>> {
        let leaf = fun
            .leaf
            .get_or_init(|| Self::compile(session, fun))
            .as_ref()?;
        if !leaf.reads.is_empty() {
            return None;
        }
        let Plan::Arithmetic(plan) = &leaf.plan else {
            return None;
        };
        Some(run::pure::Inline {
            params: &leaf.params,
            result: leaf.result,
            plan,
        })
    }

    pub(super) fn method<'a>(session: &Session, fun: &'a Function) -> Option<&'a Self> {
        let plan = fun
            .leaf
            .get_or_init(|| Self::compile(session, fun))
            .as_deref()?;
        // The projection guard validates only the selected method and its
        // receiver. Captured names remain on the ordinary call path.
        (matches!(plan.plan, Plan::Arithmetic(_))
            && plan.reads.iter().all(|r| matches!(r, Live::Field(_))))
        .then_some(plan)
    }

    /// Row expressions have already evaluated the operands and inserted
    /// any primitive defaults. The caller's function guard ensures this
    /// plan still describes exactly those arguments.
    pub(super) fn run_method(
        &self,
        receiver: &RefCell<Instance>,
        args: &[Scalar; run::pure::REGISTERS],
        depth: usize,
    ) -> Option<Scalar> {
        self.run_row(Some(receiver), |i| Some(args[i]), depth)
    }

    fn run_row(
        &self,
        receiver: Option<&RefCell<Instance>>,
        input: impl Fn(usize) -> Option<Scalar>,
        depth: usize,
    ) -> Option<Scalar> {
        let Plan::Arithmetic(plan) = &self.plan else {
            return None;
        };
        let arity = self.params.len() - self.reads.len();
        plan.evaluate(
            &self.params,
            self.result,
            |i| {
                if i < arity {
                    input(i)
                } else {
                    self.reads[i - arity].read(receiver)
                }
            },
            &mut [Scalar::Unit; run::pure::REGISTERS],
            depth,
        )
    }

    fn evaluate(
        &self,
        session: &Session,
        fun: &Function,
        scalar: impl Fn(usize) -> Option<Scalar>,
    ) -> Option<Outcome<Value>> {
        match &self.plan {
            Plan::Arithmetic(plan) => {
                let mut registers = [Scalar::Unit; run::pure::REGISTERS];
                plan.evaluate(
                    &self.params,
                    self.result,
                    scalar,
                    &mut registers,
                    session.depth.get(),
                )
                .map(|value| Ok(value.value()))
            }
            Plan::Body(body) if body.eligible(session, fun) => {
                body.code
                    .run_leaf(session, fun, &self.params, self.result, scalar)
            }
            Plan::Body(_) => None,
        }
    }

    fn compile(session: &Session, fun: &Function) -> Option<Box<Self>> {
        if !fun.parameters.is_empty()
            || fun.params.len() > run::pure::REGISTERS
            || fun.specs.len() != fun.params.len()
            || fun
                .params
                .iter()
                .any(|(name, _)| matches!(name.as_str(), "self" | "super"))
            || fun.specs.iter().any(|spec| !binding::fixed(spec.kind))
        {
            return None;
        }
        use u_syntax::ParameterKind;
        // The embedding API also accepts manually constructed ASTs.
        // A full call must supply every positional-only formal by position.
        // With defaults, verify the shorter positional prefix separately.
        let min = fun
            .specs
            .iter()
            .rposition(|p| p.kind == ParameterKind::PositionalOnly)
            .map_or(0, |i| i + 1);
        let max = fun
            .specs
            .iter()
            .position(|p| p.kind == ParameterKind::KeywordOnly)
            .unwrap_or(fun.params.len());
        // Lambdas return their expression's value without a conversion.
        // Any preserves its scalar kind and rules out a cached Body below.
        let result = Guard::for_type(fun.result.as_ref().unwrap_or(&Type::Any))?;
        let mut params = fun
            .params
            .iter()
            .map(|(_, ty)| Guard::for_type(ty))
            .collect::<Option<Vec<_>>>()?;
        let (code, reads) = lower::leaf(session, fun)?;
        params.resize(params.len() + reads.len(), Guard::Any);
        let plan = match run::pure::StraightLine::compile(&code, 0, params.len()) {
            Some(inline) => Plan::Arithmetic(inline),
            // A pure arithmetic plan has no mutations. When an argument
            // is not a scalar or a primitive operation fails, the original
            // call can safely run in full, including custom operators.
            None if params
                .iter()
                .chain([&result])
                .any(|g| matches!(g, Guard::Any)) =>
            {
                return None;
            }
            None => Plan::Body(Body::compile(session, code)?),
        };
        Some(Box::new(Self {
            params,
            reads: reads
                .into_iter()
                .map(|read| Live::bind(&fun.env, read))
                .collect::<Option<_>>()?,
            positional: min..=max,
            result,
            plan,
        }))
    }
}

// Only these defaults can be supplied without running user code, reading
// a binding, or creating an observable object. Other defaults must run in
// the fresh invocation frame, where they can depend on earlier parameters.
pub(super) fn literal(expr: &Expr) -> Option<Scalar> {
    match &expr.kind {
        ExprKind::Int(n) => Some(Scalar::Int(*n)),
        ExprKind::Float(n) => Some(Scalar::Float(*n)),
        ExprKind::Bool(b) => Some(Scalar::Bool(*b)),
        ExprKind::Tuple(items) if items.is_empty() => Some(Scalar::Unit),
        _ => None,
    }
}

impl Session {
    /// A stream has already pulled and detached its inputs. Only a cached,
    /// pure plan with a full positional row may skip argument construction.
    /// A guard miss leaves the row intact for the ordinary call, including
    /// any operator overloads, conversions or diagnostics.
    pub(crate) fn scalar_callback(&self, callback: &Value, row: &[Value]) -> Option<Scalar> {
        let Value::Function(fun) = callback else {
            return None;
        };
        let leaf = fun.leaf.get()?.as_deref()?;
        if self.config.borrow().engine != Engine::Auto
            || fun.params.len() != row.len()
            || !leaf.positional.contains(&row.len())
        {
            return None;
        }
        // Use the same depth reservation as call_for. No user code or
        // collection safepoint can run in a straight-line register plan.
        let _call = self.reserve_depth(3).ok()?;
        leaf.run_row(None, |i| Scalar::from_value(&row[i]), self.depth.get())
    }

    pub(crate) fn try_scalar_leaf(
        &self,
        fun: &Function,
        receiver: Option<&RefCell<Instance>>,
        args: &CallArgs,
    ) -> Option<Outcome<Value>> {
        let prefix = args.positional.len();
        let count = prefix + args.named.len();
        let arity = fun.params.len();
        if self.config.borrow().engine != Engine::Auto || count > arity {
            return None;
        }
        let leaf = fun.leaf.get_or_init(|| Leaf::compile(self, fun)).as_ref()?;
        // A method may observe fields only in a pure register plan, where
        // no operation can change them or re-enter the interpreter. Never
        // hold the instance or a borrow in a cached plan.
        if receiver.is_some() && matches!(leaf.plan, Plan::Body(_)) {
            return None;
        }
        if count == arity {
            if !leaf.positional.contains(&prefix) {
                return None;
            }
            if prefix == arity && leaf.reads.is_empty() {
                return leaf.evaluate(self, fun, |i| Scalar::from_value(&args.positional[i]));
            }
        } else if prefix > *leaf.positional.end()
            || args.named.keys().any(|label| {
                label.is_empty()
                    || !fun.params[prefix..].iter().zip(&fun.specs[prefix..]).any(
                        |((name, _), spec)| {
                            name == label && spec.kind != u_syntax::ParameterKind::PositionalOnly
                        },
                    )
            })
        {
            return None;
        }
        // Operands ran once in source order. A full call with an unknown
        // or duplicate label necessarily leaves a slot missing. Only a
        // shorter, validated call may fill missing slots from defaults.
        leaf.evaluate(self, fun, |i| {
            if i >= arity {
                return leaf.reads[i - arity].read(receiver);
            }
            if let Some(value) = args.positional.get(i) {
                return Scalar::from_value(value);
            }
            let name = &fun.params[i].0;
            if !name.is_empty()
                && let Some(value) = args.named.get(name)
            {
                return Scalar::from_value(value);
            }
            if count < arity {
                return literal(fun.defaults.get(i)?.as_deref()?);
            }
            None
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The public differential checks cannot distinguish correct acceleration
    // from a compiler that silently declines every function.
    fn uses_cached_body(source: &str, checked: bool) -> bool {
        let mut vm = Interpreter::default();
        let text = format!("let data = [3]\n{source}\nwork");
        let ast = u_syntax::parse("cache.u", &text).unwrap();
        if checked {
            let analysis = u_types::analyze(&ast, "cache.u", &text, &[], &HashMap::new());
            assert!(
                analysis.errors.is_empty(),
                "{source}\n{:?}",
                analysis.errors
            );
            vm.set_expression_types(HashMap::from([("cache.u".into(), analysis.expr_types)]));
        }
        let Value::Function(fun) = vm.run(&ast, "cache.u", &text).unwrap() else {
            panic!()
        };
        vm.call_value(
            Value::Function(fun.clone()),
            CallArgs::positional([Value::Int(3)]),
        )
        .unwrap();
        matches!(
            fun.leaf
                .get()
                .and_then(Option::as_deref)
                .map(|leaf| &leaf.plan),
            Some(Plan::Body(_))
        )
    }

    #[test]
    fn cache_requires_closed_typed_storage_and_known_range_bindings() {
        let range = "fn work(n:int)->int {let r:int=0; for i in range(n) { r+=i }; r}";
        assert!(uses_cached_body(range, true));
        assert!(uses_cached_body("fn work(n:int)->bool: 0 <= n < 5", true));
        assert!(!uses_cached_body(range, false));
        assert!(uses_cached_body(
            "fn work(n:int)->int {while n>0 { n-=1 }; n}",
            true
        ));
        for source in [
            "fn work(n:int)->int {let r=0; while n>0 { r+=n; n-=1 }; r}",
            "fn work(n:int)->int {for i in range(n) { i+=1 }; n}",
            "fn work(n:int)->int {let x:any=n; while n>0 { n-=1 }; n}",
            "fn work(n:int)->int {while n>0 { n-=1 }; data[0]}",
            "fn work(n:int)->int {if n>0 { return work(n-1) }; n}",
            "fn work(n:int)->int {assert(n>0); n}",
        ] {
            assert!(!uses_cached_body(source, true), "{source}");
        }
    }

    #[test]
    fn arithmetic_lambdas_keep_explicit_and_inferred_argument_guards() {
        for text in [
            "map(|x:float| x/2, [3])",
            "map(|x| x/2, [3.0])",
            "let n=2; map(|x| x/n, [3.0])",
        ] {
            let mut vm = Interpreter::default();
            let ast = u_syntax::parse("map.u", text).unwrap();
            let info = u_types::analyze(&ast, "map.u", text, &[], &HashMap::new());
            assert!(info.errors.is_empty(), "{:?}", info.errors);
            vm.set_expression_types(HashMap::from([("map.u".into(), info.expr_types)]));
            let Value::Iterator(cursor) = vm.run(&ast, "map.u", text).unwrap() else {
                panic!()
            };
            let state = cursor.borrow();
            let NativeIterator::Map { function, .. } = &*state else {
                panic!()
            };
            let Value::Function(fun) = function.as_ref() else {
                panic!()
            };
            let run = |vm: &Interpreter, arg| {
                vm.session
                    .try_scalar_leaf(fun, None, &CallArgs::positional([arg]))
            };
            assert!(matches!(
                run(&vm, Value::Int(3)),
                Some(Ok(Value::Float(1.5)))
            ));
            assert!(run(&vm, Value::Bool(true)).is_none());
            vm.set_engine(Engine::Interpreter);
            assert!(run(&vm, Value::Int(3)).is_none());
        }
    }

    fn function(vm: &mut Interpreter, text: &str) -> Rc<Function> {
        let ast = u_syntax::parse("capture.u", text).unwrap();
        let Value::Function(fun) = vm.run(&ast, "capture.u", text).unwrap() else {
            panic!("expected a function: {text}")
        };
        fun
    }

    #[test]
    fn capture_registers_reload_once_per_call_and_keep_no_strong_edges() {
        let mut vm = Interpreter::default();
        let fun = function(
            &mut vm,
            "let scale:any=2; let bias=1; |x:float| x*scale+bias+scale",
        );
        let scale = fun.env.binding("scale").unwrap();
        let owners = Rc::strong_count(&scale);
        let args = CallArgs::positional([Value::Int(3)]);
        let run = |vm: &Interpreter| vm.session.try_scalar_leaf(&fun, None, &args);
        assert!(matches!(run(&vm), Some(Ok(Value::Float(9.0)))));
        let leaf = fun.leaf.get().unwrap().as_ref().unwrap();
        assert_eq!(leaf.reads.len(), 2);
        assert_eq!(Rc::strong_count(&scale), owners);
        assert!(Leaf::arithmetic(&vm.session, &fun).is_none());
        assert!(Leaf::projection_signature(&vm.session, &fun).is_none());
        assert!(Leaf::method(&vm.session, &fun).is_none());
        {
            let mut held = scale.borrow_mut();
            assert!(run(&vm).is_none());
            held.value = Value::Str("dynamic".into());
        }
        assert!(run(&vm).is_none());
        scale.borrow_mut().value = Value::Float(0.5);
        assert!(matches!(run(&vm), Some(Ok(Value::Float(3.0)))));
        vm.session.depth.set(NESTING_LIMIT - 2);
        assert!(run(&vm).is_none());
        vm.session.depth.set(0);
        vm.set_engine(Engine::Interpreter);
        assert!(run(&vm).is_none());
    }

    #[test]
    fn captured_cell_can_form_a_collectable_cycle_after_compilation() {
        let mut vm = Interpreter::default();
        let fun = function(
            &mut vm,
            r#"
fn make()->any {
    let scale:any=2
    let callback=|x:int| x*scale
    assert(callback(3)==6)
    scale=callback
    callback
}
make()
"#,
        );
        assert!(fun.leaf.get().unwrap().is_some());
        let weak = Rc::downgrade(&fun);
        drop(fun);
        vm.collect_garbage();
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn dynamic_imports_wildcard_fallbacks_and_missing_names_are_not_lexical_slots() {
        let mut vm = Interpreter::default();
        vm.set_module_paths(Default::default());
        vm.set_foreign_module_loader(|_| Ok(Value::Int(5)));
        let wildcard = Env::new(None);
        wildcard.define("scale", Value::Int(2), true, None).unwrap();
        vm.session.env.0.borrow_mut().wildcard = Some(wildcard);
        let imported = function(&mut vm, "use factor; |x:int| x*factor");
        let early = function(&mut vm, "|x:int| x*scale");
        let missing = function(&mut vm, "|x:int| x*later");
        let local = function(&mut vm, "let scale=7; let later=9; |x:int| x*scale");
        let args = CallArgs::positional([Value::Int(3)]);
        for f in [&imported, &early, &missing] {
            assert!(vm.session.try_scalar_leaf(f, None, &args).is_none());
        }
        assert!(matches!(
            vm.session.try_scalar_leaf(&local, None, &args),
            Some(Ok(Value::Int(21)))
        ));
        for (fun, expected) in [(early, 6), (imported, 15)] {
            let value = vm.call_value(Value::Function(fun), args.clone()).unwrap();
            assert!(matches!(value, Value::Int(n) if n == expected));
        }
        let err = vm.call_value(Value::Function(missing), args).unwrap_err();
        assert!(err.contains("unknown variable later"), "{err}");
    }

    #[test]
    fn map_and_filter_keep_distinct_frames_and_retry_overloads_on_the_same_row() {
        let text = r#"
let cut=99.0
fn stream(cut:float)->any {
    let rows=[0.0,1.0,1.5,2.5]
    map(|x| (x-cut)*(x-cut), filter(|x| x>cut,rows))
}
let low=stream(0.5)
let high=stream(1.0)
assert(next(high)==0.25)
assert(collect(low)==[0.25,1.0,4.0])
assert(next(high)==2.25)
let threshold=0
let cutoff=&threshold
let bias=1
class Factor {}
impl Mul<int,int> for Factor {
    fn mul(other:int)->int { bias+=10; other*4 }
}
let scale:any=2
let rows=map(|x:int| scale*x+bias,filter(|x| x>threshold,[1,2,3,4,5]))
let alias=rows
assert(next(alias)==3)
*cutoff=2
scale=Factor()
assert(next(rows)==23)
*cutoff=4
scale=0.5
assert(next(alias)==13.5)
assert(bias==11 && rows.next()==None)
"#;
        let ast = u_syntax::parse("map.u", text).unwrap();
        let info = u_types::analyze(&ast, "map.u", text, &[], &HashMap::new());
        assert!(info.errors.is_empty(), "{:?}", info.errors);
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            vm.set_expression_types(HashMap::from([("map.u".into(), info.expr_types.clone())]));
            vm.run(&ast, "map.u", text).unwrap();
        }
    }

    #[test]
    fn dynamic_lambdas_fall_back_per_call_and_preserve_live_bindings() {
        let text = r#"
let scale = 2
let f = |x| x+x
let old = map(f, [1, "u", 3])
assert(next(old) == 2)
f = |x| x*scale
let current = map(f, [2, 3])
assert(next(current) == 4)
scale = 3
assert(next(current) == 9)
assert(next(old) == "uu" && next(old) == 6)
let visits = 0
let kept = filter(|x:int| { visits++; x > 0 }, [-1, 2, 0, 3])
assert(sum(kept) == 5 && visits == 4)
"#;
        let ast = u_syntax::parse("map.u", text).unwrap();
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            vm.run(&ast, "map.u", text).unwrap();
        }
    }

    #[test]
    fn lambda_overflow_preserves_expression_and_pull_sites_and_consumes_one_row() {
        for expression in ["x + 1", "x + delta"] {
            let text = format!(
                "let delta=1; let rows=map(|x| {expression},[1,9223372036854775807,3]); next(rows); next(rows)"
            );
            let ast = u_syntax::parse("map.u", &text).unwrap();
            for engine in [Engine::Interpreter, Engine::Auto] {
                let mut vm = Interpreter::default();
                vm.set_engine(engine);
                let error = vm.run(&ast, "map.u", &text).unwrap_err();
                assert_eq!(error.message, "integer overflow");
                assert_eq!(error.span.offset(), text.find(expression).unwrap());
                assert_eq!(error.trace[0].span.offset(), text.rfind("next").unwrap());
                let retry = "next(rows)";
                let ast = u_syntax::parse("retry.u", retry).unwrap();
                assert!(matches!(vm.run(&ast, "retry.u", retry), Ok(Value::Int(4))));
            }
        }
    }

    #[test]
    fn a_method_with_a_capture_cannot_be_inlined_as_a_receiver_only_plan() {
        let mut vm = Interpreter::default();
        let text = "let k=2; class Scale { let k=3; fn f(x:int=1)->int: self.k*x+k }; Scale().f";
        let ast = u_syntax::parse("cache.u", text).unwrap();
        let Value::BoundMethod(object, f, _) = vm.run(&ast, "cache.u", text).unwrap() else {
            panic!()
        };
        assert!(Leaf::method(&vm.session, &f).is_none());
        let run = || {
            vm.session
                .try_scalar_leaf(&f, Some(&object), &CallArgs::default())
        };
        assert!(matches!(run(), Some(Ok(Value::Int(5)))));
        f.env.binding("k").unwrap().borrow_mut().value = Value::Int(4);
        assert!(matches!(run(), Some(Ok(Value::Int(7)))));
    }

    #[test]
    fn method_plan_reads_a_live_field_and_applies_literal_defaults() {
        let mut vm = Interpreter::default();
        let text = "class Scale {let k=3; fn scale(n:float=2, *, b:float=1)->float: n*self.k+b+self.k}\nScale().scale";
        let ast = u_syntax::parse("cache.u", text).unwrap();
        let Value::BoundMethod(object, f, _) = vm.run(&ast, "cache.u", text).unwrap() else {
            panic!()
        };
        let run = |args: &CallArgs| vm.session.try_scalar_leaf(&f, Some(&object), args);
        assert!(matches!(
            run(&CallArgs::default()),
            Some(Ok(Value::Float(10.0)))
        ));
        let leaf = f.leaf.get().unwrap().as_ref().unwrap();
        assert!(matches!(&*leaf.reads, [Live::Field(name)] if &**name == "k"));
        assert!(Leaf::projection_signature(&vm.session, &f).is_none());
        assert!(Leaf::arithmetic(&vm.session, &f).is_none());
        let mut args = CallArgs::default();
        args.named.insert("b".into(), Value::Int(4));
        object.borrow().fields["k"].borrow_mut().value = Value::Int(5);
        assert!(matches!(run(&args), Some(Ok(Value::Float(19.0)))));
        assert!(vm.session.try_scalar_leaf(&f, None, &args).is_none());
        assert!(run(&CallArgs::positional([Value::Int(1), Value::Int(2)])).is_none());
        args.named.insert("a".into(), Value::Int(1));
        assert!(run(&args).is_none());
        assert!(run(&CallArgs::positional([Value::Bool(true)])).is_none());
        object.borrow().fields["k"].borrow_mut().value = Value::Str("x".into());
        assert!(run(&CallArgs::default()).is_none());
    }
}
