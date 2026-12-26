mod slice;

use super::*;
use std::rc::Weak;

/// A slot holds its container alive. Watches invalidate references only when
/// a structural edit would retarget them to a different element.
#[derive(Clone)]
pub enum Place {
    Checked(Box<CheckedPlace>),
    Cell(CellRef),
    Foreign(Rc<dyn ForeignValue>, String),
    ForeignItem(Rc<dyn ForeignValue>, Box<Value>),
    Array(Array, usize, Rc<Cell<bool>>),
    Dict(Dict, Key, Rc<Cell<bool>>),
    /// A writable (key, value) pair, with a fixed key.
    DictItem(Dict, Key, Rc<Cell<bool>>),
}

#[derive(Clone)]
pub struct CheckedPlace {
    pub(crate) target: Place,
    pub(crate) hint: Hint,
}

enum Slot {
    Index(usize),
    Key(Key),
}
type Watch = (Slot, Weak<Cell<bool>>);

#[derive(Default)]
struct Watches {
    slots: Vec<Watch>,
    // All operations started since the last replacement observe the same
    // mutation. A fresh watch after that edit must get a fresh flag.
    order: Weak<Cell<bool>>,
    sweep_at: usize,
}

impl Watches {
    fn replaced(&self) {
        if let Some(flag) = self.order.upgrade() {
            flag.set(false);
        }
    }

    fn live(&self) -> bool {
        self.order.strong_count() != 0
            || self.slots.iter().any(|(_, flag)| flag.strong_count() != 0)
    }
}

#[derive(Default)]
pub(super) struct Slots {
    table: RefCell<HashMap<usize, Watches>>,
    sweep_at: Cell<usize>,
}

impl Slots {
    // Amortize cleanup over new registrations. Scanning the entire table
    // or all references to one container on every borrow is quadratic.
    fn watches(&self, container: usize) -> std::cell::RefMut<'_, Watches> {
        let mut table = self.table.borrow_mut();
        if table.len() >= self.sweep_at.get().max(128) {
            table.retain(|_, watches| watches.live());
            let next = table.len().saturating_mul(2).max(128);
            self.sweep_at.set(next);
            if table.capacity() / 2 > next {
                table.shrink_to(next);
            }
        }
        std::cell::RefMut::map(table, |table| table.entry(container).or_default())
    }

    fn watch(&self, container: usize, slot: Slot) -> Rc<Cell<bool>> {
        let valid = Rc::new(Cell::new(true));
        let mut watches = self.watches(container);
        if watches.slots.len() >= watches.sweep_at.max(8) {
            watches.slots.retain(|(_, flag)| flag.strong_count() != 0);
            watches.sweep_at = watches.slots.len().saturating_mul(2);
        }
        watches.slots.push((slot, Rc::downgrade(&valid)));
        valid
    }

    fn invalidate(&self, container: usize, test: impl Fn(&Slot) -> bool) {
        let mut table = self.table.borrow_mut();
        if let Some(watches) = table.get_mut(&container) {
            watches.replaced();
            watches.slots.retain(|(slot, weak)| {
                let Some(valid) = weak.upgrade() else {
                    return false;
                };
                if test(slot) {
                    valid.set(false);
                    return false;
                }
                true
            });
            if watches.slots.is_empty() {
                table.remove(&container);
            } else {
                watches.sweep_at = watches.slots.len().saturating_mul(2);
            }
        }
    }
    pub(super) fn shift(&self, array: &Array, first: usize) {
        self.invalidate(
            Rc::as_ptr(array) as usize,
            |slot| matches!(slot, Slot::Index(n) if *n >= first),
        )
    }
    // A view captures every original slot exactly once. Only a shift at or
    // before its last captured slot can retarget one of those positions.
    pub(super) fn watch_prefix(&self, id: usize, len: usize) -> Rc<Cell<bool>> {
        match len.checked_sub(1) {
            Some(last) => self.watch(id, Slot::Index(last)),
            None => Rc::new(Cell::new(true)),
        }
    }
    // A key callback may replace a slot without structurally invalidating
    // references to it. A pending sort would overwrite that edit.
    pub(super) fn watch_order<T>(&self, array: &Rc<RefCell<T>>) -> Rc<Cell<bool>> {
        let mut watches = self.watches(Rc::as_ptr(array) as usize);
        if let Some(flag) = watches.order.upgrade()
            && flag.get()
        {
            return flag;
        }
        let flag = Rc::new(Cell::new(true));
        watches.order = Rc::downgrade(&flag);
        flag
    }
    pub(super) fn replaced<T>(&self, array: &Rc<RefCell<T>>) {
        if let Some(watches) = self.table.borrow().get(&(Rc::as_ptr(array) as usize)) {
            watches.replaced();
        }
    }
    pub(super) fn remove(&self, dict: &Dict, key: &Key, index: usize) {
        self.invalidate(Rc::as_ptr(dict) as usize, |slot| match slot {
            Slot::Key(k) => k == key,
            Slot::Index(last) => *last >= index,
        })
    }
    pub(super) fn clear<T>(&self, collection: &Rc<RefCell<T>>) {
        self.invalidate(Rc::as_ptr(collection) as usize, |_| true)
    }
    fn view_place(&self, view: &ArrayView, i: usize) -> Result<Place, String> {
        let pos = view.position(i)?;
        Ok(match &view.source {
            ViewSource::Array(a) => {
                let watch = self.watch(Rc::as_ptr(a) as usize, Slot::Index(pos));
                Place::Array(a.clone(), pos, watch)
            }
            ViewSource::Values(dict) | ViewSource::Items(dict) => {
                let k = dict
                    .borrow()
                    .get_index(pos)
                    .ok_or("missing dictionary key")?
                    .0
                    .clone();
                let watch = self.watch(Rc::as_ptr(dict) as usize, Slot::Key(k.clone()));
                if matches!(view.source, ViewSource::Items(_)) {
                    Place::DictItem(dict.clone(), k, watch)
                } else {
                    Place::Dict(dict.clone(), k, watch)
                }
            }
        })
    }
}

