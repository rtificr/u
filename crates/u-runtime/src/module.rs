//! Backend-independent module objects. Source, native, C, and Python module
//! loaders all expose this same binding-oriented surface.

use crate::{Binding, Value};
use indexmap::IndexMap;
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

pub type Export = Rc<RefCell<Binding>>;

#[derive(Default)]
pub struct Module {
    pub(crate) exports: IndexMap<String, Export>,
}

impl Module {
    pub fn get_export(&self, name: &str) -> Option<Export> {
        self.exports.get(name).cloned()
    }

    /// Read the current value using normal U copy semantics. The returned
    /// value holds no outstanding borrow on the module or its binding.
    pub fn export_value(&self, name: &str) -> Option<Value> {
        let binding = self.exports.get(name)?.borrow();
        Some(crate::value::copy(&binding.value))
    }

    pub fn set_export(&mut self, name: impl Into<String>, value: Value) {
        let name = name.into();
        if let Some(binding) = self.exports.get(&name) {
            let old = std::mem::replace(&mut binding.borrow_mut().value, value);
            drop(old);
        } else {
            self.exports.insert(
                name,
                Rc::new(RefCell::new(Binding {
                    value,
                    constant: false,
                    dynamic_import: false,
                    annotation: None,
                })),
            );
        }
    }

    pub(crate) fn export_binding(&mut self, name: impl Into<String>, binding: Export) {
        self.exports.insert(name.into(), binding);
    }

    pub fn list_exports(&self) -> impl Iterator<Item = &str> {
        self.exports.keys().map(String::as_str)
    }
}

/// Ensures a module executes only once per loader, including when many import
/// sites request it. Sources are published only after successful initialization.
#[derive(Default)]
pub struct ModuleCache {
    modules: HashMap<PathBuf, Rc<RefCell<Module>>>,
}

impl ModuleCache {
    pub fn get_or_insert_with(
        &mut self,
        path: impl Into<PathBuf>,
        load: impl FnOnce() -> Module,
    ) -> Rc<RefCell<Module>> {
        let path = path.into();
        self.modules
            .entry(path)
            .or_insert_with(|| Rc::new(RefCell::new(load())))
            .clone()
    }

    pub fn get(&self, path: impl AsRef<Path>) -> Option<Rc<RefCell<Module>>> {
        self.modules.get(path.as_ref()).cloned()
    }

    pub fn insert(&mut self, path: impl Into<PathBuf>, module: Rc<RefCell<Module>>) {
        self.modules.insert(path.into(), module);
    }
}
