//! Trial deletion for cycles of U storage, environments and callables.
//!
//! Candidates are weak. At a safe point we temporarily hold one Rc to each
//! candidate and its descendants, subtract all internal edges, then mark from
//! remaining external owners (including host handles and active stack values).
//! Only unmarked mutable nodes are severed. Opaque foreign handles count as
//! external owners. Ordinary captured bindings stay strong. A recursive
//! declaration uses a weak link only for its own name.
use super::*;
use std::rc::Weak;

type Node = Rc<dyn Trace>;
type Visit<'a> = dyn FnMut(Node) + 'a;

pub(super) trait Trace {
    fn visit(&self, visit: &mut Visit<'_>);
    fn clear(&self) {}
}

#[derive(Default)]
pub(super) struct Heap {
    candidates: RefCell<HashMap<usize, Weak<dyn Trace>>>,
    ticks: Cell<usize>,
    collecting: Cell<bool>,
}

fn id(node: &Node) -> usize {
    Rc::as_ptr(node) as *const () as usize
}

impl Heap {
    const PERIOD: usize = 2048;

    /// Number of ordinary ticks that can run without a collection. A caller
    /// using this bound must account for all pulls and tracked writes.
    #[inline]
    pub(super) fn quiet_ticks(&self) -> usize {
        (Self::PERIOD - 1).saturating_sub(self.ticks.get())
    }

    pub(super) fn scalar_pass(&self) -> ScalarPass<'_> {
        ScalarPass {
            heap: self,
            all_live: false,
        }
    }

    /// A side-effect-free prefix may spend only the ticks strictly before
    /// the next collection. Report the exact cost of the consumed prefix.
    #[inline]
    pub(super) fn try_pure_pulls<T>(
        &self,
        pull: impl FnOnce(usize) -> Option<(T, usize)>,
    ) -> Option<T> {
        let ticks = self.ticks.get();
        let available = self.quiet_ticks();
        if available == 0 {
            return None;
        }
        let (result, used) = pull(available)?;
        debug_assert!(used <= available);
        debug_assert_eq!(self.ticks.get(), ticks);
        self.ticks.set(ticks + used);
        Some(result)
    }

    fn register<T: Trace + 'static>(&self, value: &Rc<T>) {
        let node: Node = value.clone();
        self.candidates
            .borrow_mut()
            .entry(id(&node))
            .or_insert_with(|| Rc::downgrade(&node));
    }

    pub(super) fn track<T: Trace + 'static>(&self, value: &Rc<T>) {
        self.register(value);
        self.safepoint();
    }

    // CopyGraph holds every allocation alive for this entire pass. Adding
    // weak candidates cannot change reachability, so reuse the same local
    // proof as a scalar pass. Still charge one tick per instance and run
    // pending finalizers at their usual poll. The iterator must be pure.
    pub(super) fn track_rooted<'a, T: Trace + 'static>(
        &self,
        roots: impl Iterator<Item = &'a Rc<T>>,
    ) {
        let mut pass = self.scalar_pass();
        for value in roots {
            self.register(value);
            pass.poll();
        }
    }

    pub(super) fn safepoint(&self) {
        self.ticks.set(self.ticks.get().saturating_add(1));
        if self.ticks.get() >= Self::PERIOD {
            self.collect();
        }
    }

    pub(super) fn collect(&self) {
        if self.collecting.replace(true) {
            return;
        }
        self.ticks.set(0);
        self.trace_candidates(true);
        self.candidates
            .borrow_mut()
            .retain(|_, weak| weak.strong_count() > 0);
        self.collecting.set(false);
    }

    // A read-only trial can certify that no cycle would be released.
    // Never clear a node or run its finalizer ahead of the scheduled poll.
    fn trace_candidates(&self, reclaim: bool) -> bool {
        let mut nodes = Vec::<Node>::new();
        let mut index = HashMap::new();
        self.candidates.borrow_mut().retain(|key, weak| {
            if let Some(node) = weak.upgrade() {
                index.insert(*key, nodes.len());
                nodes.push(node);
                true
            } else {
                false
            }
        });

        let mut edges = Vec::new();
        while edges.len() < nodes.len() {
            let from = nodes[edges.len()].clone();
            let mut outgoing = vec![];
            from.visit(&mut |child| {
                let to = *index.entry(id(&child)).or_insert_with(|| {
                    nodes.push(child);
                    nodes.len() - 1
                });
                outgoing.push(to);
            });
            edges.push(outgoing);
        }
        let mut counts = vec![1usize; nodes.len()];
        for to in edges.iter().flatten() {
            counts[*to] += 1;
        }
        let mut rooted = vec![false; nodes.len()];
        let mut queue = vec![];
        for (i, node) in nodes.iter().enumerate() {
            if Rc::strong_count(node) > counts[i] {
                queue.push(i);
            }
        }
        while let Some(i) = queue.pop() {
            if !std::mem::replace(&mut rooted[i], true) {
                queue.extend(edges[i].iter().copied());
            }
        }
        let all_live = rooted.iter().all(|live| *live);
        if reclaim && !all_live {
            for (node, live) in nodes.iter().zip(rooted) {
                if !live {
                    node.clear();
                }
            }
        }
        all_live
    }
}