fn item_value(expected: &Key, pair: Value) -> Result<Value, String> {
    let Value::Tuple(mut items) = pair else {
        return Err("dictionary item assignment requires a (key, value) pair".into());
    };
    if items.len() != 2 || key(&items[0]).as_ref() != Ok(expected) {
        return Err("cannot change a dictionary key through an items view".into());
    }
    Ok(items.pop().expect("checked pair"))
}

/// Translate a subscript relative to the receiver at address-evaluation time.
/// The caller supplies the collection-specific out-of-bounds diagnostic.
pub(super) fn index(n: i64, len: usize) -> Option<usize> {
    let offset = if n < 0 {
        len as i128 + i128::from(n)
    } else {
        i128::from(n)
    };
    usize::try_from(offset).ok()
}

impl Place {
    pub(super) fn field(receiver: Value, name: &str) -> Result<Self, String> {
        match receiver {
            Value::Instance(instance) => instance
                .borrow()
                .fields
                .get(name)
                .cloned()
                .map(Self::Cell)
                .ok_or_else(|| "member is not a writable field".into()),
            Value::Module(module) => module
                .borrow()
                .get_export(name)
                .map(Self::Cell)
                .ok_or_else(|| format!("module does not export `{name}`")),
            Value::Foreign(object) => Ok(Self::Foreign(object, name.into())),
            _ => Err("member is not a writable field".into()),
        }
    }
    fn valid(&self) -> Result<(), String> {
        if let Self::Array(_, _, watch) | Self::Dict(_, _, watch) | Self::DictItem(_, _, watch) =
            self
            && !watch.get()
        {
            return Err("reference invalidated by a structural collection edit".into());
        }
        Ok(())
    }
    pub(super) fn base(&self) -> &Place {
        let mut place = self;
        while let Place::Checked(guard) = place {
            place = &guard.target;
        }
        place
    }
    pub(super) fn same_storage(&self, other: &Self) -> bool {
        match (self.base(), other.base()) {
            (Self::Cell(a), Self::Cell(b)) => Rc::ptr_eq(a, b),
            (Self::Array(a, i, valid), Self::Array(b, j, other)) => {
                Rc::ptr_eq(a, b) && i == j && valid.get() && other.get()
            }
            (Self::Dict(a, k, valid), Self::Dict(b, l, other))
            | (Self::DictItem(a, k, valid), Self::DictItem(b, l, other)) => {
                Rc::ptr_eq(a, b) && k == l && valid.get() && other.get()
            }
            (Self::Foreign(a, x), Self::Foreign(b, y)) => Rc::ptr_eq(a, b) && x == y,
            _ => false,
        }
    }
    pub(super) fn raw(&self, session: &Session) -> Result<Value, String> {
        self.valid()?;
        match self {
            Self::Checked(guard) if matches!(guard.target, Place::Foreign(..)) => {
                session.narrow(Some(&guard.hint), guard.target.raw(session)?)
            }
            Self::Checked(guard) => {
                session.reference_value(&guard.hint, guard.target.raw(session)?)
            }
            Self::Cell(cell) => Ok(cell.borrow().value.clone()),
            Self::Foreign(object, name) => object.get_member(name),
            Self::ForeignItem(object, index) => {
                object.get_item_with_context(*index.clone(), &session.context)
            }
            Self::Array(array, i, _) => array
                .borrow()
                .get(*i)
                .cloned()
                .ok_or_else(|| "array index out of bounds".into()),
            Self::Dict(dict, k, _) => dict
                .borrow()
                .get(k)
                .cloned()
                .ok_or_else(|| "missing dictionary key".into()),
            Self::DictItem(dict, k, _) => dict
                .borrow()
                .get(k)
                .map(|v| Value::Tuple(vec![value_for_key(k), v.clone()]))
                .ok_or_else(|| "missing dictionary key".into()),
        }
    }
    pub(super) fn set(&self, session: &Session, value: Value) -> Result<Value, String> {
        self.valid()?;
        if !matches!(self, Self::Array(..) | Self::Dict(..)) {
            value.check_depth()?;
        }
        let value = match self {
            Self::Checked(guard) => {
                let value = session.narrow(Some(&guard.hint), value)?;
                guard.target.set(session, value)?
            }
            Self::Cell(cell) => {
                if cell.borrow().constant {
                    return Err("cannot reassign constant".into());
                }
                let ty = cell.borrow().annotation.clone();
                let value = session.narrow(ty.as_ref(), value)?;
                // Match scalar bytecode and projected stores. Replacing
                // one plain scalar with another cannot add or release an
                // ownership edge. Check the old value after narrowing,
                // since conversion can itself reenter the interpreter.
                if ops::Scalar::from_value(&value).is_none()
                    || ops::Scalar::from_value(&cell.borrow().value).is_none()
                {
                    session.heap.track(cell);
                }
                let result = copy(&value);
                // Dropping the old value can run a foreign finalizer. Make
                // the new value visible and release the borrow first.
                let old = std::mem::replace(&mut cell.borrow_mut().value, value);
                drop(old);
                result
            }
            Self::Foreign(object, name) => {
                object.set_member_with_context(name, copy(&value), &session.context)?;
                value
            }
            Self::ForeignItem(object, index) => {
                object.set_item_with_context(*index.clone(), copy(&value), &session.context)?;
                value
            }
            Self::Array(array, i, _) => {
                let value =
                    collection::stored_item(array, value, |v| session.array_element(array, v))?;
                let result = copy(&value);
                session.heap.track(array);
                self.valid()?;
                session.slots.replaced(array);
                let old = std::mem::replace(
                    array
                        .borrow_mut()
                        .get_mut(*i)
                        .ok_or("array index out of bounds")?,
                    value,
                );
                drop(old);
                result
            }
            Self::Dict(dict, k, _) | Self::DictItem(dict, k, _) => {
                let pair = matches!(self, Self::DictItem(..));
                let value = if pair { item_value(k, value)? } else { value };
                let value =
                    collection::stored_item(dict, value, |v| session.dict_element(dict, v))?;
                let result = copy(&value);
                session.heap.track(dict);
                self.valid()?;
                session.slots.replaced(dict);
                let old = dict.borrow_mut().insert(k.clone(), value);
                drop(old);
                if pair {
                    Value::Tuple(vec![value_for_key(k), result])
                } else {
                    result
                }
            }
        };
        Ok(value)
    }
}

