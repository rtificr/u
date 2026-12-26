//! Native scalar inputs and flat rows can be mapped and filtered without
//! materializing a lexical scope. The cursor owns iteration and effects.
//! Failed guards and arithmetic resume evaluation on the same input row.
use super::*;
use run::pure::REGISTERS;
use std::rc::Weak;
use u_syntax::ComprehensionClause;

mod expression;
mod lookup;
mod method;
mod range;
mod strings;
use expression::RowExpr;
use method::{Callee, Method};

// Only numeric rows may be probed by a reducer before a pull. Other
// plans always run after the ordinary iterator has committed one item.
pub(crate) struct Projection(Transform);

enum Transform {
    Numeric(Numeric),
    Strings(strings::Strings),
    Lookup(lookup::Lookup),
}

#[inline]
fn active(session: &Session, revision: &Rc<()>) -> bool {
    let config = session.config.borrow();
    config.engine == Engine::Auto && Rc::ptr_eq(revision, &config.inferred_revision)
}

struct Numeric {
    revision: Rc<()>,
    tuple: bool,
    params: Vec<Guard>,
    // The enclosing frame owns these cells. Never root a generator cycle
    // or freeze a scale, threshold or other mutable capture at creation.
    captures: Vec<Capture>,
    filters: Vec<RowExpr>,
    element: Output,
}

enum Output {
    Scalar(RowExpr),
    Row { fields: Vec<RowExpr>, tuple: bool },
}

// Split only a top-level result. Empty tuples remain unit, and nested
// containers or effectful fields decline the entire plan.
fn row_fields(expr: &Expr) -> Option<&[Expr]> {
    match &expr.kind {
        ExprKind::Array(items) | ExprKind::Tuple(items) if !items.is_empty() => Some(items),
        _ => None,
    }
}

enum Capture {
    Value(Weak<RefCell<Binding>>),
    Element(Weak<RefCell<Binding>>, usize),
}

impl Capture {
    /// Re-read the lexical cell and use ordinary signed indexing on each
    /// pull. No container borrow or element value survives across rows.
    fn read(&self, row: &[Value]) -> Option<Scalar> {
        match self {
            Self::Value(cell) => {
                let cell = cell.upgrade()?;
                Scalar::from_value(&cell.try_borrow().ok()?.value)
            }
            Self::Element(cell, slot) => {
                let Value::Int(index) = *row.get(*slot)? else {
                    return None;
                };
                let scalar = |items: &[Value]| {
                    Scalar::from_value(items.get(place::index(index, items.len())?)?)
                };
                let cell = cell.upgrade()?;
                match &cell.try_borrow().ok()?.value {
                    Value::Array(items) => scalar(&items.try_borrow().ok()?),
                    Value::Tuple(items) => scalar(items),
                    _ => None,
                }
            }
        }
    }
}

// Only allow expressions with no scope changes or callbacks. The ordinary
// compiler still performs instruction selection and enforces register bounds.
fn inputs<'a>(
    expr: &'a Expr,
    names: &mut Vec<&'a str>,
    indexed: &mut Vec<&'a Expr>,
    helpers: &mut Vec<Callee<'a>>,
    depth: usize,
) -> Option<()> {
    if depth > NESTING_LIMIT {
        return None;
    }
    match &expr.kind {
        ExprKind::Name(name) => {
            if !names.contains(&name.as_str()) {
                if names.len() + indexed.len() == REGISTERS {
                    return None;
                }
                names.push(name);
            }
        }
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) => (),
        ExprKind::Tuple(items) if items.is_empty() => (),
        ExprKind::Index { .. } if names.len() + indexed.len() < REGISTERS => indexed.push(expr),
        ExprKind::Call { callee, args } => {
            let callee = Callee::parse(callee)?;
            if !helpers.contains(&callee) {
                if helpers.len() >= REGISTERS {
                    return None;
                }
                helpers.push(callee);
            }
            for arg in args {
                inputs(&arg.value, names, indexed, helpers, depth + 1)?;
            }
        }
        ExprKind::Unary { expr, .. } => inputs(expr, names, indexed, helpers, depth + 1)?,
        ExprKind::Binary { left, right, .. } => {
            inputs(left, names, indexed, helpers, depth + 1)?;
            inputs(right, names, indexed, helpers, depth + 1)?;
        }
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            inputs(condition, names, indexed, helpers, depth + 1)?;
            inputs(then_branch, names, indexed, helpers, depth + 1)?;
            if let Some(other) = else_branch {
                inputs(other, names, indexed, helpers, depth + 1)?;
            }
        }
        ExprKind::Block(items) => {
            let [Stmt::Expr(value)] = items.as_slice() else {
                return None;
            };
            inputs(value, names, indexed, helpers, depth + 1)?;
        }
        ExprKind::ComparisonChain { first, rest } if rest.len() <= expression::MAX_BRANCHES => {
            inputs(first, names, indexed, helpers, depth + 1)?;
            for (op, next) in rest {
                comparison(op)?;
                inputs(next, names, indexed, helpers, depth + 1)?;
            }
        }
        _ => return None,
    }
    Some(())
}

impl Projection {
    pub(crate) fn compile(
        session: &Session,
        frame: &Frame,
        clauses: &[ComprehensionClause],
        element: &Expr,
    ) -> Option<Box<Self>> {
        let [clause] = clauses else { return None };
        if session.config.borrow().engine != Engine::Auto {
            return None;
        }
        let plan = if let Some(plan) =
            Numeric::build(session, frame, &clause.binding, &clause.filters, element)
        {
            Transform::Numeric(plan)
        } else if let Some(plan) = strings::Strings::compile(session, frame, clause, element) {
            Transform::Strings(plan)
        } else {
            Transform::Lookup(lookup::Lookup::compile(session, frame, clause, element)?)
        };
        Some(Box::new(Self(plan)))
    }

