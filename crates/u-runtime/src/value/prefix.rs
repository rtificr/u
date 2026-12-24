//! Share the cells already visible at a sequence of top-level declarations.
//! An immutable segment is an ordinary lexical scope, so the cycle collector
//! visits its edges once even when many functions retain the same prefix.
//! The live frame caches a prefix containing only cells it owns directly.
//! A traced strong edge prevents reusing a dying scope from a finalizer.
use super::*;

pub(super) enum Prefix {
    Active(History),
    Frozen(Memo),
}

#[derive(Default)]
pub(super) struct Memo(RefCell<HashMap<Box<str>, Link>>);
type Link = std::rc::Weak<RefCell<Binding>>;

impl Memo {
    // Only successful lookups through immutable lexical scopes enter
    // the table. Its size is bounded by the distinct visible names read.
    // The binding can change value. This never copies that value or keeps
    // any binding or host object alive after the defining segment dies.
    pub(super) fn get(&self, name: &str) -> Option<CellRef> {
        self.0.borrow().get(name).and_then(Link::upgrade)
    }

    pub(super) fn remember(&self, name: &str, binding: &CellRef) {
        self.0
            .borrow_mut()
            .insert(name.into(), Rc::downgrade(binding));
    }
}

pub(super) struct History {
    last: Env,
    count: usize,
    pub(super) added: Vec<String>,
}

impl Scope {
    pub(super) fn memo(&self) -> Option<&Memo> {
        match self.prefix.as_deref() {
            Some(Prefix::Frozen(memo)) => Some(memo),
            _ => None,
        }
    }

    pub(crate) fn cached_prefix(&self) -> Option<&Env> {
        match self.prefix.as_deref() {
            Some(Prefix::Active(history)) => Some(&history.last),
            _ => None,
        }
    }

    pub(crate) fn forget_prefix(&mut self) {
        self.prefix = None;
    }
}

impl Env {
    pub(super) fn capture_top_level(&self) -> Option<Self> {
        let mut scope = self.0.try_borrow_mut().ok()?;
        // No parent while installing the prelude itself. Local captures
        // and recursive cells still use full flattening.
        let prelude = scope.parent.clone()?;
        if !scope.parameters.is_empty() || !scope.recursive.is_empty() {
            return None;
        }

        let count = scope.bindings.len();
        let cache = match scope.prefix.as_deref() {
            Some(Prefix::Active(history)) if history.count + history.added.len() == count => {
                Some((history.last.clone(), &history.added))
            }
            _ => None,
        };
        let frozen = if let Some((parent, added)) = cache {
            if added.is_empty() {
                return Some(parent);
            }
            let updates = added
                .iter()
                .map(|name| (name.clone(), scope.bindings[name].clone()))
                .collect();
            Self::merge_prefix(&prelude, parent, updates)
        } else {
            // A later wildcard can add names to the live table. Freeze one
            // copy per group, below the lexical prefix, until the next import.
            let base = if let Some(table) = &scope.wildcard {
                let anchor = Self::new(Some(prelude));
                let imports = Self::new(None);
                imports.0.borrow_mut().bindings = table.0.borrow().bindings.clone();
                anchor.0.borrow_mut().wildcard = Some(imports);
                anchor
            } else {
                prelude
            };
            if count == 0 {
                base
            } else {
                Self::segment(base, scope.bindings.clone())
            }
        };
        scope.prefix = Some(Box::new(Prefix::Active(History {
            last: frozen.clone(),
            count,
            added: Vec::new(),
        })));
        Some(frozen)
    }

    fn segment(parent: Self, bindings: HashMap<String, CellRef>) -> Self {
        let snapshot = Self::new(Some(parent));
        snapshot.0.borrow_mut().bindings = bindings;
        snapshot.0.borrow_mut().prefix = Some(Box::new(Prefix::Frozen(Memo::default())));
        snapshot
    }