impl Session {
    pub(super) fn place(&self, e: &Expr, frame: &Frame) -> Outcome<Place> {
        let s = &frame.source;
        let _depth = self.enter(s, &e.span)?;
        let fail = |msg: &str| s.error(&e.span, msg);
        match &e.kind {
            ExprKind::Name(name) => frame
                .env
                .binding(name)
                .map(Place::Cell)
                .ok_or_else(|| s.error(&e.span, format!("unknown variable {name}"))),
            ExprKind::Unary {
                op: UnaryOp::Deref,
                expr,
            } => match self.eval(expr, frame)? {
                Value::Ref(place) => Ok(place),
                _ => Err(fail("cannot dereference a non-reference")),
            },
            ExprKind::Member {
                target,
                name,
                qualified: false,
            } => {
                let place = s.at(
                    &e.span,
                    Place::field(self.write_receiver(target, frame)?, name),
                )?;
                Ok(if matches!(place, Place::Foreign(..)) {
                    self.foreign_place(s, &e.span, place)
                } else {
                    place
                })
            }
            ExprKind::Index { target, index: sub } => {
                let receiver = self.write_receiver(target, frame)?;
                let key_value = self.eval(sub, frame)?;
                match receiver {
                    Value::View(view) => {
                        let n = s.at(
                            &sub.span,
                            key_value.integer_index("index must be an integer"),
                        )?;
                        let i = index(n, view.len())
                            .ok_or_else(|| s.error(&sub.span, "array index out of bounds"))?;
                        s.at(&sub.span, self.slots.view_place(&view, i))
                    }
                    Value::Array(a) => {
                        let n = s.at(
                            &sub.span,
                            key_value.integer_index("index must be an integer"),
                        )?;
                        let len = a.borrow().len();
                        let i = index(n, len)
                            .filter(|&i| i < len)
                            .ok_or_else(|| s.error(&sub.span, "array index out of bounds"))?;
                        let watch = self.slots.watch(Rc::as_ptr(&a) as usize, Slot::Index(i));
                        Ok(Place::Array(a, i, watch))
                    }
                    Value::Dict(d) => {
                        let k = s.at(&sub.span, self.dict_key(&d, key_value))?;
                        let watch = self
                            .slots
                            .watch(Rc::as_ptr(&d) as usize, Slot::Key(k.clone()));
                        Ok(Place::Dict(d, k, watch))
                    }
                    Value::Foreign(value) => Ok(Place::ForeignItem(value, Box::new(key_value))),
                    _ => Err(fail(
                        "index assignment requires an array, dictionary, or writable foreign value",
                    )),
                }
            }
            _ => Err(fail("expression is not a writable place")),
        }
    }

