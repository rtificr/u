use crate::format_error;
use pyo3::{
    exceptions::PyRuntimeError,
    prelude::*,
    sync::PyOnceLock,
    types::{PyList, PyModule},
};
use std::{
    ffi::{CStr, OsString},
    fs,
    path::{Path, PathBuf},
};

/// The linked interpreter's major.minor, without initializing Python or
/// running site hooks while selecting an environment for package operations.
pub fn linked_version() -> String {
    // SAFETY: CPython documents Py_GetVersion as safe before initialization.
    // It returns a non-null pointer to a static, null-terminated string.
    let version = unsafe { CStr::from_ptr(pyo3::ffi::Py_GetVersion()) };
    version
        .to_string_lossy()
        .split('.')
        .take(2)
        .collect::<Vec<_>>()
        .join(".")
}

/// Configure the embedded interpreter lazily on the first import. Static
/// project operations must never execute environment or package code.
pub fn configure(
    script_directory: Option<&Path>,
    environment: Option<&Path>,
) -> Result<(), String> {
    Python::attach(|py| -> PyResult<()> {
        let sys = py.import("sys")?;
        let paths = sys.getattr("path")?.cast_into::<PyList>()?;
        if let Some(root) = environment {
            configure_environment(py, &sys, &paths, root)?;
        }
        // PyO3 converts Path to pathlib.Path. CPython import hooks expect str.
        if let Some(dir) = script_directory
            && !paths.contains(dir.as_os_str())?
        {
            paths.insert(0, dir.as_os_str())?;
        }
        Ok(())
    })
    .map_err(format_error)
}

fn is_packages(path: &Bound<'_, PyAny>) -> bool {
    path.extract::<PathBuf>()
        .is_ok_and(|p| p.ends_with("site-packages") || p.ends_with("dist-packages"))
}

fn configure_environment(
    py: Python<'_>,
    sys: &Bound<'_, PyModule>,
    paths: &Bound<'_, PyList>,
    root: &Path,
) -> PyResult<()> {
    static ACTIVE: PyOnceLock<PathBuf> = PyOnceLock::new();
    let root = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    // Imports inside .pth files can release the GIL. No other interpreter
    // thread may remove or add site directories halfway through this work.
    let active = ACTIVE.get_or_try_init(py, || {
        activate(py, sys, paths, &root)?;
        Ok::<_, PyErr>(root.clone())
    })?;
    if active != &root {
        return Err(PyRuntimeError::new_err(format!(
            "Python is already using {}. Start a new process to change environments.",
            active.display()
        )));
    }
    Ok(())
}

fn activate(
    py: Python<'_>,
    sys: &Bound<'_, PyModule>,
    paths: &Bound<'_, PyList>,
    root: &Path,
) -> PyResult<()> {
    let version = py.version_info();
    let expected = format!("{}.{}", version.major, version.minor);
    let site = if cfg!(windows) {
        root.join("Lib/site-packages")
    } else {
        root.join(format!("lib/python{expected}/site-packages"))
    };
    let executable = root.join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    });
    let config = fs::read_to_string(root.join("pyvenv.cfg")).unwrap_or_default();
    let setting = |key: &str| {
        config
            .lines()
            .filter_map(|line| line.split_once('='))
            .find_map(|(k, v)| (k.trim() == key).then_some(v.trim()))
    };
    let declared = setting("version").or_else(|| setting("version_info"));
    let mismatched =
        declared.is_some_and(|s| s.split('.').take(2).collect::<Vec<_>>().join(".") != expected);
    if mismatched || !site.is_dir() || !executable.is_file() {
        return Err(PyRuntimeError::new_err(format!(
            "No compatible Python {expected} environment at {}. Select a matching virtual environment or rebuild with PYO3_PYTHON.",
            root.display()
        )));
    }
    sys.setattr("executable", executable.as_os_str())?;
    sys.setattr("prefix", root.as_os_str())?;
    sys.setattr("exec_prefix", root.as_os_str())?;
    let include_system =
        setting("include-system-site-packages").is_some_and(|s| s.eq_ignore_ascii_case("true"));
    let mut insertion = paths.len();
    for index in (0..paths.len()).rev() {
        let value = paths.get_item(index)?;
        if is_packages(&value) {
            insertion = index;
            if !include_system || value.eq(site.as_os_str())? {
                paths.del_item(index)?;
            }
        }
    }
    // addsitedir processes .pth files used by editable installs. Keep native
    // and pure packages in the selected environment ahead of system packages.
    let start = paths.len();
    py.import("site")?
        .call_method1("addsitedir", (site.as_os_str(),))?;
    let added = paths.get_slice(start, paths.len());
    paths.del_slice(start, paths.len())?;
    for (offset, item) in added.iter().enumerate() {
        paths.insert(insertion.min(start) + offset, item)?;
    }
    Ok(())
}

/// Make script arguments visible to ordinary Python libraries such as argparse.
pub fn set_script(path: &Path, arguments: &[OsString]) -> Result<(), String> {
    Python::attach(|py| -> PyResult<()> {
        let argv = PyList::empty(py);
        argv.append(path.as_os_str())?;
        for arg in arguments {
            argv.append(arg.as_os_str())?;
        }
        py.import("sys")?.setattr("argv", argv)?;
        py.import("__main__")?
            .setattr("__file__", path.as_os_str())?;
        Ok(())
    })
    .map_err(format_error)
}

pub fn flush() {
    Python::attach(|py| {
        if let Ok(sys) = py.import("sys") {
            for name in ["stdout", "stderr"] {
                let _ = sys
                    .getattr(name)
                    .and_then(|stream| stream.call_method0("flush"));
            }
        }
    });
}

/// Report what is actually linked, independently of the shell's python command.
pub fn info() -> Result<String, String> {
    Python::attach(|py| -> PyResult<String> {
        let sys = py.import("sys")?;
        let mut lines = vec![
            format!("CPython {}", py.version()),
            format!("Executable  {}", sys.getattr("executable")?),
            format!("Prefix      {}", sys.getattr("prefix")?),
            "Import path".to_owned(),
        ];
        for directory in sys.getattr("path")?.try_iter()? {
            lines.push(format!("  {}", directory?));
        }
        Ok(lines.join("\n"))
    })
    .map_err(format_error)
}