/// Within one uninterrupted scalar reduction, consuming primitive rows
/// cannot make a cycle unreachable. A successful reachability check can
/// therefore be reused across those rows. This proof is local to the loop,
/// never stored on the heap or shared with ordinary calls.
pub(super) struct ScalarPass<'a> {
    heap: &'a Heap,
    all_live: bool,
}

impl ScalarPass<'_> {
    #[inline]
    pub(super) fn poll(&mut self) {
        // A single output can involve the outer pull, a zip and two inputs.
        // Check before borrowing any cursor, including the zip's children.
        // If a finalizer spent a full period during collection, an
        // overdue poll must reset the counter through the ordinary path.
        if !self.all_live
            && (Heap::PERIOD - 4..Heap::PERIOD).contains(&self.heap.ticks.get())
            && !self.heap.collecting.get()
        {
            self.all_live = self.heap.trace_candidates(false);
        }
        if self.all_live {
            self.charge(1);
        } else {
            self.heap.safepoint();
        }
    }

    #[inline]
    fn charge(&self, cost: usize) {
        self.heap
            .ticks
            .set((self.heap.ticks.get() + cost) % Heap::PERIOD);
    }

    /// A nested filter needs one pull for its own cursor and one per
    /// input row. Hold back the cursor tick until the first accepted row.
    /// A miss can then resume through the normal filter, which charges that
    /// tick itself. No pending collection can fall inside this reservation.
    #[inline]
    pub(super) fn filtered<T>(
        &self,
        peek: impl FnOnce() -> Option<Option<T>>,
    ) -> Option<Option<T>> {
        if !self.all_live && self.heap.quiet_ticks() < 2 {
            return None;
        }
        let result = peek()?;
        self.charge(1 + usize::from(result.is_some()));
        Some(result)
    }

    /// No ordinary pull, user code, or reference-bearing store may use
    /// this proof. On a miss, charge nothing and leave the row in place.
    #[inline]
    pub(super) fn probe<T>(&self, cost: usize, peek: impl FnOnce() -> Option<T>) -> Option<T> {
        if !self.all_live && cost > self.heap.quiet_ticks() {
            return None;
        }
        let result = peek()?;
        self.charge(cost);
        Some(result)
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        self.collect();
    }
}

