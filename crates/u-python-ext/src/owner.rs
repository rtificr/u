//! PyO3 may release a Python object on any thread. Only a token can travel
//! through Python. All Rc values, lexical bindings and the VM stay together.
use crate::RuntimeError;
use pyo3::{
    exceptions::{PyAttributeError, PyKeyError},
    prelude::*,
    types::PyTuple,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, ThreadId},
};
use u_runtime::{self as runtime, Interpreter};

struct Loaded {
    closed: Arc<AtomicBool>,
    // Release the module's roots before final interpreter collection.
    exports: Rc<RefCell<runtime::module::Module>>,
    vm: Interpreter,
}

static NEXT: AtomicU64 = AtomicU64::new(1);
thread_local! {
    static OWNERS: RefCell<HashMap<u64, Rc<Loaded>>> = RefCell::default();
    static PENDING: Arc<AtomicBool> = Arc::default();
}

/// A foreign-thread drop sets a flag. Sweep before the next operation on the
/// owning thread, including calls to functions previously read from a module.
pub(crate) fn collect() {
    if PENDING
        .try_with(|flag| flag.swap(false, Ordering::AcqRel))
        .unwrap_or(false)
    {
        // Finalizers may call into U. Release all borrows before dropping VMs.
        if let Ok(removed) = OWNERS.try_with(|owners| {
            owners
                .borrow_mut()
                .extract_if(|_, loaded| loaded.closed.load(Ordering::Acquire))
                .collect::<Vec<_>>()
        }) {
            for (_, loaded) in removed {
                u_python::host::invalidate(&loaded.vm.callback_context());
            }
        }
    }
}

/// A checked U module owned by the loading thread. Keep it alive while using
/// exported U callables. Use close() or a with block for deterministic cleanup.
#[pyclass(frozen, weakref, module = "ulang")]
pub(crate) struct Module {
    id: u64,
    thread: ThreadId,
    closed: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    filename: PathBuf,
}

impl Module {
    pub(crate) fn new(
        filename: PathBuf,
        vm: Interpreter,
        exports: Rc<RefCell<runtime::module::Module>>,
    ) -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let closed = Arc::new(AtomicBool::new(false));
        let loaded = Rc::new(Loaded {
            closed: closed.clone(),
            exports,
            vm,
        });
        OWNERS.with_borrow_mut(|owners| owners.insert(id, loaded));
        Self {
            id,
            thread: thread::current().id(),
            closed,
            pending: PENDING.with(Arc::clone),
            filename,
        }
    }

    fn check_thread(&self) -> PyResult<()> {
        if self.thread != thread::current().id() {
            return Err(RuntimeError::new_err(
                "a U module must be used on its owning interpreter thread",
            ));
        }
        Ok(())
    }

    fn release(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        if self.thread == thread::current().id() {
            if let Ok(Some(loaded)) = OWNERS.try_with(|owners| owners.borrow_mut().remove(&self.id))
            {
                u_python::host::invalidate(&loaded.vm.callback_context());
            }
        } else {
            self.pending.store(true, Ordering::Release);
        }
    }

    fn loaded(&self) -> PyResult<Rc<Loaded>> {
        self.check_thread()?;
        collect();
        OWNERS
            .with_borrow(|owners| owners.get(&self.id).cloned())
            .ok_or_else(|| RuntimeError::new_err("U module is closed"))
    }

    fn names(&self) -> PyResult<Vec<String>> {
        let loaded = self.loaded()?;
        let exports = loaded
            .exports
            .try_borrow()
            .map_err(|_| RuntimeError::new_err("U module is being updated"))?;
        Ok(exports.list_exports().map(str::to_owned).collect())
    }

    fn lookup(&self, py: Python<'_>, name: &str) -> PyResult<Option<Py<PyAny>>> {
        let loaded = self.loaded()?;
        let value = loaded
            .exports
            .try_borrow()
            .map_err(|_| RuntimeError::new_err("U module is being updated"))?
            .export_value(name);
        // Never hold a RefCell borrow across conversion or a Python callback.
        value
            .map(|value| u_python::host::export(py, &value, &loaded.vm.callback_context()))
            .transpose()
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        self.release();
    }
}

