//! Guard concrete U method identities at each row. A generator can outlive
//! its receiver, and both the binding and the receiver's fields may change.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Callee<'a> {
    pub(super) binding: &'a str,
    pub(super) member: Option<&'a str>,
}

impl<'a> Callee<'a> {
    pub(super) fn parse(expr: &'a Expr) -> Option<Self> {
        let (base, member) = match &expr.kind {
            ExprKind::Member {
                target,
                name,
                qualified: false,
            } => (target.as_ref(), Some(name.as_str())),
            _ => (expr, None),
        };
        let ExprKind::Name(binding) = &base.kind else {
            return None;
        };
        Some(Self { binding, member })
    }
}

// Resolve exactly one bound method or one member of a U instance. Never
// attempt to look up a property on a host object or invoke a user callback.
fn resolve<'a>(
    value: &'a Value,
    member: Option<&str>,
) -> Option<(&'a RefCell<Instance>, Rc<Function>)> {
    match (value, member) {
        (Value::BoundMethod(instance, fun, _), None) => Some((instance, fun.clone())),
        (Value::Instance(instance), Some(name)) => {
            let object = instance.try_borrow().ok()?;
            if object.fields.contains_key(name) {
                return None;
            }
            Some((instance, object.class.lookup(name)?.0))
        }
        _ => None,
    }
}

/// A temporary input to the expression compiler, dropped before the first row.
pub(super) struct Method<'a> {
    pub(super) callee: Callee<'a>,
    pub(super) fun: Rc<Function>,
    cell: Weak<RefCell<Binding>>,
}

impl<'a> Method<'a> {
    pub(super) fn prepare(
        session: &Session,
        callee: Callee<'a>,
        cell: &CellRef,
        value: &Value,
    ) -> Option<Self> {
        let (_, fun) = resolve(value, callee.member)?;
        Leaf::method(session, &fun)?;
        Some(Self {
            callee,
            fun,
            cell: Rc::downgrade(cell),
        })
    }

    pub(super) fn guard(&self) -> GuardedMethod {
        GuardedMethod {
            cell: self.cell.clone(),
            member: self.callee.member.map(str::to_owned),
            function: Rc::downgrade(&self.fun),
        }
    }
}

pub(super) struct GuardedMethod {
    cell: Weak<RefCell<Binding>>,
    member: Option<String>,
    function: Weak<Function>,
}

impl GuardedMethod {
    pub(super) fn run(&self, args: &[Scalar; REGISTERS], depth: usize) -> Option<Scalar> {
        let cell = self.cell.upgrade()?;
        let binding = cell.try_borrow().ok()?;
        let (receiver, fun) = resolve(&binding.value, self.member.as_deref())?;
        // A weak handle keeps this allocation's address reserved. The same
        // function may safely be called on a new or inherited instance.
        if self.function.as_ptr() != Rc::as_ptr(&fun) {
            return None;
        }
        fun.leaf
            .get()?
            .as_deref()?
            .run_method(receiver, args, depth)
    }
}
