//! Separate process because an embedded Python environment is process-wide.
use pyo3::prelude::*;
use std::{fs, sync::Barrier, thread};

#[test]
fn concurrent_first_imports_activate_the_environment_once() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let version = Python::attach(|py| {
        let v = py.version_info();
        format!("{}.{}", v.major, v.minor)
    });
    let site = if cfg!(windows) {
        root.join("Lib/site-packages")
    } else {
        root.join(format!("lib/python{version}/site-packages"))
    };
    let exe = root.join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    });
    fs::create_dir_all(&site).unwrap();
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(exe, "").unwrap();
    fs::write(root.join("pyvenv.cfg"), format!("version = {version}.0\n")).unwrap();
    fs::write(site.join("startup.pth"), "import sys, time; sys._u_initializations = getattr(sys, '_u_initializations', 0) + 1; time.sleep(0.04); import startup_probe\n").unwrap();
    fs::write(site.join("startup_probe.py"), "loaded = True\n").unwrap();

    let participants = 8;
    let barrier = Barrier::new(participants);
    thread::scope(|threads| {
        for _ in 0..participants {
            threads.spawn(|| {
                barrier.wait();
                u_python::configure(None, Some(root)).unwrap();
                Python::attach(|py| {
                    let sys = py.import("sys").unwrap();
                    assert_eq!(
                        sys.getattr("_u_initializations")
                            .unwrap()
                            .extract::<u32>()
                            .unwrap(),
                        1
                    );
                    assert!(
                        sys.getattr("modules")
                            .unwrap()
                            .contains("startup_probe")
                            .unwrap()
                    );
                });
            });
        }
    });
    assert!(
        u_python::configure(None, Some(&root.join("other")))
            .unwrap_err()
            .contains("already using")
    );
}