#[pymethods]
impl Module {
    /// Return public names in declaration order. Use module[name] for a name
    /// that also exists on the Python Module type, such as close or exports.
    fn exports<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        PyTuple::new(py, self.names()?)
    }

    #[getter]
    fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    #[getter]
    fn __name__(&self) -> String {
        self.filename
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    #[getter]
    fn __file__(&self) -> String {
        self.filename.to_string_lossy().into_owned()
    }

    fn __getattr__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        self.lookup(py, name)?.ok_or_else(|| {
            PyAttributeError::new_err(format!(
                "U module '{}' has no public export '{name}'",
                self.filename.display()
            ))
        })
    }

    fn __getitem__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        self.lookup(py, name)?
            .ok_or_else(|| PyKeyError::new_err(name.to_owned()))
    }

    fn __dir__(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        let mut names = py.get_type::<Self>().dir()?.extract::<Vec<String>>()?;
        if !self.closed() {
            names.extend(self.names()?);
        }
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }

    fn __repr__(&self) -> String {
        format!(
            "<ulang.Module {:?}{}>",
            self.filename,
            if self.closed() { " closed" } else { "" }
        )
    }

    fn __enter__(slf: PyRef<'_, Self>) -> PyResult<PyRef<'_, Self>> {
        slf.loaded()?;
        Ok(slf)
    }

    fn __exit__(
        &self,
        _kind: &Bound<'_, PyAny>,
        _value: &Bound<'_, PyAny>,
        _traceback: &Bound<'_, PyAny>,
    ) -> PyResult<bool> {
        self.close()?;
        Ok(false)
    }

    /// Release the interpreter and invalidate its callbacks. Safe to repeat.
    fn close(&self) -> PyResult<()> {
        self.check_thread()?;
        self.release();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pyo3::{
        exceptions::PyTypeError,
        types::{PyDict, PyList},
    };
    use std::path::Path;

    fn fixture() -> Module {
        u_python::host::install(collect, crate::diagnostics::callback);
        crate::initialize(
            Path::new("owner_test.u"),
            "pub class Box { let payload: any = () }\npub fn echo(x: any) -> any: x".into(),
        )
        .unwrap()
    }

    #[test]
    fn an_object_can_only_be_unwrapped_by_its_own_interpreter() {
        Python::attach(|py| {
            let first = fixture();
            let other = fixture();
            let object = first.lookup(py, "Box").unwrap().unwrap().call0(py).unwrap();
            let echo = first.lookup(py, "echo").unwrap().unwrap();
            assert!(echo.call1(py, (&object,)).unwrap().is(&object));
            assert!(echo.call1(py, (&echo,)).unwrap().is(&echo));
            let local = other.lookup(py, "Box").unwrap().unwrap().call0(py).unwrap();
            let other_echo = other.lookup(py, "echo").unwrap().unwrap();
            let mixed = PyList::new(py, [&local, &object]).unwrap();
            let kwargs = PyDict::new(py);
            kwargs.set_item("x", &mixed).unwrap();
            for error in [
                other_echo.call1(py, (&object,)).unwrap_err(),
                other_echo.call1(py, (&echo,)).unwrap_err(),
                other_echo.call1(py, (&mixed,)).unwrap_err(),
                other_echo.call1(py, (&kwargs,)).unwrap_err(),
                other_echo.call(py, (), Some(&kwargs)).unwrap_err(),
                local.bind(py).setattr("payload", &object).unwrap_err(),
            ] {
                assert!(error.is_instance_of::<PyTypeError>(py));
                assert!(error.to_string().contains("different U interpreter"));
            }
            first.close().unwrap();
            let expired = other_echo.call1(py, (&object,)).unwrap_err();
            assert!(expired.is_instance_of::<RuntimeError>(py));
            assert!(other_echo.call1(py, (&local,)).unwrap().is(&local));
        });
    }

    #[test]
    fn a_foreign_thread_drop_invalidates_existing_exports_before_the_next_call() {
        Python::attach(|py| {
            let module = fixture();
            let id = module.id;
            let echo = module.lookup(py, "echo").unwrap().unwrap();
            // The worker only owns a token. It need not acquire the GIL.
            thread::spawn(move || drop(module)).join().unwrap();
            let error = echo.call1(py, (42,)).unwrap_err();
            assert!(error.is_instance_of::<RuntimeError>(py));
            assert!(error.to_string().contains("expired"));
            OWNERS.with_borrow(|owners| assert!(!owners.contains_key(&id)));
        });
    }
}