    #[inline]
    pub(crate) fn scalar(&self, session: &Session, inputs: &[Value]) -> Option<Option<Scalar>> {
        let Transform::Numeric(plan) = &self.0 else {
            return None;
        };
        plan.scalar(session, inputs)
    }

    #[inline]
    pub(crate) fn evaluate(&self, session: &Session, item: &Value) -> Option<Option<Value>> {
        match &self.0 {
            Transform::Numeric(plan) => plan.evaluate(session, item),
            Transform::Strings(plan) => plan.evaluate(session, item),
            Transform::Lookup(plan) => plan.evaluate(session, item).map(Some),
        }
    }
}

impl Numeric {
    fn build(
        session: &Session,
        frame: &Frame,
        binding: &BindingPattern,
        predicates: &[Expr],
        element: &Expr,
    ) -> Option<Self> {
        if session.config.borrow().engine != Engine::Auto {
            return None;
        }
        let (tuple, fields) = match binding {
            BindingPattern::Name(..) => (false, std::slice::from_ref(binding)),
            BindingPattern::Tuple(items, _) if items.len() <= REGISTERS => (true, items.as_slice()),
            _ => return None,
        };
        let mut names = Vec::with_capacity(fields.len());
        let mut params = Vec::with_capacity(fields.len());
        for field in fields {
            let BindingPattern::Name(name, span) = field else {
                return None;
            };
            if name == "_" {
                return None;
            }
            names.push(name.as_str());
            let ty = session.inferred(&frame.source, span).unwrap_or(Type::Any);
            params.push(Guard::for_type(&ty)?);
        }
        let mut indexed = Vec::new();
        let mut callees = Vec::new();
        let row = row_fields(element);
        if row.is_some_and(|fields| fields.len() > REGISTERS) {
            return None;
        }
        let depth = if row.is_some() { 2 } else { 1 };
        for field in row.unwrap_or(std::slice::from_ref(element)) {
            inputs(field, &mut names, &mut indexed, &mut callees, depth)?;
        }
        for filter in predicates {
            inputs(filter, &mut names, &mut indexed, &mut callees, 1)?;
        }
        // Only immutable lexical functions are stable across pulls. Methods
        // require a fresh identity check on every call. Neither may resolve
        // to a same-named outer cell shadowed by this row.
        let mut helpers = Vec::with_capacity(callees.len());
        let mut methods = Vec::new();
        for callee in callees {
            if names.contains(&callee.binding) {
                return None;
            }
            let cell = frame.env.binding(callee.binding)?;
            let binding = cell.try_borrow().ok()?;
            if let (None, Value::Function(fun)) = (callee.member, &binding.value) {
                if !binding.constant {
                    return None;
                }
                helpers.push((callee.binding, fun.clone()));
            } else {
                methods.push(Method::prepare(session, callee, &cell, &binding.value)?);
            }
        }
        let mut captures = Vec::new();
        for name in &names[fields.len()..] {
            let cell = frame.env.binding(name)?;
            captures.push(Capture::Value(Rc::downgrade(&cell)));
            params.push(Guard::Any);
        }
        let bound = &names[..fields.len()];
        for expr in &indexed {
            let ExprKind::Index { target, index } = &expr.kind else {
                return None;
            };
            let (ExprKind::Name(container), ExprKind::Name(index)) = (&target.kind, &index.kind)
            else {
                return None;
            };
            let slot = bound.iter().position(|name| *name == index)?;
            if bound.contains(&container.as_str())
                || !matches!(params[slot], Guard::Int | Guard::Any)
            {
                return None;
            }
            let cell = frame.env.binding(container)?;
            captures.push(Capture::Element(Rc::downgrade(&cell), slot));
            params.push(Guard::Any);
        }
        let compiler = expression::Compiler {
            session,
            frame,
            names: &names,
            indexed: &indexed,
            helpers: &helpers,
            methods: &methods,
        };
        let mut branches = expression::MAX_BRANCHES;
        let mut compile = |expr| compiler.compile(expr, &mut branches);
        let element = if let Some(items) = row {
            Output::Row {
                fields: items.iter().map(&mut compile).collect::<Option<_>>()?,
                tuple: matches!(element.kind, ExprKind::Tuple(_)),
            }
        } else {
            Output::Scalar(compile(element)?)
        };
        let filters = predicates.iter().map(compile).collect::<Option<Vec<_>>>()?;
        Some(Self {
            revision: session.config.borrow().inferred_revision.clone(),
            tuple,
            captures,
            params,
            filters,
            element,
        })
    }

    /// Only primitive inputs, or flat rows entirely composed of them, can
    /// succeed. A reducer can discard such an input without invoking user code.
    #[inline]
    fn scalar(&self, session: &Session, inputs: &[Value]) -> Option<Option<Scalar>> {
        let Output::Scalar(expr) = &self.element else {
            return None;
        };
        let mut registers = [Scalar::Unit; REGISTERS];
        if !self.accepts(session, inputs, &mut registers)? {
            return Some(None);
        }
        Some(Some(expr.run(
            self.params.len(),
            &mut registers,
            session.depth.get(),
        )?))
    }