impl Value {
    fn trace(&self, visit: &mut Visit<'_>) {
        match self {
            Self::Array(array) => visit(array.clone()),
            Self::View(view) => match &view.source {
                ViewSource::Array(a) => visit(a.clone()),
                ViewSource::Values(d) | ViewSource::Items(d) => visit(d.clone()),
            },
            Self::Dict(dict) => visit(dict.clone()),
            Self::Tuple(tuple) => tuple.iter().for_each(|item| item.trace(visit)),
            Self::Slice { start, stop, step } => {
                for value in [start, stop, step].into_iter().flatten() {
                    value.trace(visit);
                }
            }
            Self::Ref(place) => match place.base() {
                Place::Checked(_) => unreachable!("base storage"),
                Place::Cell(cell) => visit(cell.clone()),
                Place::Array(array, ..) => visit(array.clone()),
                Place::Dict(dict, ..) | Place::DictItem(dict, ..) => visit(dict.clone()),
                Place::ForeignItem(_, key) => key.trace(visit),
                Place::Foreign(..) => {}
            },
            Self::Function(function) => visit(function.clone()),
            Self::CheckedFunction(function) => visit(function.clone()),
            Self::Method(value, _) => value.trace(visit),
            Self::UnboundMethod(MethodOwner::Class(class), _) => visit(class.clone()),
            Self::UnboundMethod(..) => (),
            Self::BoundEnumMethod(value, function) => {
                value.trace(visit);
                visit(function.clone());
            }
            Self::Class(class) => visit(class.clone()),
            Self::Enum(owner) => visit(owner.clone()),
            Self::Instance(instance) => visit(instance.clone()),
            Self::BoundMethod(instance, function, class) => {
                visit(instance.clone());
                visit(function.clone());
                visit(class.clone());
            }
            Self::Super(instance, class) => {
                visit(instance.clone());
                visit(class.clone());
            }
            Self::Tag(_, fields, _, owner) => {
                if let Some(owner) = owner {
                    visit(owner.clone());
                }
                for value in fields {
                    value.trace(visit);
                }
            }
            Self::TagConstructor(_, _, _, owner) => visit(owner.clone()),
            Self::Iterator(iter) | Self::IteratorNext(iter) => visit(iter.clone()),
            Self::Module(module) => visit(module.clone()),
            Self::Int(_)
            | Self::Float(_)
            | Self::Str(_)
            | Self::Ellipsis
            | Self::Unit
            | Self::Bool(_)
            | Self::Native(_)
            | Self::Builtin(_)
            | Self::Foreign(_)
            | Self::Interface(_) => (),
        }
    }
}

