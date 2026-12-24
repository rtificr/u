//! End-to-end cost of hot operations after interpreter startup. For a local
//! comparison use `cargo test -p u-python --release --test throughput -- --ignored --nocapture`.
//! Set ULANG_BENCH_TORCH=1 with a CPU torch virtual environment active for tensor cases.
use std::{cell::RefCell, hint::black_box, rc::Rc, time::Instant};
use u_runtime::{
    Interpreter, Value,
    foreign::{BinaryOp, CallArgs},
};

fn bench<T>(name: &str, n: usize, mut run: impl FnMut() -> T) {
    black_box(run());
    let mut samples = [0.0; 7];
    for time in &mut samples {
        let start = Instant::now();
        for _ in 0..n {
            black_box(run());
        }
        *time = start.elapsed().as_secs_f64() * 1e9 / n as f64;
    }
    samples.sort_by(f64::total_cmp);
    println!("{name} {median:.1} ns/op", median = samples[3]);
}

#[test]
#[ignore = "local timing benchmark, run in release mode"]
fn bridge_throughput() {
    let torch = std::env::var_os("ULANG_BENCH_TORCH").is_some();
    if torch {
        let root =
            std::env::var_os("VIRTUAL_ENV").expect("activate the example virtual environment");
        u_python::configure(None, Some(root.as_ref())).unwrap();
    }
    let interpreter = Interpreter::default();
    let context = interpreter.callback_context();
    let get = |name| {
        let Value::Foreign(obj) = u_python::import_configured(name).unwrap() else {
            panic!("missing {name}")
        };
        obj
    };
    let module = get("math");
    let sqrt = get("math.sqrt");
    let namespace = get("types.SimpleNamespace");
    let minimum = get("builtins.min");
    let values = Value::Array(Rc::new(RefCell::new((0..2048).map(Value::Int).collect())));
    let convert = get("python.convert");
    let keep = get("python.keep");
    let raw = keep.call(CallArgs::positional([values.clone()])).unwrap();
    let Value::Foreign(array) = &raw else {
        panic!("expected retained array")
    };
    let len = get("builtins.len");
    bench("attribute", 20_000, || module.get_member("sqrt").unwrap());
    bench("item", 20_000, || array.get_item(Value::Int(9)).unwrap());
    bench("zero-argument", 20_000, || {
        namespace.call(CallArgs::default()).unwrap()
    });
    bench("one-argument", 20_000, || {
        sqrt.call(CallArgs::positional([Value::Float(4.0)]))
            .unwrap()
    });
    bench("two-arguments", 20_000, || {
        minimum
            .call(CallArgs::positional([Value::Int(27), Value::Int(42)]))
            .unwrap()
    });
    bench("retained", 20_000, || {
        len.call(CallArgs::positional([raw.clone()])).unwrap()
    });
    let object = namespace.call(CallArgs::default()).unwrap();
    bench("opaque-roundtrip", 20_000, || {
        convert
            .call_with_context(CallArgs::positional([object.clone()]), &context)
            .unwrap()
    });
    let Value::Foreign(number) = keep.call(CallArgs::positional([Value::Int(4)])).unwrap() else {
        panic!("expected retained integer")
    };
    bench("scalar-add", 20_000, || {
        number
            .binary_with_context(BinaryOp::Add, Value::Int(5), false, &context)
            .unwrap()
    });
    // Cheap opaque input and result, independent of optional packages.
    let bytes = get("builtins.bytes")
        .call(CallArgs::positional([Value::Int(8)]))
        .unwrap();
    let Value::Foreign(left) = &bytes else {
        panic!("expected Python bytes")
    };
    bench("opaque-add", 20_000, || {
        left.binary_with_context(BinaryOp::Add, bytes.clone(), false, &context)
            .unwrap()
    });
    bench("list-from-python", 250, || {
        convert.call(CallArgs::positional([raw.clone()])).unwrap()
    });
    bench("list-to-python", 250, || {
        len.call(CallArgs::positional([values.clone()])).unwrap()
    });
    if torch {
        let tensor = get("torch.ones")
            .call(CallArgs::positional([Value::Int(16)]))
            .unwrap();
        let Value::Foreign(left) = &tensor else {
            panic!("expected tensor")
        };
        let relu = get("torch.relu");
        bench("tensor-relu", 10_000, || {
            relu.call_with_context(CallArgs::positional([tensor.clone()]), &context)
                .unwrap()
        });
        bench("tensor-add", 10_000, || {
            left.binary_with_context(BinaryOp::Add, tensor.clone(), false, &context)
                .unwrap()
        });
        bench("tensor-scale", 10_000, || {
            left.binary_with_context(BinaryOp::Mul, Value::Float(0.25), false, &context)
                .unwrap()
        });
    }
}
