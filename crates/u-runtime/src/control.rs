//! Lexical loop transfers, unpacking and context-manager unwinding.
//! All of these use the same pull-based iteration as the rest of U.
use super::*;
use std::collections::VecDeque;
use u_syntax::{BindingPattern, ComprehensionClause};

struct Pending<'a> {
    name: &'a str,
    span: &'a Span,
    value: Value,
    annotation: Option<Hint>,
}

// A host cursor may reuse the same native array or dictionary on its
// next pull. Snapshot value containers while keeping object and & identities.
fn unpacked_item(mut item: Value, source: &Source, span: &Span) -> Outcome<Value> {
    source.at(span, item.check_depth())?;
    item.detach();
    Ok(item)
}

/// Storage private to a single loop and parent scope. Drop an observed
/// frame normally. Otherwise clear it *before* the next pull can call U.
#[derive(Default)]
pub(super) struct Row {
    spare: Option<Env>,
    types: inferred::RowTypes,
}

impl Row {
    pub(super) fn bind(
        &mut self,
        session: &Session,
        parent: &Frame,
        pattern: &BindingPattern,
        input: Value,
    ) -> Outcome<Frame> {
        if let Some(env) = self.spare.take() {
            env.0.borrow_mut().parent = Some(parent.env.clone());
            let step = parent.child_in(env);
            session.fill_pattern(pattern, input, BindingMode::Reuse(&mut self.types), &step)?;
            Ok(step)
        } else {
            let step = parent.child();
            session.bind_pattern(pattern, input, false, &step)?;
            Ok(step)
        }
    }

    pub(super) fn release(&mut self, mut step: Frame) {
        if step.env.clear_row() {
            self.spare = Some(step.env);
        }
    }
}

enum BindingMode<'a> {
    Define { constant: bool },
    Reuse(&'a mut inferred::RowTypes),
}

impl BindingMode<'_> {
    fn hint(
        &mut self,
        session: &Session,
        frame: &Frame,
        span: &Span,
        index: usize,
        input: &Value,
    ) -> Option<Hint> {
        match self {
            Self::Define { .. } => session.binding_type(&frame.source, span, input),
            Self::Reuse(types) => types.hint(session, &frame.source, span, index, input),
        }
    }
}

impl Pending<'_> {
    fn publish(self, frame: &Frame, mode: &BindingMode<'_>) -> Outcome<()> {
        match mode {
            BindingMode::Define { constant } => frame.source.at(
                self.span,
                frame
                    .env
                    .define(self.name, self.value, *constant, self.annotation),
            ),
            BindingMode::Reuse(_) => {
                // This exact pattern already succeeded in this scope.
                // No U code runs while a cell is borrowed.
                let scope = frame.env.0.borrow();
                let mut cell = scope.bindings[self.name].borrow_mut();
                cell.value = self.value;
                cell.annotation = self.annotation;
                Ok(())
            }
        }
    }
}

impl Session {
    pub(super) fn loop_body(&self, body: &Expr, frame: &Frame) -> Outcome<bool> {
        match self.eval(body, frame) {
            Ok(_) | Err(Signal::Continue(_)) => Ok(true),
            Err(Signal::Break(_)) => Ok(false),
            Err(other) => Err(other),
        }
    }

    /// Resolve and validate the whole pattern before publishing any names.
    /// Fixed-width tuples consume at most N + 1 values. A rest pattern
    /// drains the iterable before descending into its nested patterns.
    pub(super) fn bind_pattern(
        &self,
        pattern: &BindingPattern,
        input: Value,
        constant: bool,
        frame: &Frame,
    ) -> Outcome<()> {
        self.fill_pattern(pattern, input, BindingMode::Define { constant }, frame)
    }

    fn fill_pattern(
        &self,
        pattern: &BindingPattern,
        input: Value,
        mut mode: BindingMode<'_>,
        frame: &Frame,
    ) -> Outcome<()> {
        if let BindingPattern::Name(name, span) = pattern {
            let annotation = mode.hint(self, frame, span, 0, &input);
            let value = frame
                .source
                .at(span, self.narrow(annotation.as_ref(), input))?;
            return Pending {
                name,
                span,
                value,
                annotation,
            }
            .publish(frame, &mode);
        }
        if let BindingPattern::Rest { span, .. } = pattern {
            return Err(frame
                .source
                .error(span, "rest binding requires a tuple pattern"));
        }
        let mut pending = Vec::new();
        self.unpack(pattern, input, frame, Some(&mut mode), &mut pending)?;
        if matches!(mode, BindingMode::Define { .. }) {
            // Reentrant pulls and narrowing can publish names in the same
            // scope. Recheck the full set before the first definition.
            let mut names = HashSet::with_capacity(pending.len());
            for item in &pending {
                frame.ensure_new(item.name, item.span)?;
                if !names.insert(item.name) {
                    return Err(frame
                        .source
                        .error(item.span, format!("duplicate binding `{}`", item.name)));
                }
            }
        }
        for item in pending {
            item.publish(frame, &mode)?;
        }
        Ok(())
    }

