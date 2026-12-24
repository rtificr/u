use u_runtime::Value;

#[test]
fn calls_a_reviewed_math_function() {
    let function = u_ffi::load_function("m", "cos", &["float".into()], "float").unwrap();
    let Value::Foreign(function) = function else {
        panic!("expected foreign C function")
    };
    let result = function
        .call(u_runtime::foreign::CallArgs {
            positional: vec![Value::Float(0.0)],
            named: Default::default(),
        })
        .unwrap();
    assert_eq!(result.to_string(), "1");
}

#[test]
fn foreign_symbols_can_be_renamed_without_changing_the_export() {
    let source = "extern c \"m\" { fn cosine(value: float) -> float as \"cos\" }\ncosine(0.0)";
    let program = u_syntax::parse("rename.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_c_function_loader(u_ffi::load_function);
    assert_eq!(
        interpreter
            .run(&program, "rename.u", source)
            .unwrap()
            .to_string(),
        "1"
    );
}

#[test]
fn default_bindings_require_the_exact_library_symbol_and_prototype() {
    let floats = vec!["float".to_string()];
    assert!(u_ffi::load_function("missing_m", "cos", &floats, "float").is_err());
    assert!(u_ffi::load_function("m", "missing", &floats, "float").is_err());
    assert!(u_ffi::load_function("m", "cos", &floats, "int").is_err());
    assert!(u_ffi::load_function("m", "cos", &[], "float").is_err());
    assert!(u_ffi::load_function("m", "cos", &["int".into()], "float").is_err());
    let mixed = ["int".to_string(), "float".to_string()];
    assert!(u_ffi::validate_c_signature(&mixed, "float").is_ok());
    assert!(
        u_ffi::load_function("m", "pow", &mixed, "float")
            .unwrap_err()
            .contains("incorrect C signature")
    );
    assert!(
        u_ffi::load_function("fixture", "scale", &mixed, "float")
            .unwrap_err()
            .contains("requires --allow-unsafe-ffi")
    );
    let Value::Foreign(function) = u_ffi::load_function("m", "cos", &floats, "float").unwrap()
    else {
        panic!()
    };
    assert!(
        function
            .call(u_runtime::foreign::CallArgs::positional([Value::Int(1)]))
            .is_err()
    );
    assert!(function.call(Default::default()).is_err());
}

#[test]
fn missing_library_does_not_resolve_via_the_system_library() {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: the unique temporary directory is empty.
    let result = unsafe {
        u_ffi::load_unchecked(
            dir.path().join("missing").to_str().unwrap(),
            "cos",
            &["float".into()],
            "float",
        )
    };
    assert!(result.unwrap_err().contains("could not load C library"));
}

// Generate the fixture and its U declaration from a single table. Every call
// below has the actual exported C signature, including the mixed returns.
#[cfg(unix)]
#[test]
fn native_fixture_exercises_every_numeric_prototype() {
    use std::{fmt::Write, fs, process::Command};
    let directory = tempfile::tempdir().unwrap();
    let path = directory
        .path()
        .join(libloading::library_filename("u_abi_test"));
    let source = directory.path().join("fixture.c");
    let mut c = String::from("#include <stdint.h>\n");
    let mut declarations = Vec::new();
    // Distinct values detect reordered registers. The integers exceed
    // double's exact range and all floats have a fractional part.
    let integer = |i: usize| 9_007_199_254_740_993_i64 + 2 * i as i64;
    let float = |i: usize| -0.25 - i as f64;
    for n in 0..=4 {
        for mask in 0..(1 << n) {
            let mut params = Vec::new();
            let mut args = Vec::new();
            let mut checks = Vec::new();
            for i in 0..n {
                if mask & (1 << i) == 0 {
                    params.push("int".to_string());
                    args.push(format!("int64_t a{i}"));
                    checks.push(format!("a{i} == INT64_C({})", integer(i)));
                } else {
                    params.push("float".to_string());
                    args.push(format!("double a{i}"));
                    checks.push(format!("a{i} == {}", float(i)));
                }
            }
            let args = if n == 0 {
                "void".into()
            } else {
                args.join(", ")
            };
            let expression = if n == 0 {
                "1".into()
            } else {
                checks.join(" && ")
            };
            for (result, c_result, answer) in [
                ("int", "int64_t", "-INT64_C(9007199254740993)"),
                ("float", "double", "42.625"),
            ] {
                let name = format!("test_{n}_{mask}_{result}");
                writeln!(
                    c,
                    "{c_result} {name}({args}) {{ return ({expression}) ? {answer} : 0; }}"
                )
                .unwrap();
                declarations.push((name, params.clone(), result));
            }
        }
    }
    fs::write(&source, c).unwrap();
    let status = Command::new("cc")
        .arg(if cfg!(target_os = "macos") {
            "-dynamiclib"
        } else {
            "-shared"
        })
        .arg("-fPIC")
        .arg("-o")
        .arg(&path)
        .arg(source)
        .status()
        .unwrap();
    assert!(status.success());
    let library = path.to_str().unwrap();
    // SAFETY: this local fixture has no global initializers or finalizers.
    assert!(
        unsafe { u_ffi::load_unchecked(library, "absent", &[], "int") }
            .unwrap_err()
            .contains("absent")
    );
    assert_eq!(declarations.len(), 62);
    for (name, params, result) in declarations {
        // SAFETY: the same row wrote the C declaration and generated this call.
        let value = unsafe { u_ffi::load_unchecked(library, &name, &params, result) }.unwrap();
        let Value::Foreign(function) = value else {
            panic!()
        };
        let args = params
            .iter()
            .enumerate()
            .map(|(i, ty)| {
                if ty == "int" {
                    Value::Int(integer(i))
                } else {
                    Value::Float(float(i))
                }
            })
            .collect::<Vec<_>>();
        for (i, ty) in params.iter().enumerate() {
            let mut wrong = args.clone();
            wrong[i] = if ty == "int" {
                Value::Float(1.0)
            } else {
                Value::Int(1)
            };
            let error = function
                .call(u_runtime::foreign::CallArgs::positional(wrong))
                .unwrap_err();
            assert!(
                error.contains(&format!("expected {ty} C argument")),
                "{name} at {i}: {error}"
            );
        }
        let output = function
            .call(u_runtime::foreign::CallArgs::positional(args))
            .unwrap();
        assert!(
            matches!(
                (result, output),
                ("float", Value::Float(42.625)) | ("int", Value::Int(-9_007_199_254_740_993))
            ),
            "{name}"
        );
    }
}