    /// Resolve a receiver exactly once and retain storage identity, including
    /// through instance fields, module exports and nested subscripts.
    pub(super) fn receiver(&self, expr: &Expr, frame: &Frame) -> Outcome<Value> {
        self.receiver_for(expr, frame, call::ResultUse::Receiver)
    }

    pub(super) fn receiver_for(
        &self,
        expr: &Expr,
        frame: &Frame,
        usage: call::ResultUse,
    ) -> Outcome<Value> {
        self.receiver_value(
            self.raw_receiver(expr, frame, usage)?,
            &frame.source,
            &expr.span,
        )
    }

    pub(super) fn receiver_value(&self, value: Value, s: &Source, span: &Span) -> Outcome<Value> {
        match value {
            Value::Ref(place) => s.at(span, place.raw(self)),
            other => Ok(other),
        }
    }

    /// Only consecutive attribute/item reads leading to a write retain
    /// foreign storage. A call or local binding is a normal value boundary.
    fn write_receiver(&self, expr: &Expr, frame: &Frame) -> Outcome<Value> {
        let s = &frame.source;
        let span = &expr.span;
        let value = match &expr.kind {
            ExprKind::Member {
                target,
                name,
                qualified: false,
            } => {
                let _depth = self.enter(s, span)?;
                let receiver = self.write_receiver(target, frame)?;
                if let Value::Foreign(object) = receiver {
                    let value = s.at(span, object.member_receiver(name, &self.context))?;
                    if matches!(value, Value::Foreign(_))
                        && matches!(
                            self.inferred(s, span),
                            Some(Type::Array(_) | Type::Dict(..) | Type::Tuple(_))
                        )
                    {
                        return Err(s.error(span, format!(
                            "cannot write through `{name}` declared as a native collection; use a raw host handle or assign the updated collection back"
                        )));
                    }
                    self.foreign_member(s, span, value)?
                } else {
                    self.member(receiver, name, s, span)?
                }
            }
            ExprKind::Index { target, index } => {
                let _depth = self.enter(s, span)?;
                let receiver = self.write_receiver(target, frame)?;
                if let Value::Foreign(object) = receiver {
                    let key = self.eval(index, frame)?;
                    s.at(&index.span, object.item_receiver(key, &self.context))?
                } else {
                    self.read_index_on(receiver, index, frame)?
                }
            }
            _ => self.raw_receiver(expr, frame, call::ResultUse::Receiver)?,
        };
        let value = self.receiver_value(value, s, span)?;
        self.check_collection_receiver(s, expr, &value)?;
        Ok(value)
    }