    /// Use the same shape and pull rules as a declaration, but keep the
    /// original lexical cells and their contracts. No write occurs until all
    /// callbacks and every fallible check have finished.
    pub(super) fn assign_pattern(
        &self,
        pattern: &BindingPattern,
        input: Value,
        frame: &Frame,
    ) -> Outcome<()> {
        let source = &frame.source;
        let mut pending = Vec::new();
        self.unpack(pattern, input, frame, None, &mut pending)?;
        let mut cells = Vec::with_capacity(pending.len());
        let mut seen = HashSet::with_capacity(pending.len());
        for item in &mut pending {
            let cell = frame.env.binding(item.name).ok_or_else(|| {
                source.error(item.span, format!("unknown variable {}", item.name))
            })?;
            if !seen.insert(Rc::as_ptr(&cell)) {
                return Err(source.error(item.span, "duplicate assignment target"));
            }
            {
                let target = cell.try_borrow().map_err(|_| {
                    source.error(item.span, "assignment target is already borrowed")
                })?;
                if target.constant {
                    return Err(source.error(item.span, "cannot reassign constant"));
                }
                item.annotation = target.annotation.clone();
            }
            cells.push(cell);
        }
        for item in &mut pending {
            let value = std::mem::replace(&mut item.value, Value::Unit);
            item.value = source.at(item.span, self.narrow(item.annotation.as_ref(), value))?;
        }
        // Tracking can run a collection. Finish it before taking any
        // mutable borrows, just like the host calls during narrowing.
        for cell in &cells {
            self.heap.track(cell);
        }
        let mut targets = Vec::with_capacity(cells.len());
        for (cell, item) in cells.iter().zip(&pending) {
            let target = cell
                .try_borrow_mut()
                .map_err(|_| source.error(item.span, "assignment target is already borrowed"))?;
            let same_contract = match (&target.annotation, &item.annotation) {
                (Some(current), Some(prior)) => current.unchanged(prior),
                (None, None) => true,
                _ => false,
            };
            if target.constant || !same_contract {
                return Err(source.error(item.span, "assignment target changed during unpacking"));
            }
            targets.push(target);
        }
        // Swapping retains every old value until after all target borrows
        // have ended. Foreign finalizers can call back into U.
        for (target, item) in targets.iter_mut().zip(&mut pending) {
            std::mem::swap(&mut target.value, &mut item.value);
        }
        drop(targets);
        Ok(())
    }