    /// None defers to ordinary evaluation. Some(None) skips exactly one row.
    /// No source is pulled or source-level callback invoked by this code.
    #[inline]
    fn evaluate(&self, session: &Session, item: &Value) -> Option<Option<Value>> {
        let inputs = std::slice::from_ref(item);
        let Output::Row { fields, tuple } = &self.element else {
            return Some(self.scalar(session, inputs)?.map(Scalar::value));
        };
        let mut registers = [Scalar::Unit; REGISTERS];
        if !self.accepts(session, inputs, &mut registers)? {
            return Some(None);
        }
        let depth = session.depth.get();
        let params = self.params.len();
        // A literal occupies one level. Evaluate each independent field
        // in order and publish a fresh container only after every guard
        // succeeds. A partial result contains scalars and can be dropped.
        let mut values = Vec::with_capacity(fields.len());
        for field in fields {
            values.push(field.run(params, &mut registers, depth + 1)?.value());
        }
        Some(Some(if *tuple {
            Value::Tuple(values)
        } else {
            Value::Array(Rc::new(RefCell::new(values)))
        }))
    }

    #[inline]
    fn accepts(
        &self,
        session: &Session,
        inputs: &[Value],
        registers: &mut [Scalar; REGISTERS],
    ) -> Option<bool> {
        if !active(session, &self.revision) {
            return None;
        }
        let depth = session.depth.get();
        // A flat tuple pattern enters unpack once, then a typed field
        // can reserve two more levels for narrowing before any filter.
        if self.tuple && depth + 3 > NESTING_LIMIT {
            return None;
        }
        self.load(inputs, registers)?;
        for filter in &self.filters {
            match filter.run(self.params.len(), registers, depth)? {
                Scalar::Bool(true) => (),
                Scalar::Bool(false) => return Some(false),
                _ => return None,
            }
        }
        Some(true)
    }

    /// Read only flat native rows. Every field must be copied into a
    /// scalar register before the array borrow ends, even unused fields.
    #[inline]
    fn load(&self, inputs: &[Value], registers: &mut [Scalar; REGISTERS]) -> Option<()> {
        let row;
        // Ordinary pulls supply one whole value. A guarded zip may instead
        // supply two primitive fields on the stack, only for tuple patterns.
        let inputs = match inputs {
            [Value::Tuple(values)] if self.tuple => values.as_slice(),
            [Value::Array(values)] if self.tuple => {
                row = values.try_borrow().ok()?;
                row.as_slice()
            }
            [_, _] if self.tuple => inputs,
            [_] if !self.tuple => inputs,
            _ => return None,
        };
        if inputs.len() != self.params.len() - self.captures.len() {
            return None;
        }
        for (i, &guard) in self.params.iter().enumerate() {
            let value = if let Some(value) = inputs.get(i) {
                Scalar::from_value(value)?
            } else {
                self.captures.get(i - inputs.len())?.read(inputs)?
            };
            registers[i] = guard.accept(value)?;
        }
        Some(())
    }
}

enum Store {
    Scalar(Option<ScalarOp>),
    Append(&'static str),
}

/// A plain scalar store or native append in a for loop. Each pull is a
/// safepoint, so a reentrant iterator sees the previous store and may itself
/// change the target. Never cache a receiver allocation or its contract.
pub(crate) struct RowAssignment {
    target: CellRef,
    store: Store,
    rhs: Numeric,
    depth: usize,
}

impl RowAssignment {
    pub(crate) fn compile(
        session: &Session,
        frame: &Frame,
        binding: &BindingPattern,
        body: &Expr,
    ) -> Option<Box<Self>> {
        if session.config.borrow().engine != Engine::Auto {
            return None;
        }
        let (expr, depth) = if let ExprKind::Block(items) = &body.kind {
            let [Stmt::Expr(expr)] = items.as_slice() else {
                return None;
            };
            (expr, 2)
        } else {
            (body, 1)
        };
        let (target, store, value) = match &expr.kind {
            ExprKind::Assign { target, value } => (target, Store::Scalar(None), value.as_ref()),
            ExprKind::CompoundAssign { target, op, value } => (
                target,
                Store::Scalar(Some(ScalarOp::new(*op))),
                value.as_ref(),
            ),
            ExprKind::Call { callee, args } => {
                let (
                    ExprKind::Member {
                        target,
                        name,
                        qualified: false,
                    },
                    [arg],
                ) = (&callee.kind, args.as_slice())
                else {
                    return None;
                };
                if arg.name.is_some()
                    || arg.spread.is_some()
                    || !matches!(binding, BindingPattern::Name(..))
                {
                    return None;
                }
                let method = match name.as_str() {
                    "append" => "append",
                    "push" => "push",
                    _ => return None,
                };
                (target, Store::Append(method), &arg.value)
            }
            _ => return None,
        };
        let ExprKind::Name(name) = &target.kind else {
            return None;
        };
        // A scalar store cannot publish a container. Empty tuples are unit.
        if row_fields(value).is_some() {
            return None;
        }
        // A store into an iteration variable belongs to the row's scope,
        // never to a same-named outer cell. Nested patterns decline below.
        let fields = if let BindingPattern::Tuple(parts, _) = binding {
            parts.as_slice()
        } else {
            std::slice::from_ref(binding)
        };
        if fields
            .iter()
            .any(|field| matches!(field, BindingPattern::Name(n, _) if n==name))
        {
            return None;
        }
        let target = frame.env.binding(name)?;
        if let Store::Append(method) = store {
            let cell = target.try_borrow().ok()?;
            if cell.dynamic_import || !matches!(cell.value, Value::Array(_)) {
                return None;
            }
            // The native method table is immutable. Recheck the receiver's
            // actual kind at every store in case a pull rebinds the name.
            contract::method(&cell.value, method)?;
        }
        let rhs = Numeric::build(session, frame, binding, &[], value)?;
        if matches!(store, Store::Append(_)) && !rhs.captures.is_empty() {
            return None;
        }
        Some(Box::new(Self {
            target,
            store,
            rhs,
            depth,
        }))
    }

