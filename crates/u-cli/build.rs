// A user-local CPython (e.g. uv's) can be outside the loader's search path.
// Use the exact directory PyO3 linked against, without starting Python again.
#[cfg(feature = "python")]
fn main() {
    use std::{env, path::Path};

    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=ULANG_PYTHON_RPATH");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    if !matches!(os.as_str(), "linux" | "macos")
        || env::var_os("HOST") != env::var_os("TARGET")
        || env::var_os("PYO3_BUILD_EXTENSION_MODULE").is_some()
        || env::var("ULANG_PYTHON_RPATH").as_deref() == Ok("0")
    {
        return;
    }
    let config = pyo3_build_config::get();
    // A cross-compiled sysconfig has no host interpreter. Its library path
    // may point into an SDK that will not exist on the target.
    if !config.shared || config.executable.is_none() || config.suppress_build_script_link_lines {
        return;
    }
    let framework = config
        .python_framework_prefix
        .as_deref()
        .filter(|dir| os == "macos" && Path::new(dir).is_absolute());
    let Some(dir) = framework.or(config.lib_dir.as_deref()) else {
        return;
    };
    // No relative paths, loader substitutions, path lists or extra arguments.
    if Path::new(dir).is_absolute() && !dir.contains([',', ':', '$', '\n', '\r']) {
        println!("cargo::rustc-link-arg-bin=ulang=-Wl,-rpath,{dir}");
    }
}

#[cfg(not(feature = "python"))]
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
}