    fn unpack<'a>(
        &self,
        pattern: &'a BindingPattern,
        mut input: Value,
        frame: &Frame,
        mut mode: Option<&mut BindingMode<'_>>,
        pending: &mut Vec<Pending<'a>>,
    ) -> Outcome<()> {
        let source = &frame.source;
        match pattern {
            BindingPattern::Name(name, span)
            | BindingPattern::Rest {
                name,
                name_span: span,
                ..
            } => {
                if name != "_" {
                    if matches!(mode, Some(BindingMode::Define { .. })) {
                        frame.ensure_new(name, span)?;
                    }
                    let annotation =
                        mode.and_then(|mode| mode.hint(self, frame, span, pending.len(), &input));
                    let value = source.at(span, self.narrow(annotation.as_ref(), input))?;
                    pending.push(Pending {
                        name,
                        span,
                        value,
                        annotation,
                    });
                }
            }
            BindingPattern::Tuple(parts, span) => {
                let _depth = self.enter(source, span)?;
                // Raw context-manager and cursor results can come from a
                // host. Check before recursively snapshotting containers.
                source.at(span, input.check_depth())?;
                if matches!(input, Value::Tuple(_)) {
                    input.detach();
                }
                let n = parts.len();
                let values = if let Some(index) = parts
                    .iter()
                    .position(|p| matches!(p, BindingPattern::Rest { .. }))
                {
                    self.rest_values(input, parts, index, source, span)?
                } else {
                    self.exact_values(input, n, source, span)?
                };
                for (part, value) in parts.iter().zip(values) {
                    self.unpack(part, value, frame, mode.as_deref_mut(), pending)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn exact_values(
        &self,
        input: Value,
        n: usize,
        source: &Source,
        span: &Span,
    ) -> Outcome<Vec<Value>> {
        let values = match input {
            Value::Tuple(values) => values,
            Value::Array(a) => {
                let len = a.borrow().len();
                if len != n {
                    return Err(
                        source.error(span, format!("expected {n} values to unpack, found {len}"))
                    );
                }
                snapshot_items(a)
            }
            other => {
                let iter = self.iterate(other, source, span)?;
                let mut values = Vec::with_capacity(n);
                while values.len() < n {
                    let Some(value) = self.pull(&iter, source, span)? else {
                        break;
                    };
                    values.push(unpacked_item(value, source, span)?);
                }
                if values.len() == n && self.pull(&iter, source, span)?.is_some() {
                    return Err(
                        source.error(span, format!("too many values to unpack, expected {n}"))
                    );
                }
                values
            }
        };
        if values.len() != n {
            return Err(source.error(
                span,
                format!("expected {n} values to unpack, found {}", values.len()),
            ));
        }
        Ok(values)
    }

    fn rest_values(
        &self,
        input: Value,
        parts: &[BindingPattern],
        index: usize,
        source: &Source,
        span: &Span,
    ) -> Outcome<Vec<Value>> {
        const REST_LIMIT: usize = 1_000_000;
        let BindingPattern::Rest {
            name, span: rest, ..
        } = &parts[index]
        else {
            unreachable!()
        };
        let discard = name == "_";
        let required = parts.len() - 1;
        let suffix = required - index;
        let mut items = match input {
            Value::Tuple(items) => items,
            Value::Array(array) => snapshot_items(array),
            other => {
                let iter = self.iterate(other, source, span)?;
                let mut values = Vec::with_capacity(parts.len());
                if discard {
                    // Preserve only the head and a sliding tail. Still drain
                    // through next(), including failures and side effects.
                    let mut tail = VecDeque::with_capacity(suffix);
                    while let Some(item) = self.pull(&iter, source, span)? {
                        if values.len() < index {
                            values.push(unpacked_item(item, source, span)?);
                        } else if suffix != 0 {
                            if tail.len() == suffix {
                                tail.pop_front();
                            }
                            tail.push_back(unpacked_item(item, source, span)?);
                        }
                    }
                    values.extend(tail);
                } else {
                    while let Some(item) = self.pull(&iter, source, span)? {
                        if values.len().saturating_sub(required) >= REST_LIMIT {
                            return Err(
                                source.error(rest, "rest binding exceeds one million values")
                            );
                        }
                        values.push(unpacked_item(item, source, span)?);
                    }
                }
                values
            }
        };
        if items.len() < required {
            return Err(source.error(
                span,
                format!(
                    "expected at least {required} values to unpack, found {}",
                    items.len()
                ),
            ));
        }
        // Move the ends and donate the existing vector to the middle array.
        let mut values = Vec::with_capacity(parts.len());
        values.extend(items.drain(..index));
        values.push(Value::Unit);
        values.extend(items.drain(items.len() - suffix..));
        if !discard {
            let array = Value::Array(Rc::new(RefCell::new(items)));
            source.at(rest, array.check_depth())?;
            values[index] = array;
        }
        Ok(values)
    }

    pub(super) fn comprehension(
        &self,
        kind: &u_syntax::ComprehensionKind,
        element: &Expr,
        clauses: &[ComprehensionClause],
        frame: &Frame,
    ) -> Outcome<Value> {
        use u_syntax::ComprehensionKind;
        let first = clauses.first().expect("a comprehension has a for clause");
        let source = &frame.source;
        let build = || {
            let outer = self.comprehension_iter(first, frame)?;
            if matches!(kind, ComprehensionKind::Generator) {
                // Like a closure, the suspended expression captures the visible
                // cells. Only the outermost iterable is opened eagerly.
                let stream = GeneratorIterator {
                    element: element.clone(),
                    clauses: clauses.to_vec(),
                    levels: vec![(frame.capture(), outer)],
                    row: Row::default(),
                    projection: bytecode::Projection::compile(self, frame, clauses, element),
                };
                let cursor = Rc::new(RefCell::new(NativeIterator::Generator(Box::new(stream))));
                self.heap.track(&cursor);
                return Ok(Value::Iterator(cursor));
            }
            let mut levels = vec![(frame.clone(), outer)];
            let mut row = Row::default();
            if let ComprehensionKind::Dict(k) = kind {
                let mut items = IndexMap::new();
                let mut insert = |scope: &Frame| {
                    let index = source.at(&k.span, key(&self.eval(k, scope)?))?;
                    items.insert(index, self.eval(element, scope)?);
                    Ok(Value::Unit)
                };
                while self
                    .comprehension_next(clauses, &mut levels, &mut row, None, &mut insert)?
                    .is_some()
                {}
                Ok(Value::Dict(Rc::new(RefCell::new(items))))
            } else {
                let mut items = Vec::new();
                let plan = bytecode::Projection::compile(self, frame, clauses, element);
                while let Some(value) = self.comprehension_next(
                    clauses,
                    &mut levels,
                    &mut row,
                    plan.as_deref(),
                    |scope| self.eval(element, scope),
                )? {
                    items.push(value);
                }
                Ok(Value::Array(Rc::new(RefCell::new(items))))
            }
        };
        build().map_err(|error: Signal| match error {
            Signal::Return(..) if !matches!(kind, ComprehensionKind::Generator) => error,
            _ => error.boundary(source),
        })
    }

    pub(super) fn next_generated(&self, stream: &mut GeneratorIterator) -> Outcome<Option<Value>> {
        let Some((outer, _)) = stream.levels.first() else {
            return Ok(None);
        };
        let source = outer.source.clone();
        self.comprehension_next(
            &stream.clauses,
            &mut stream.levels,
            &mut stream.row,
            stream.projection.as_deref(),
            |scope| self.eval(&stream.element, scope),
        )
        .map_err(|error| error.boundary(&source))
    }

    fn comprehension_iter(&self, clause: &ComprehensionClause, frame: &Frame) -> Outcome<Value> {
        self.iterate(
            self.receiver(&clause.iterable, frame)?,
            &frame.source,
            &clause.iterable.span,
        )
    }

    // Shared depth-first traversal for arrays, dictionaries and generators.
    // Open inner inputs only after all preceding filters have accepted a row.
    fn comprehension_next(
        &self,
        clauses: &[ComprehensionClause],
        levels: &mut Vec<(Frame, Value)>,
        row: &mut Row,
        projection: Option<&bytecode::Projection>,
        mut evaluate: impl FnMut(&Frame) -> Outcome<Value>,
    ) -> Outcome<Option<Value>> {
        'rows: while let Some((frame, iter)) = levels.last() {
            let clause = &clauses[levels.len() - 1];
            let Some(item) = self.pull(iter, &frame.source, &clause.iterable.span)? else {
                // On every depth change the next row has a different
                // binding pattern or parent. Discard any old scope first.
                *row = Row::default();
                levels.pop();
                continue;
            };
            if let Some(mapped) = projection.and_then(|plan| plan.evaluate(self, &item)) {
                if mapped.is_some() {
                    return Ok(mapped);
                }
                continue;
            }
            let step = row.bind(self, frame, &clause.binding, item)?;
            for filter in &clause.filters {
                if !self.condition(filter, &step)? {
                    row.release(step);
                    continue 'rows;
                }
            }
            let Some(next) = clauses.get(levels.len()) else {
                let value = evaluate(&step)?;
                row.release(step);
                return Ok(Some(value));
            };
            let iter = self.comprehension_iter(next, &step)?;
            levels.push((step, iter));
        }
        Ok(None)
    }

    pub(super) fn managed(
        &self,
        manager: &Expr,
        binding: Option<&BindingPattern>,
        body: &Expr,
        frame: &Frame,
    ) -> Outcome<Value> {
        let source = &frame.source;
        let span = &manager.span;
        let Value::Foreign(object) = self.eval(manager, frame)? else {
            return Err(source.error(span, "with requires a foreign context manager"));
        };
        use foreign::ContextEntry;
        let entered = source.at(
            span,
            object.enter_context_for_block(binding.map(|_| &self.context)),
        )?;
        // Keep exit outside the fallible body. Even a failed binding must
        // close a successfully entered manager. Control flow is not an error.
        let outcome = (|| {
            let scope = frame.child();
            if let Some(pattern) = binding {
                let value = match entered {
                    ContextEntry::Entered(value) => value,
                    ContextEntry::BindingError(error) => return Err(source.error(span, error)),
                };
                self.bind_pattern(pattern, value, false, &scope)?;
            }
            self.eval(body, &scope).map(|_| Value::Unit)
        })();
        let error = match &outcome {
            Err(Signal::Error(reason)) => Some(reason.message.as_str()),
            _ => None,
        };
        match object.exit_context(error) {
            Ok(true) if error.is_some() => Ok(Value::Unit),
            Ok(_) => outcome,
            Err(message) => {
                let failure = source.error(span, message);
                if let Err(Signal::Error(reason)) = outcome {
                    return Err(failure.via(
                        source,
                        &body.span,
                        format!("while handling: {}", reason.message),
                    ));
                }
                Err(failure)
            }
        }
    }
}