    /// Every failing guard precedes the single visible store. The interpreter
    /// can therefore run the original body on this row with its full spans.
    pub(crate) fn commit(&self, session: &Session, item: &Value) -> Option<()> {
        let Output::Scalar(expr) = &self.rhs.element else {
            return None;
        };
        let mut registers = [Scalar::Unit; REGISTERS];
        if !self
            .rhs
            .accepts(session, std::slice::from_ref(item), &mut registers)?
        {
            return None;
        }
        let right = expr.run(
            self.rhs.params.len(),
            &mut registers,
            session.depth.get() + self.depth,
        )?;
        let Store::Scalar(op) = self.store else {
            return self.append(session, right);
        };
        let mut cell = self.target.try_borrow_mut().ok()?;
        if cell.constant {
            return None;
        }
        let current = Scalar::from_value(&cell.value)?;
        let result = if let Some(op) = op {
            op.apply(current, right)?
        } else {
            right
        };
        let result = match &cell.annotation {
            Some(hint) => Guard::for_type(&hint.ty)?.accept(result)?,
            None => result,
        };
        // Neither the outgoing nor incoming scalar can own heap edges or
        // run a finalizer. Aliases keep pointing to the same lexical cell.
        cell.value = result.value();
        Some(())
    }

    fn append(&self, session: &Session, right: Scalar) -> Option<()> {
        // The pure projection cannot rebind the receiver or call a host.
        // Leave a pending collection to ordinary evaluation, where the row
        // and the receiver are both rooted if a finalizer reenters U.
        if session.heap.quiet_ticks() == 0 {
            return None;
        }
        let cell = self.target.try_borrow().ok()?;
        let Value::Array(array) = &cell.value else {
            return None;
        };
        if !session.types.flat_collection(&cell.value) {
            return None;
        }
        // Match simple_method's call depth and use the live allocation's
        // narrowing rules. A scalar cannot add a nested container.
        let _depth = session.reserve_depth(self.depth + 3).ok()?;
        let item = session.array_element(array, right.value()).ok()?;
        let mut items = array.try_borrow_mut().ok()?;
        session.heap.track(array);
        items.push(item);
        Some(())
    }
}

#[cfg(test)]
mod append_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn run(vm: &mut Interpreter, text: &str) -> Value {
        let program = u_syntax::parse("rows.u", text).unwrap();
        vm.run(&program, "rows.u", text).unwrap()
    }

    fn cursor(vm: &mut Interpreter, source: &str) -> Rc<RefCell<NativeIterator>> {
        let Value::Iterator(iter) = run(vm, source) else {
            panic!("expected a cursor");
        };
        iter
    }

    fn cursor_source(stream: &RefCell<NativeIterator>, engine: Engine) -> Rc<Source> {
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        assert_eq!(generator.projection.is_some(), engine == Engine::Auto);
        generator.levels[0].0.source.clone()
    }

    #[test]
    fn scalar_rows_use_live_captures_and_validate_before_skipping() {
        let mut vm = Interpreter::default();
        let stream = cursor(
            &mut vm,
            "let scale:any=3; (-x*scale+y for (x,y) in zip(range(10),range(2)) if x>0)",
        );
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        let plan = generator.projection.as_ref().expect("numeric row plan");
        let pair = |n| Value::Tuple(vec![Value::Int(n), Value::Int(1)]);
        let apply = |vm: &Interpreter, row| plan.evaluate(&vm.session, &row);
        assert!(matches!(apply(&vm, pair(0)), Some(None)));
        assert!(matches!(apply(&vm, pair(2)), Some(Some(Value::Int(-5)))));
        assert!(apply(&vm, Value::Tuple(vec![Value::Int(0)])).is_none());
        assert!(apply(&vm, pair(i64::MIN)).is_some_and(|v| v.is_none()));
        drop(state);
        run(&mut vm, "scale=1.5");
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        let plan = generator.projection.as_ref().unwrap();
        assert!(matches!(
            plan.evaluate(&vm.session, &pair(2)),
            Some(Some(Value::Float(-2.0)))
        ));
        vm.set_engine(Engine::Interpreter);
        assert!(plan.evaluate(&vm.session, &pair(2)).is_none());
        vm.set_engine(Engine::Auto);
        vm.set_expression_types(Default::default());
        assert!(plan.evaluate(&vm.session, &pair(2)).is_none());
    }

    #[test]
    fn array_rows_snapshot_only_exact_flat_inputs_and_release_borrows() {
        let mut vm = Interpreter::default();
        let stream = cursor(
            &mut vm,
            "let xs=[10,20]; let bias=3; (xs[i]+w+bias for (i,w) in [[1,2]] if i>=0)",
        );
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        let plan = generator.projection.as_ref().expect("array row plan");
        let storage = Rc::new(RefCell::new(vec![Value::Int(1), Value::Int(2)]));
        let row = Value::Array(storage.clone());
        let apply = || plan.evaluate(&vm.session, &row);
        assert!(matches!(apply(), Some(Some(Value::Int(25)))));
        {
            let mut values = storage.borrow_mut();
            assert!(apply().is_none());
            values[0] = Value::Int(-1);
        }
        assert!(matches!(apply(), Some(None)));
        storage.borrow_mut()[1] = Value::Str("reject before filter".into());
        assert!(apply().is_none());
        storage.borrow_mut().pop();
        assert!(apply().is_none());
        storage.borrow_mut().extend([Value::Int(1), Value::Int(2)]);
        assert!(apply().is_none());
        storage.borrow_mut().remove(0);
        assert!(matches!(apply(), Some(Some(Value::Int(25)))));
    }

