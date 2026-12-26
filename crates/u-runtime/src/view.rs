//! Fixed-size array projections. Keep one owner and one structural watch,
//! never a second set of values that has to be synchronized with the source.
//! A projection over a projection always points straight to the original slots.
use super::*;

#[derive(Clone)]
pub(super) enum ViewSource {
    Array(Array),
    Values(Dict),
    Items(Dict),
}

#[derive(Clone)]
enum Order {
    Linear { len: usize, backwards: bool },
    Indices(Vec<usize>),
}

impl Order {
    fn len(&self) -> usize {
        match self {
            Self::Linear { len, .. } => *len,
            Self::Indices(order) => order.len(),
        }
    }

    fn position(&self, i: usize) -> usize {
        match self {
            Self::Linear {
                len,
                backwards: true,
            } => len - 1 - i,
            Self::Linear { .. } => i,
            Self::Indices(order) => order[i],
        }
    }

    fn reverse(&mut self) {
        match self {
            Self::Linear { backwards, .. } => *backwards = !*backwards,
            Self::Indices(order) => order.reverse(),
        }
    }
}

#[derive(Clone)]
pub struct ArrayView {
    // Each Value owns a separate strong reference, so the collector sees
    // exactly one incoming edge per view even for captured bound methods.
    pub(super) source: ViewSource,
    order: Rc<RefCell<Order>>,
    valid: Rc<Cell<bool>>,
}

const INVALIDATED: &str = "array view invalidated by a structural collection edit";
pub(super) const FIXED: &str = "cannot resize a fixed-length array view; use a copy instead";

impl ArrayView {
    pub(super) fn new(source: ViewSource, slots: &Slots) -> Self {
        let (id, len) = match &source {
            ViewSource::Array(a) => (Rc::as_ptr(a) as usize, a.borrow().len()),
            ViewSource::Values(d) | ViewSource::Items(d) => {
                (Rc::as_ptr(d) as usize, d.borrow().len())
            }
        };
        Self {
            source,
            order: Rc::new(RefCell::new(Order::Linear {
                len,
                backwards: false,
            })),
            valid: slots.watch_prefix(id, len),
        }
    }

    pub(super) fn owner_len(&self) -> usize {
        match &self.source {
            ViewSource::Array(a) => a.borrow().len(),
            ViewSource::Values(d) | ViewSource::Items(d) => d.borrow().len(),
        }
    }

    pub(super) fn check(&self) -> Result<(), String> {
        if self.valid.get() && self.len() <= self.owner_len() {
            Ok(())
        } else {
            Err(INVALIDATED.into())
        }
    }

    pub(super) fn id(&self) -> usize {
        Rc::as_ptr(&self.order) as usize
    }

    pub(super) fn len(&self) -> usize {
        self.order.borrow().len()
    }

    pub(super) fn with_positions<R>(&self, f: impl FnOnce(&dyn Fn(usize) -> usize) -> R) -> R {
        let order = self.order.borrow();
        f(&|i| order.position(i))
    }

    pub(super) fn position(&self, i: usize) -> Result<usize, String> {
        self.check()?;
        let order = self.order.borrow();
        if i >= order.len() {
            return Err("array index out of bounds".into());
        }
        Ok(order.position(i))
    }

    pub(super) fn get(&self, i: usize) -> Result<Value, String> {
        let pos = self.position(i)?;
        match &self.source {
            ViewSource::Array(a) => a
                .borrow()
                .get(pos)
                .cloned()
                .ok_or_else(|| INVALIDATED.into()),
            ViewSource::Values(d) | ViewSource::Items(d) => {
                let items = d.borrow();
                let (key, value) = items.get_index(pos).ok_or(INVALIDATED)?;
                Ok(self.entry(key, value))
            }
        }
    }

    fn entry(&self, key: &Key, value: &Value) -> Value {
        match self.source {
            ViewSource::Items(_) => Value::Tuple(vec![value_for_key(key), value.clone()]),
            _ => value.clone(),
        }
    }

    /// Read the current slots in view order. No borrow is held while a
    /// consumer converts the values or calls back into U.
    pub fn snapshot(&self) -> Result<Vec<Value>, String> {
        self.check()?;
        let order = self.order.borrow();
        let len = order.len();
        let indices = (0..len).map(|i| order.position(i));
        match &self.source {
            ViewSource::Array(a) => {
                let items = a.borrow();
                if items.len() < len {
                    return Err(INVALIDATED.into());
                }
                Ok(indices.map(|i| items[i].clone()).collect())
            }
            ViewSource::Values(d) | ViewSource::Items(d) => {
                let items = d.borrow();
                if items.len() < len {
                    return Err(INVALIDATED.into());
                }
                Ok(indices
                    .map(|i| {
                        let (k, v) = items.get_index(i).expect("checked view position");
                        self.entry(k, v)
                    })
                    .collect())
            }
        }
    }

    pub(super) fn materialize(&self) -> Result<Value, String> {
        Ok(Value::Array(Rc::new(RefCell::new(self.snapshot()?))))
    }

    pub(super) fn reversed(mut self) -> Self {
        Rc::make_mut(&mut self.order).get_mut().reverse();
        self
    }

    pub(super) fn reverse(&self, slots: &Slots) {
        if self.len() > 1 {
            slots.replaced(&self.order);
            self.order.borrow_mut().reverse();
        }
    }

    fn with_order(&self, order: Order) -> Self {
        Self {
            order: Rc::new(RefCell::new(order)),
            source: self.source.clone(),
            valid: self.valid.clone(),
        }
    }

    pub(super) fn watch_sort(&self, slots: &Slots) -> [Rc<Cell<bool>>; 2] {
        let source = match &self.source {
            ViewSource::Array(a) => slots.watch_order(a),
            ViewSource::Values(d) | ViewSource::Items(d) => slots.watch_order(d),
        };
        [source, slots.watch_order(&self.order)]
    }

    // Resolve the permutation only once, including for chained projections.
    pub(super) fn reorder(&self, mut indices: Vec<usize>, slots: &Slots, inplace: bool) -> Value {
        {
            let original = self.order.borrow();
            for pos in &mut indices {
                *pos = original.position(*pos);
            }
        }
        if inplace {
            if indices.len() > 1 {
                slots.replaced(&self.order);
                *self.order.borrow_mut() = Order::Indices(indices);
            }
            Value::Unit
        } else {
            Value::View(self.with_order(Order::Indices(indices)))
        }
    }
}