    pub(super) fn read_index(&self, target: &Expr, sub: &Expr, frame: &Frame) -> Outcome<Value> {
        let receiver = self.receiver(target, frame)?;
        if matches!(receiver, Value::Dict(_)) {
            self.check_collection_receiver(&frame.source, target, &receiver)?;
        }
        self.read_index_on(receiver, sub, frame)
    }

    fn read_index_on(&self, receiver: Value, sub: &Expr, frame: &Frame) -> Outcome<Value> {
        let k = self.eval(sub, frame)?;
        let s = &frame.source;
        let fail = |msg: &str| s.error(&sub.span, msg);
        if matches!(&k, Value::Slice { .. }) && !matches!(&receiver, Value::Foreign(_)) {
            return s.at(&sub.span, slice::read(receiver, k));
        }
        match receiver {
            Value::View(view) => {
                let n = s.at(&sub.span, k.integer_index("index must be an integer"))?;
                let i = index(n, view.len()).ok_or_else(|| fail("array index out of bounds"))?;
                s.at(&sub.span, view.get(i))
            }
            Value::Array(a) => {
                let n = s.at(&sub.span, k.integer_index("index must be an integer"))?;
                let items = a.borrow();
                index(n, items.len())
                    .and_then(|i| items.get(i))
                    .cloned()
                    .ok_or_else(|| fail("array index out of bounds"))
            }
            Value::Dict(d) => d
                .borrow()
                .get(&s.at(&sub.span, self.dict_key(&d, k))?)
                .cloned()
                .ok_or_else(|| fail("missing dictionary key")),
            Value::Tuple(items) => index(
                s.at(&sub.span, k.integer_index("index must be an integer"))?,
                items.len(),
            )
            .and_then(|i| items.get(i))
            .cloned()
            .ok_or_else(|| fail("tuple index out of bounds")),
            Value::Str(text) => {
                let n = s.at(&sub.span, k.integer_index("index must be an integer"))?;
                let ch = if n < 0 {
                    usize::try_from(n.unsigned_abs() - 1)
                        .ok()
                        .and_then(|i| text.chars().nth_back(i))
                } else {
                    usize::try_from(n).ok().and_then(|i| text.chars().nth(i))
                };
                ch.map(|ch| Value::Str(ch.into()))
                    .ok_or_else(|| fail("string index out of bounds"))
            }
            Value::Foreign(object) => {
                s.at(&sub.span, object.get_item_with_context(k, &self.context))
            }
            _ => Err(fail("value does not support indexing")),
        }
    }
}