    #[test]
    fn tuple_patterns_reserve_depth_for_narrowing_before_skipping_a_row() {
        for row in ["[1.5,2.5]", "(1.5,2.5)"] {
            for engine in [Engine::Interpreter, Engine::Auto] {
                let mut vm = Interpreter::default();
                vm.set_engine(engine);
                let text = format!("(x for (x,y) in [{row}] if false)");
                let stream = cursor(&mut vm, &text);
                let source = cursor_source(&stream, engine);
                // Advancing the generator costs one level. Two remain,
                // enough for the predicate but too few for the first float.
                let _outer = vm.session.reserve_depth(NESTING_LIMIT - 3).unwrap();
                let result = vm
                    .session
                    .advance_cursor(&stream, &source, &(0..text.len()));
                let Err(Signal::Error(error)) = result else {
                    panic!("expected a nesting error in {text}")
                };
                assert_eq!(error.message, "U evaluation nesting limit exceeded");
                assert_eq!(error.span.offset(), text.find("x,y").unwrap());
            }
        }
    }

    #[test]
    fn scalar_predicates_run_in_the_projection_and_skip_unreached_operands() {
        let mut vm = Interpreter::default();
        let stream = cursor(
            &mut vm,
            "fn twice(x:int)->int:2*x; (x==0 || 0<twice(x)<10 && 12/x>3 for x in range(9) if -1<x<7)",
        );
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        let plan = generator.projection.as_ref().expect("predicate row plan");
        let apply = |n| plan.evaluate(&vm.session, &Value::Int(n));
        assert!(matches!(apply(-1), Some(None)));
        assert!(matches!(apply(0), Some(Some(Value::Bool(true)))));
        assert!(matches!(apply(3), Some(Some(Value::Bool(true)))));
        assert!(matches!(apply(4), Some(Some(Value::Bool(false)))));
        assert!(matches!(apply(6), Some(Some(Value::Bool(false)))));
        assert!(matches!(apply(7), Some(None)));
        assert!(plan.evaluate(&vm.session, &Value::Bool(true)).is_none());
        vm.set_engine(Engine::Interpreter);
        assert!(plan.evaluate(&vm.session, &Value::Int(0)).is_none());
        vm.set_engine(Engine::Auto);
        vm.set_expression_types(Default::default());
        assert!(plan.evaluate(&vm.session, &Value::Int(0)).is_none());
    }

