//! Load U code in an existing Python process without changing that process's
//! import paths, interpreter selection, command-line arguments or exit status.
mod diagnostics;
mod owner;

use diagnostics::{CompileError, RuntimeError};
use owner::Module;
use pyo3::{exceptions::PyValueError, prelude::*};
use std::{
    fs,
    path::{Path, PathBuf},
};
use u_project::{Analysis, Overlays, Problem};
use u_runtime::Interpreter;

/// Check and initialize a .u source file and its U imports.
#[pyfunction]
fn load(py: Python<'_>, path: PathBuf) -> PyResult<Module> {
    if path.extension().is_none_or(|ext| ext != "u") {
        return Err(PyValueError::new_err("expected a .u source file"));
    }
    let read = || -> std::io::Result<String> {
        if !fs::metadata(&path)?.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected a regular .u source file",
            ));
        }
        fs::read_to_string(&path)
    };
    let text = read().map_err(|error| {
        let error = PyErr::from(error);
        let _ = error.value(py).setattr("filename", path.as_os_str());
        error
    })?;
    initialize(&path, text)
}

/// Check and initialize UTF-8 U source in memory. The filename determines the
/// location for U imports and diagnostics. No source file is created.
#[pyfunction(signature = (source, *, filename = PathBuf::from("main.u")), text_signature = "(source, *, filename='main.u')")]
fn compile(source: String, filename: PathBuf) -> PyResult<Module> {
    if filename.as_os_str().is_empty() || filename.extension().is_some_and(|ext| ext == "ui") {
        return Err(PyValueError::new_err("expected a U source filename"));
    }
    initialize(&filename, source)
}

fn initialize(filename: &Path, text: String) -> PyResult<Module> {
    owner::collect();
    let file = u_project::canonical(filename);
    let name = file
        .to_str()
        .ok_or_else(|| PyValueError::new_err("expected a UTF-8 U filename"))?;
    let overlays = Overlays::from([(file.clone(), text)]);
    let mut graph = u_project::analyze(&file, &overlays)
        .map_err(|problem| diagnostics::compile(&problem, source_for(&problem, &overlays)))?;
    drop(overlays);
    preflight(&mut graph)?;

    let program = graph
        .programs
        .remove(&file)
        .ok_or_else(|| CompileError::new_err("missing U entry program"))?;
    let source = graph
        .sources
        .remove(&file)
        .ok_or_else(|| CompileError::new_err("missing U entry source"))?;
    let mut vm = Interpreter::default();
    vm.set_expression_types(graph.expr_types);
    vm.set_argument_types(graph.argument_types);
    vm.set_call_contracts(graph.call_contracts);
    vm.set_module_paths(graph.paths);
    vm.set_module_interfaces(graph.interfaces);
    vm.set_wildcard_exports(graph.wildcard_exports);
    let mut snapshots = u_runtime::ModuleSources::new();
    for (path, program) in graph.programs {
        let text = graph.sources.remove(&path).ok_or_else(|| {
            CompileError::new_err(format!("missing checked source for {}", path.display()))
        })?;
        snapshots.insert(path, (text, program));
    }
    vm.set_module_sources(snapshots);
    vm.set_exception_handler(u_python::PythonExceptions);
    vm.set_foreign_module_loader(u_python::import_configured);

    // Only publish the VM after the complete entry module has initialized.
    let exports = u_python::host::run(
        || vm.run_module(&program, name, source),
        diagnostics::runtime,
    )?;
    Ok(Module::new(file, vm, exports))
}

fn source_for<'a>(problem: &Problem, sources: &'a Overlays) -> &'a str {
    sources.get(&problem.path).map_or("", String::as_str)
}

fn preflight(graph: &mut Analysis) -> PyResult<()> {
    graph.check_python_host();
    if let Some(problem) = graph
        .problems
        .iter()
        .min_by_key(|p| (&p.path, p.span.start, p.span.end, &p.message))
    {
        return Err(diagnostics::compile(
            problem,
            source_for(problem, &graph.sources),
        ));
    }
    Ok(())
}

/// Expose a U callback as a Python function. With inputs, expose just those
/// required parameters in declaration order and bind or default the rest.
#[pyfunction(signature = (callback, /, *, inputs=None, bind=None))]
fn as_function(
    callback: &Bound<'_, PyAny>,
    inputs: Option<&Bound<'_, PyAny>>,
    bind: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    u_python::host::as_function_with_inputs(callback, inputs, bind)
}

#[pymodule(gil_used = true)]
fn _ulang(module: &Bound<'_, PyModule>) -> PyResult<()> {
    u_python::host::install(owner::collect, diagnostics::callback);
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add("CompileError", module.py().get_type::<CompileError>())?;
    module.add("RuntimeError", module.py().get_type::<RuntimeError>())?;
    module.add_class::<Module>()?;
    module.add_function(wrap_pyfunction!(load, module)?)?;
    module.add_function(wrap_pyfunction!(compile, module)?)?;
    module.add_function(wrap_pyfunction!(as_function, module)?)?;
    Ok(())
}