    fn merge_prefix(
        prelude: &Self,
        mut parent: Self,
        mut updates: HashMap<String, CellRef>,
    ) -> Self {
        // Each successive segment on the path to the prelude occupies a
        // strictly larger power-of-two size class. This bounds both lookup
        // and destruction depth. A merge never edits an earlier snapshot.
        while !Rc::ptr_eq(&parent.0, &prelude.0) {
            let previous = parent.0.borrow();
            if previous.wildcard.is_some()
                || previous.bindings.len().ilog2() > updates.len().ilog2()
            {
                break;
            }
            updates.extend(
                previous
                    .bindings
                    .iter()
                    .map(|(n, cell)| (n.clone(), cell.clone())),
            );
            let next = previous
                .parent
                .as_ref()
                .expect("frozen prefix has a parent")
                .clone();
            drop(previous);
            parent = next;
        }
        Self::segment(parent, updates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn snapshots_share_old_cells_and_have_logarithmic_depth() {
        let prelude = Env::new(None);
        prelude.define("base", Value::Int(1), true, None).unwrap();
        let root = Env::new(Some(prelude.clone()));
        let mut snapshots = Vec::new();
        let mut visited = HashSet::new();
        let mut edges = 0;
        for i in 0_usize..=1024 {
            let snapshot = root.capture(true);
            assert!(Rc::ptr_eq(&snapshot.0, &root.capture(true).0));
            assert!(matches!(snapshot.get("base"), Some(Value::Int(1))));
            let mut here = snapshot.clone();
            let mut depth = 0;
            while !Rc::ptr_eq(&here.0, &prelude.0) {
                let current = here.0.borrow();
                if visited.insert(Rc::as_ptr(&here.0)) {
                    edges += current.bindings.len();
                }
                depth += 1;
                let parent = current.parent.clone().unwrap();
                drop(current);
                here = parent;
            }
            assert_eq!(depth, i.count_ones());
            snapshots.push(snapshot);
            root.define(&format!("item{i}"), Value::Int(i as i64), false, None)
                .unwrap();
        }
        // Flattening every earlier definition would retain over 500k edges.
        assert!(edges < 8 * 1024, "{edges} captured cells");
        root.binding("item0").unwrap().borrow_mut().value = Value::Int(-1);
        for (i, snapshot) in snapshots.iter().enumerate() {
            assert!(snapshot.binding(&format!("item{i}")).is_none());
            if i > 0 {
                assert!(matches!(snapshot.get("item0"), Some(Value::Int(-1))));
                let name = format!("item{}", i - 1);
                assert!(Rc::ptr_eq(
                    &snapshot.binding(&name).unwrap(),
                    &root.binding(&name).unwrap()
                ));
            }
        }
    }

    #[test]
    fn wildcard_snapshots_never_admit_later_imports_or_hide_lexical_names() {
        let prelude = Env::new(None);
        prelude.define("known", Value::Int(1), true, None).unwrap();
        let root = Env::new(Some(prelude));
        let imports = Env::new(None);
        imports
            .define("fallback", Value::Int(2), true, None)
            .unwrap();
        imports.define("known", Value::Int(3), true, None).unwrap();
        root.0.borrow_mut().wildcard = Some(imports.clone());
        let before = root.capture(true);
        for i in 0..64 {
            root.define(&format!("x{i}"), Value::Int(i), true, None)
                .unwrap();
            let prefix = root.capture(true);
            assert!(matches!(prefix.get("known"), Some(Value::Int(1))));
            assert!(matches!(prefix.get("fallback"), Some(Value::Int(2))));
        }
        root.define("fallback", Value::Int(4), true, None).unwrap();
        let middle = root.capture(true);
        imports.define("later", Value::Int(5), true, None).unwrap();
        root.0.borrow_mut().forget_prefix();
        let after = root.capture(true);
        assert!(matches!(before.get("fallback"), Some(Value::Int(2))));
        assert!(matches!(middle.get("fallback"), Some(Value::Int(4))));
        assert!(before.get("later").is_none() && middle.get("later").is_none());
        assert!(matches!(after.get("later"), Some(Value::Int(5))));
    }

    #[test]
    fn memoized_lookups_are_live_bounded_and_never_keep_a_binding_alive() {
        let prelude = Env::new(None);
        prelude.define("base", Value::Int(-1), true, None).unwrap();
        let root = Env::new(Some(prelude));
        for i in 0..31 {
            root.define(&format!("v{i}"), Value::Int(i), false, None)
                .unwrap();
            root.capture(true);
        }
        let before = root.capture(true);
        let owner = root.binding("v0").unwrap();
        let weak = Rc::downgrade(&owner);
        let strong = Rc::strong_count(&owner);
        for name in ["v0", "base", "base", "v0"] {
            assert!(before.get(name).is_some());
        }
        let cached = |name: &str| before.0.borrow().memo().unwrap().get(name);
        assert!(Rc::ptr_eq(&cached("v0").unwrap(), &owner));
        assert!(cached("base").is_some());
        assert_eq!(Rc::strong_count(&owner), strong);
        owner.borrow_mut().value = Value::Int(99);
        assert!(matches!(before.get("v0"), Some(Value::Int(99))));
        root.define("base", Value::Int(42), false, None).unwrap();
        assert!(matches!(
            root.capture(true).get("base"),
            Some(Value::Int(42))
        ));
        assert!(matches!(before.get("base"), Some(Value::Int(-1))));
        for i in 0..31 {
            assert!(before.get(&format!("v{i}")).is_some());
            assert!(before.get(&format!("absent{i}")).is_none());
        }
        // Thirty older names and one prelude name, with no entry for
        // the immediate binding or any number of distinct misses.
        assert_eq!(before.0.borrow().memo().unwrap().0.borrow().len(), 31);
        assert!(cached("v29").is_some());
        assert!(cached("v30").is_none());
        drop(owner);
        drop(before);
        drop(root);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn imported_groups_keep_old_snapshots_and_rebuild_the_next_prefix() {
        let root = Env::new(Some(Env::new(None)));
        root.define("A", Value::Bool(true), true, None).unwrap();
        let before = root.capture(true);
        root.alias("A", root.binding("A").unwrap()).unwrap();
        assert!(Rc::ptr_eq(&before.0, &root.capture(true).0));
        // A successful bulk import publishes all cells at once.
        let imports = Env::new(None);
        for i in 0..33 {
            imports
                .define(&format!("B{i}"), Value::Int(i), true, None)
                .unwrap();
        }
        root.0.borrow_mut().forget_prefix();
        root.0
            .borrow_mut()
            .bindings
            .extend(imports.0.borrow_mut().bindings.drain());
        let after = root.capture(true);
        assert!(before.binding("B0").is_none());
        assert!(matches!(after.get("B32"), Some(Value::Int(32))));
        let inner = Env::new(Some(after));
        inner.define("A", Value::Bool(false), false, None).unwrap();
        assert!(matches!(
            inner.capture(false).get("A"),
            Some(Value::Bool(false))
        ));
        assert!(matches!(before.get("A"), Some(Value::Bool(true))));
    }
}