    #[test]
    fn chain_depth_is_checked_only_if_the_branch_is_reached() {
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let text = "(x==0 || 0<10/(x+1)<12 for x in range(2))";
            let stream = cursor(&mut vm, text);
            let source = cursor_source(&stream, engine);
            let _outer = vm.session.reserve_depth(NESTING_LIMIT - 4).unwrap();
            let pull = || {
                vm.session
                    .advance_cursor(&stream, &source, &(0..text.len()))
            };
            assert!(matches!(pull(), Ok(Some(Value::Bool(true)))));
            let Err(Signal::Error(error)) = pull() else {
                panic!("expected nesting limit on the division operand")
            };
            assert_eq!(error.message, "U evaluation nesting limit exceeded");
            assert_eq!(error.span.offset(), text.find("10").unwrap());
        }
    }

    #[test]
    fn projected_methods_guard_dispatch_and_reload_receiver_fields() {
        let mut vm = Interpreter::default();
        let stream = cursor(
            &mut vm,
            r#"
class Layer {let w:any=2; fn apply(x:float, /, *, bias:float=3)->float: self.w*x+bias}
class Derived: Layer {}
class Other {fn apply(x:float, /, *, bias:float=3)->float: x-bias}
let a:any=Layer()
let saved:any=a.apply
let g=(a.apply(x)+saved(x,bias:1) for x in range(10))
g
"#,
        );
        let apply = |vm: &Interpreter| {
            let state = stream.borrow();
            let NativeIterator::Generator(generator) = &*state else {
                panic!()
            };
            let plan = generator.projection.as_ref().expect("method row plan");
            plan.evaluate(&vm.session, &Value::Int(2))
        };
        assert!(matches!(apply(&vm), Some(Some(Value::Float(12.0)))));
        run(&mut vm, "a.w=5");
        assert!(matches!(apply(&vm), Some(Some(Value::Float(24.0)))));
        run(&mut vm, "a=Derived(); a.w=1");
        assert!(matches!(apply(&vm), Some(Some(Value::Float(16.0)))));
        run(&mut vm, "a.w=true");
        assert!(apply(&vm).is_none());
        run(&mut vm, "a=Other()");
        assert!(apply(&vm).is_none());
        run(&mut vm, "a=Layer(); saved=Other().apply");
        assert!(apply(&vm).is_none());
        run(&mut vm, "saved=a.apply");
        assert!(matches!(apply(&vm), Some(Some(Value::Float(12.0)))));
    }

    #[test]
    fn predicate_branches_are_bounded_across_result_and_filters() {
        for n in [expression::MAX_BRANCHES - 2, expression::MAX_BRANCHES - 1] {
            let tests = "x==0 || ".repeat(n);
            let text = format!("({tests}true for x in range(4) if 0<=x<3)");
            let stream = cursor(&mut Interpreter::default(), &text);
            let state = stream.borrow();
            let NativeIterator::Generator(generator) = &*state else {
                panic!()
            };
            assert_eq!(
                generator.projection.is_some(),
                n + 2 <= expression::MAX_BRANCHES
            );
        }
    }

    #[test]
    fn helper_arguments_results_and_filters_are_checked_in_registers() {
        let mut vm = Interpreter::default();
        let stream = cursor(
            &mut vm,
            "fn half(x:float)->float:x/2; fn keep(x:int)->bool:x>0; (half(half(x)) for x in range(6) if keep(x))",
        );
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        let plan = generator
            .projection
            .as_ref()
            .expect("pure helpers fit row plan");
        let apply = |row| plan.evaluate(&vm.session, &row);
        assert!(matches!(apply(Value::Int(-2)), Some(None)));
        assert!(matches!(
            apply(Value::Int(3)),
            Some(Some(Value::Float(0.75)))
        ));
        assert!(apply(Value::Float(3.0)).is_none());
        assert!(apply(Value::Bool(true)).is_none());
    }

    #[test]
    fn named_arguments_reach_arithmetic_and_conditional_plans() {
        let mut vm = Interpreter::default();
        let stream = cursor(
            &mut vm,
            r#"
fn translate(x:any, scale:any, bias:any)->any: x*scale+bias
fn curve(x:float, /, *, size:float, cutoff:int)->float: if x>cutoff: x/size else: x
fn keep(n:int, *, zero:bool)->bool: n!=0 || zero
(curve(translate(bias:2, x:x, scale:3), cutoff:5, size:4) for x in range(8) if keep(x, zero:false))
"#,
        );
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        let plan = generator.projection.as_ref().expect("permuted operands");
        let run = |value| plan.evaluate(&vm.session, &value);
        assert!(matches!(run(Value::Int(0)), Some(None)));
        assert!(matches!(run(Value::Int(1)), Some(Some(Value::Float(5.0)))));
        assert!(matches!(run(Value::Int(3)), Some(Some(Value::Float(2.75)))));
        assert!(run(Value::Str("opaque".into())).is_none());
    }

    #[test]
    fn conditional_helpers_share_inputs_but_keep_converted_arguments_private() {
        let mut vm = Interpreter::default();
        let stream = cursor(
            &mut vm,
            r#"
fn scale(x:float, weight:float)->float: if x==0:7 else:weight/x
fn keep(n:int)->bool: if n==0:true else:12/n>1
(((if n<0: -n else: scale(n,12)) + n) for n in range(9) if keep(n))
"#,
        );
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        let plan = generator.projection.as_ref().expect("conditional row plan");
        let apply = |n| plan.evaluate(&vm.session, &Value::Int(n));
        assert!(matches!(apply(-1), Some(None)));
        assert!(matches!(apply(0), Some(Some(Value::Float(7.0)))));
        assert!(matches!(apply(3), Some(Some(Value::Float(7.0)))));
        assert!(matches!(apply(8), Some(None)));
        assert!(plan.evaluate(&vm.session, &Value::Float(3.0)).is_none());
        vm.set_expression_types(Default::default());
        assert!(plan.evaluate(&vm.session, &Value::Int(3)).is_none());
    }

    #[test]
    fn only_the_selected_arm_charges_expression_block_and_call_depth() {
        for (text, remaining) in [
            ("((if n==0:7 else:12/(n+1)) for n in range(2))", 4),
            (
                "fn f(n:int)->int: if n==0:7 else:12/(n+1); (f(n) for n in range(2))",
                8,
            ),
            (
                "fn f(n:int)->int {if n==0 {return 7}; 12/((n+1)+1)}; (f(n) for n in range(2))",
                9,
            ),
        ] {
            for engine in [Engine::Interpreter, Engine::Auto] {
                let mut vm = Interpreter::default();
                vm.set_engine(engine);
                let stream = cursor(&mut vm, text);
                let source = cursor_source(&stream, engine);
                let _outer = vm.session.reserve_depth(NESTING_LIMIT - remaining).unwrap();
                let pull = || {
                    vm.session
                        .advance_cursor(&stream, &source, &(0..text.len()))
                };
                assert!(
                    matches!(pull(), Ok(Some(Value::Int(7)))),
                    "{engine:?}: {text}"
                );
                let Err(Signal::Error(error)) = pull() else {
                    panic!("expected nesting limit at the selected denominator: {text}")
                };
                assert_eq!(error.message, "U evaluation nesting limit exceeded");
                assert_eq!(
                    error.span.offset(),
                    text.find("n+1").unwrap(),
                    "{engine:?}: {text}"
                );
            }
        }
    }

    #[test]
    fn flat_outputs_are_fresh_per_pull_and_partial_failures_publish_nothing() {
        let mut vm = Interpreter::default();
        let stream = cursor(&mut vm, "([x,12/x] for x in range(4) if x>=0)");
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        let plan = generator.projection.as_ref().expect("array result plan");
        let row = |n| plan.evaluate(&vm.session, &Value::Int(n));
        assert!(matches!(row(-1), Some(None)));
        assert!(row(0).is_none());
        let Some(Some(Value::Array(first))) = row(2) else {
            panic!()
        };
        first.borrow_mut()[0] = Value::Int(100);
        let Some(Some(Value::Array(second))) = row(2) else {
            panic!()
        };
        assert!(!Rc::ptr_eq(&first, &second));
        assert!(matches!(
            &second.borrow()[..],
            [Value::Int(2), Value::Int(6)]
        ));
        vm.set_engine(Engine::Interpreter);
        assert!(plan.evaluate(&vm.session, &Value::Int(1)).is_none());
        vm.set_engine(Engine::Auto);
        vm.set_expression_types(Default::default());
        assert!(plan.evaluate(&vm.session, &Value::Int(1)).is_none());
    }

    #[test]
    fn result_fields_share_branch_and_input_budgets() {
        let eligible = |source: &str| {
            let stream = cursor(&mut Interpreter::default(), source);
            let state = stream.borrow();
            let NativeIterator::Generator(generator) = &*state else {
                panic!()
            };
            generator.projection.is_some()
        };
        assert!(eligible("((x,) for x in range(2))"));
        assert!(eligible("(() for x in range(2))"));
        for width in [REGISTERS, REGISTERS + 1] {
            let fields = vec!["x"; width].join(",");
            assert_eq!(
                eligible(&format!("([{fields}] for x in range(1))")),
                width == REGISTERS
            );
        }
        // The index consumes one input register in addition to its lookups.
        for width in [REGISTERS - 1, REGISTERS] {
            let fields = vec!["data[i]"; width].join(",");
            let source = format!("let data=[1]; ([{fields}] for i in range(1))");
            assert_eq!(eligible(&source), width < REGISTERS);
        }
        for n in [expression::MAX_BRANCHES - 2, expression::MAX_BRANCHES - 1] {
            let fields = vec!["x==0 || false"; n].join(",");
            let source = format!("(({fields}) for x in range(1) if 0<=x<3)");
            assert_eq!(eligible(&source), n + 2 <= expression::MAX_BRANCHES);
        }
        for n in [
            expression::MAX_BRANCHES / 2,
            expression::MAX_BRANCHES / 2 + 1,
        ] {
            let fields = vec!["f(x)"; n].join(",");
            let source =
                format!("fn f(x:int)->int: if x>0:x else:0; ([{fields}] for x in range(1))");
            assert_eq!(eligible(&source), 2 * n <= expression::MAX_BRANCHES);
        }
    }

    #[test]
    fn result_fields_include_the_literal_in_depth_checks() {
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let text = "([x,1+x] for x in range(2))";
            let stream = cursor(&mut vm, text);
            let source = cursor_source(&stream, engine);
            let _outer = vm.session.reserve_depth(NESTING_LIMIT - 3).unwrap();
            let Err(Signal::Error(error)) =
                vm.session
                    .advance_cursor(&stream, &source, &(0..text.len()))
            else {
                panic!("expected nesting limit on the second field")
            };
            assert_eq!(error.message, "U evaluation nesting limit exceeded");
            assert_eq!(error.span.offset(), text.find("1+x").unwrap());
        }
    }

    #[test]
    fn no_partial_pure_execution_on_unsupported_rows() {
        for source in [
            "([] for x in range(2))",
            "([[x], [x+1]] for x in range(2))",
            "let k=0; ((x, k++) for x in range(2))",
            "([x,y] for x in range(2) for y in range(2))",
            "(x.replace(x, \"b\") for x in [\"a\"])",
            "let k=0; (k++ for x in range(2))",
            "(x+y for x in range(3) for y in range(2))",
            "(x for (x,...tail) in [(1,2)])",
            "let ys=[0,1]; (x for x in range(4) if 0<=x in ys)",
            "fn shift(n:int)->int:n+1; let f=shift; (f(x) for x in range(4))",
            "fn shift(n:int)->int:n+1; (shift(0) for shift in [shift])",
            "fn shift(n:int)->int:n+1; (shift(missing:x) for x in range(4))",
            "fn shift(n:int, /)->int:n+1; (shift(n:x) for x in range(4))",
            "fn shift(*, n:int)->int:n+1; (shift(x) for x in range(4))",
            "fn pair(n:int, m:int)->int:n+m; (pair(x, n:0) for x in range(4))",
            "fn shift(n:int)->int:n+1; (shift(...[x]) for x in range(4))",
            "fn keep(x:int)->bool {print(x); true}; (x for x in range(3) if keep(x))",
            "fn f(n:int)->int: if n>0:n else:0; (f(0) for f in [f])",
            "fn f(n:int)->int: if n>0:n else:0; (f(missing:x) for x in range(4))",
            "fn f(n:int)->int: if n>0:n else:0; (f(...[x]) for x in range(4))",
            "fn f(n:int)->int {if n>0 {return n}; n++}; (f(x) for x in range(4))",
            "fn f(n:int)->int {if n>0 {n}; 7}; (f(x) for x in range(4))",
            "let scale=2; fn f(n:int)->int: if n>0:scale else:0; (f(x) for x in range(4))",
            "let n=0; ((if x>0:0 else:n++) for x in range(4))",
            "class A {fn apply(x:int)->int:x}; let a=A(); (a.apply(2) for a in [a])",
            "class A {let n=0; fn apply(x:int)->int:self.n++}; let a=A(); (a.apply(i) for i in range(3))",
            "class A {let n=0; fn apply(x:int=self.n++)->int:x}; let a=A(); (a.apply() for i in range(3))",
            "class A {fn apply(x:int=1)->int:x}; let a=A(); (a.apply(y:i) for i in range(3))",
            "class A {fn apply(x:int=1,/)->int:x}; let a=A(); (a.apply(x:i) for i in range(3))",
            "fn f(x:int=1,y:int=2)->int:x+y; (f(1,x:i) for i in range(3))",
        ] {
            let stream = cursor(&mut Interpreter::default(), source);
            let state = stream.borrow();
            let NativeIterator::Generator(generator) = &*state else {
                panic!()
            };
            assert!(generator.projection.is_none(), "{source}");
        }
    }

    #[test]
    fn captured_indexing_normalizes_signed_positions_then_checks_the_bounds() {
        for literal in ["[2, 5]", "(2, 5)"] {
            let mut vm = Interpreter::default();
            let stream = cursor(
                &mut vm,
                &format!("let xs={literal}; (xs[i] for i in range(2))"),
            );
            let state = stream.borrow();
            let NativeIterator::Generator(generator) = &*state else {
                panic!()
            };
            let plan = generator.projection.as_ref().expect("indexed row plan");
            let read = |n| plan.evaluate(&vm.session, &Value::Int(n));
            for index in [i64::MIN, -3, 2, 3, i64::MAX] {
                assert!(read(index).is_none(), "{literal} at {index}");
            }
            assert!(matches!(read(0), Some(Some(Value::Int(2)))));
            assert!(matches!(read(-2), Some(Some(Value::Int(2)))));
            assert!(matches!(read(-1), Some(Some(Value::Int(5)))));
            assert!(matches!(read(1), Some(Some(Value::Int(5)))));
        }
    }

    #[test]
    fn odd_rows_and_operator_failures_return_to_the_interpreter() {
        let mut vm = Interpreter::default();
        let stream = cursor(&mut vm, "(-x for x in range(2))");
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        let plan = generator.projection.as_ref().unwrap();
        for input in [
            Value::Int(i64::MIN),
            Value::Str("a".to_string()),
            Value::Bool(true),
        ] {
            assert!(plan.evaluate(&vm.session, &input).is_none());
        }
    }
    #[test]
    fn string_chains_guard_live_rows_depth_and_revision() {
        let mut vm = Interpreter::default();
        let text =
            r#"(s.strip().lower().replace(" ", "_") for s in ["A"] if s.strip().contains("A"))"#;
        let stream = cursor(&mut vm, text);
        let state = stream.borrow();
        let NativeIterator::Generator(generator) = &*state else {
            panic!()
        };
        let plan = generator.projection.as_ref().expect("string row plan");
        let item = Value::Str("  A B ".into());
        assert!(
            plan.scalar(&vm.session, std::slice::from_ref(&item))
                .is_none()
        );
        assert!(
            matches!(plan.evaluate(&vm.session, &item), Some(Some(Value::Str(label))) if label=="a_b")
        );
        assert!(matches!(
            plan.evaluate(&vm.session, &Value::Str("zzz".into())),
            Some(None)
        ));
        assert!(plan.evaluate(&vm.session, &Value::Int(9)).is_none());
        {
            let _depth = vm.session.reserve_depth(NESTING_LIMIT - 5).unwrap();
            assert!(plan.evaluate(&vm.session, &item).is_none());
        }
        vm.set_engine(Engine::Interpreter);
        assert!(plan.evaluate(&vm.session, &item).is_none());
        vm.set_engine(Engine::Auto);
        vm.set_expression_types(Default::default());
        assert!(plan.evaluate(&vm.session, &item).is_none());
    }

    #[test]
    fn string_plans_obey_the_shared_call_budget_and_literal_rules() {
        let eligible = |source: &str| {
            let stream = cursor(&mut Interpreter::default(), source);
            let state = stream.borrow();
            let NativeIterator::Generator(generator) = &*state else {
                panic!()
            };
            generator.projection.is_some()
        };
        for count in [1, expression::MAX_BRANCHES - 1, expression::MAX_BRANCHES] {
            let source = format!(
                r#"(s{} for s in ["a"] if s.startswith("a"))"#,
                ".upper()".repeat(count)
            );
            assert_eq!(eligible(&source), count < expression::MAX_BRANCHES);
        }
        for source in [
            r#"(s.replace(old: "a", new:"b") for s in ["a"])"#,
            r#"(s.replace(...["a","b"]) for s in ["a"])"#,
            r#"(s.contains(2) for s in ["a"])"#,
            r#"(s.upper("x") for s in ["a"])"#,
            r#"(s.strip() for s in ["a"] if s.lower())"#,
            r#"let other="A"; (other.upper() for s in ["a"])"#,
        ] {
            assert!(!eligible(source), "{source}");
        }
    }

    #[test]
    fn a_reducer_probe_cannot_insert_an_unconsumed_key() {
        let mut vm = Interpreter::default();
        let text = r#"let seen:dict<int,bool>={}; (seen.setdefault(k,true) for k in range(4))"#;
        let stream = cursor(&mut vm, text);
        let Value::Dict(seen) = vm.session.env.get("seen").unwrap() else {
            panic!()
        };
        {
            let state = stream.borrow();
            let NativeIterator::Generator(generator) = &*state else {
                panic!()
            };
            let plan = generator
                .projection
                .as_ref()
                .expect("native dictionary lookup");
            let ticks = vm.session.heap.quiet_ticks();
            assert!(plan.scalar(&vm.session, &[Value::Int(0)]).is_none());
            assert!(seen.borrow().is_empty());
            assert_eq!(vm.session.heap.quiet_ticks(), ticks);
        }
        let source = cursor_source(&stream, Engine::Auto);
        let value = vm
            .session
            .advance_cursor(&stream, &source, &(0..text.len()));
        assert!(matches!(value, Ok(Some(Value::Bool(true)))));
        assert_eq!(seen.borrow().len(), 1);
    }
}