// A mutable borrow by a host prevents tracing its descendants. Their
// unaccounted Rc references remain roots during this collection.
impl Trace for RefCell<Scope> {
    fn visit(&self, v: &mut Visit<'_>) {
        if let Ok(scope) = self.try_borrow() {
            if let Some(parent) = &scope.parent {
                v(parent.0.clone());
            }
            if let Some(table) = &scope.wildcard {
                v(table.0.clone());
            }
            if let Some(prefix) = scope.cached_prefix() {
                v(prefix.0.clone());
            }
            for value in scope.bindings.values() {
                v(value.clone());
            }
        }
    }
    fn clear(&self) {
        if let Ok(mut scope) = self.try_borrow_mut() {
            scope.forget_prefix();
            scope.bindings.clear();
            scope.wildcard = None;
            scope.parent = None;
        }
    }
}
impl Trace for RefCell<Binding> {
    fn visit(&self, v: &mut Visit<'_>) {
        if let Ok(b) = self.try_borrow() {
            b.value.trace(v);
        }
    }
    fn clear(&self) {
        if let Ok(mut b) = self.try_borrow_mut() {
            b.value = Value::Unit;
        }
    }
}
impl Trace for RefCell<Vec<Value>> {
    fn visit(&self, v: &mut Visit<'_>) {
        if let Ok(a) = self.try_borrow() {
            for x in a.iter() {
                x.trace(v);
            }
        }
    }
    fn clear(&self) {
        if let Ok(mut a) = self.try_borrow_mut() {
            a.clear();
        }
    }
}
impl Trace for RefCell<IndexMap<Key, Value>> {
    fn visit(&self, v: &mut Visit<'_>) {
        if let Ok(d) = self.try_borrow() {
            for x in d.values() {
                x.trace(v);
            }
        }
    }
    fn clear(&self) {
        if let Ok(mut d) = self.try_borrow_mut() {
            d.clear();
        }
    }
}
impl Trace for RefCell<Instance> {
    fn visit(&self, v: &mut Visit<'_>) {
        if let Ok(instance) = self.try_borrow() {
            v(instance.class.clone());
            for field in instance.fields.values() {
                v(field.clone());
            }
        }
    }
    fn clear(&self) {
        if let Ok(mut instance) = self.try_borrow_mut() {
            instance.fields.clear();
        }
    }
}
impl Trace for RefCell<module::Module> {
    fn visit(&self, v: &mut Visit<'_>) {
        if let Ok(m) = self.try_borrow() {
            for export in m.exports.values() {
                v(export.clone());
            }
        }
    }
    fn clear(&self) {
        if let Ok(mut m) = self.try_borrow_mut() {
            m.exports.clear();
        }
    }
}
impl Trace for RefCell<NativeIterator> {
    fn visit(&self, v: &mut Visit<'_>) {
        if let Ok(iter) = self.try_borrow() {
            match &*iter {
                NativeIterator::Values(items) | NativeIterator::BackValues(items) => {
                    for item in items.as_slice() {
                        item.trace(v);
                    }
                }
                NativeIterator::Checked(view) => match &view.source {
                    CheckedSource::Ready(source) => source.trace(v),
                    CheckedSource::Function(stream) => {
                        v(stream.function.clone());
                        for frame in &stream.frames {
                            v(frame.env.0.clone());
                        }
                        for cursor in stream.sources() {
                            cursor.trace(v);
                        }
                    }
                    CheckedSource::Pulling | CheckedSource::Exhausted => {}
                },
                NativeIterator::Generator(stream) => {
                    for (frame, cursor) in &stream.levels {
                        v(frame.env.0.clone());
                        cursor.trace(v);
                    }
                }
                NativeIterator::Map {
                    function, sources, ..
                } => {
                    function.trace(v);
                    for source in sources {
                        source.trace(v);
                    }
                }
                NativeIterator::Filter(pair)
                | NativeIterator::Until(pair)
                | NativeIterator::Zip(pair) => {
                    pair.0.trace(v);
                    pair.1.trace(v);
                }
                NativeIterator::ZipMany { sources, .. } => {
                    for source in sources {
                        source.trace(v);
                    }
                }
                NativeIterator::Enumerate(source, _) | NativeIterator::Batched { source, .. } => {
                    source.trace(v)
                }
                NativeIterator::Advancing => {}
                NativeIterator::Range(_)
                | NativeIterator::Stepped { .. }
                | NativeIterator::BackText(_)
                | NativeIterator::Text(..) => {}
            }
        }
    }
    fn clear(&self) {
        // A host cursor's destructor may call back into this iterator.
        // Release the mutable borrow before dropping any of its sources.
        if let Ok(mut iter) = self.try_borrow_mut() {
            let previous = std::mem::replace(&mut *iter, NativeIterator::Range(0..0));
            drop(iter);
            drop(previous);
        }
    }
}
impl Trace for CheckedFunction {
    fn visit(&self, v: &mut Visit<'_>) {
        self.inner.trace(v);
    }
}
impl Trace for Function {
    fn visit(&self, v: &mut Visit<'_>) {
        v(self.env.0.clone());
    }
}
impl Trace for Class {
    fn visit(&self, v: &mut Visit<'_>) {
        v(self.env.0.clone());
        if let Some(parent) = &self.parent {
            v(parent.clone());
        }
        for method in self.methods.borrow().values() {
            v(method.clone());
        }
    }
}
impl Trace for EnumType {
    fn visit(&self, v: &mut Visit<'_>) {
        v(self.env.0.clone());
        for method in self.methods.values() {
            v(method.clone());
        }
    }
}

// Releasing a long acyclic chain of U objects can also exhaust the host
// stack. A nested binding drop only enqueues its value. The outermost drop
// drains the queue on this owner thread with no borrow held across a drop.
thread_local! {
    static RELEASING: RefCell<Option<Vec<Value>>> = const {RefCell::new(None)};
}

impl Drop for Binding {
    fn drop(&mut self) {
        if matches!(
            self.value,
            Value::Unit
                | Value::Int(_)
                | Value::Float(_)
                | Value::Bool(_)
                | Value::Str(_)
                | Value::Native(_)
                | Value::Builtin(_)
        ) {
            return;
        }
        let _ = RELEASING.try_with(|queue| {
            let value = std::mem::replace(&mut self.value, Value::Unit);
            {
                let mut active = queue.borrow_mut();
                if let Some(values) = active.as_mut() {
                    values.push(value);
                    return;
                }
                *active = Some(Vec::new());
            }
            drop(value);
            loop {
                let next = queue.borrow_mut().as_mut().and_then(Vec::pop);
                let Some(value) = next else { break };
                drop(value);
            }
            *queue.borrow_mut() = None;
        });
    }
}

#[cfg(test)]
mod tests;
