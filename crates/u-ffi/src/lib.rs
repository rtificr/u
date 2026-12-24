//! Checked arithmetic bindings and an explicit trust boundary for dynamic C.
//! U int is int64_t, and float is C double. No pointers cross this boundary.
use libloading::Library;
use std::{any::Any, rc::Rc};
use u_runtime::{
    Value,
    foreign::{CallArgs, ForeignValue},
};
pub use u_syntax::validate_c_signature;

type Invoke = dyn Fn(&[Value]) -> Result<Value, String>;
struct CFunction {
    arity: usize,
    invoke: Box<Invoke>,
    // Bound pointers must become unreachable before unloading their library.
    _owner: Option<Library>,
}

impl ForeignValue for CFunction {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        Err("C functions have no attributes".into())
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        Err("C functions have no attributes".into())
    }
    fn display(&self) -> String {
        "<C function>".into()
    }
    fn call(&self, args: CallArgs) -> Result<Value, String> {
        let values = args.require_positional()?;
        if values.len() != self.arity {
            return Err(format!(
                "expected {} C arguments, found {}",
                self.arity,
                values.len()
            ));
        }
        (self.invoke)(&values)
    }
}

trait Numeric: Copy + 'static {
    fn read(value: &Value) -> Result<Self, String>;
    fn into_value(self) -> Value;
}
impl Numeric for i64 {
    fn read(value: &Value) -> Result<Self, String> {
        match value {
            Value::Int(v) => Ok(*v),
            _ => Err(format!("expected int C argument, found {value}")),
        }
    }
    fn into_value(self) -> Value {
        Value::Int(self)
    }
}
impl Numeric for f64 {
    fn read(value: &Value) -> Result<Self, String> {
        match value {
            Value::Float(v) => Ok(*v),
            _ => Err(format!("expected float C argument, found {value}")),
        }
    }
    fn into_value(self) -> Value {
        Value::Float(self)
    }
}

// The default API cannot be tricked into loading a caller-supplied library or
// using a forged signature. These are fixed prototypes from the system math.h.
macro_rules! reviewed {
    (unary: $($unary:ident),+; binary: $($binary:ident),+) => {
        #[cfg_attr(unix, link(name="m"))]
        unsafe extern "C" {
            $(safe fn $unary(x:f64) -> f64;)+
            $(safe fn $binary(x:f64, y:f64) -> f64;)+
        }
        fn math(symbol:&str)->Option<(usize,Box<Invoke>)>{
            match symbol {
                $(stringify!($unary)=>Some((1, Box::new(|a|Ok(Value::Float($unary(f64::read(&a[0])?)))))),)+
                $(stringify!($binary)=>Some((2, Box::new(|a|Ok(Value::Float($binary(f64::read(&a[0])?,f64::read(&a[1])?)))))),)+
                _=>None,
            }
        }
    }
}
reviewed!(unary: sin, cos, tan, asin, acos, atan, exp, log, log10, sqrt, fabs, ceil, floor;
          binary: atan2, pow, fmod);

/// Resolve a reviewed binding without performing dynamic loading.
pub fn load_function(
    library: &str,
    symbol: &str,
    parameters: &[String],
    result: &str,
) -> Result<Value, String> {
    validate_c_signature(parameters, result)?;
    if library == "m"
        && let Some((arity, invoke)) = math(symbol)
    {
        if arity != parameters.len() || result != "float" || parameters.iter().any(|t| t != "float")
        {
            return Err(format!(
                "incorrect C signature for m.{symbol}: expected {arity} float arguments and a float result"
            ));
        }
        return Ok(Value::Foreign(Rc::new(CFunction {
            arity,
            invoke,
            _owner: None,
        })));
    }
    Err(format!(
        "unreviewed C binding {library}.{symbol} requires --allow-unsafe-ffi and a verified ABI"
    ))
}

/// Load a trusted library and bind a caller-verified C symbol.
///
/// # Safety
///
/// The caller must ensure the library, dependencies, initializers and finalizers
/// are trusted and safe to run. The symbol must be an ordinary non-variadic C
/// function with exactly this signature (int64_t or double) that may safely be
/// called repeatedly with *any* corresponding numeric values on this thread.
/// The function must not unwind, retain U state or outlive its library.
pub unsafe fn load_unchecked(
    library: &str,
    symbol: &str,
    parameters: &[String],
    result: &str,
) -> Result<Value, String> {
    validate_c_signature(parameters, result)?;
    if library.is_empty() || symbol.is_empty() || library.contains('\0') || symbol.contains('\0') {
        return Err("expected a nonempty C library name and symbol without NUL".into());
    }
    if library == "m" && math(symbol).is_some() {
        return load_function(library, symbol, parameters, result);
    }
    let candidates = library_paths(library);
    let mut failures = Vec::new();
    for path in candidates {
        // SAFETY: library loading and unloading are covered by the caller's contract.
        let owner = match unsafe { Library::new(&path) } {
            Ok(handle) => handle,
            Err(e) => {
                failures.push(format!("{path}: {e}"));
                continue;
            }
        };
        let arity = parameters.len();
        let name = symbol.as_bytes();
        // SAFETY: validation bounds the signature to supported numeric types.
        // The caller establishes the exact external prototype and valid values.
        let invoke = unsafe {
            match result {
                "int" => bind::<i64>(&owner, name, parameters),
                "float" => bind::<f64>(&owner, name, parameters),
                _ => return Err("unsupported C declaration".into()),
            }
        }
        .map_err(|e| format!("could not bind {symbol} in {path}: {e}"))?;
        return Ok(Value::Foreign(Rc::new(CFunction {
            arity,
            invoke,
            _owner: Some(owner),
        })));
    }
    Err(format!(
        "could not load C library {library}: {}",
        failures.join(", ")
    ))
}

fn library_paths(name: &str) -> Vec<String> {
    if name.contains(['/', '\\', '.']) {
        return vec![name.to_owned()];
    }
    let mut paths = vec![
        libloading::library_filename(name)
            .to_string_lossy()
            .into_owned(),
    ];
    if cfg!(target_os = "macos") {
        paths.push(format!("/usr/lib/lib{name}.dylib"));
    }
    if cfg!(target_os = "linux") {
        paths.push(format!("lib{name}.so.6"));
    }
    paths
}

unsafe fn bind<R: Numeric>(
    owner: &Library,
    name: &[u8],
    parameters: &[String],
) -> Result<Box<Invoke>, libloading::Error> {
    macro_rules! function {
        ($($index:literal : $ty:ty),*) => {{
            // SAFETY: load_unchecked selects the declared arity and numeric types.
            // The pointer stays private and is owned alongside the library.
            let f = unsafe { *owner.get::<unsafe extern "C" fn($($ty),*) -> R>(name)? };
            Box::new(move |_args: &[Value]| {
                // SAFETY: arity was checked and each value is converted before the call.
                Ok(unsafe { f($(<$ty>::read(&_args[$index])?),*) }.into_value())
            }) as Box<Invoke>
        }}
    }
    // Select the complete prototype once, before looking up the symbol.
    // Every branch appends one indexed argument in declaration order. The
    // same type list specifies both the C ABI and the checks in the closure.
    macro_rules! select {
        ($params:ident, [$($i:literal: $ty:ty,)*], [$next:literal $(, $rest:literal)*]) => {
            match $params.split_first() {
                None => function!($($i: $ty),*),
                Some((param, tail)) => match param.as_str() {
                    "int" => select!(tail, [$($i: $ty,)* $next: i64,], [$($rest),*]),
                    "float" => select!(tail, [$($i: $ty,)* $next: f64,], [$($rest),*]),
                    _ => unreachable!("checked C parameter type"),
                },
            }
        };
        ($params:ident, [$($i:literal: $ty:ty,)*], []) => {{
            assert!($params.is_empty(), "checked C arity");
            function!($($i: $ty),*)
        }};
    }
    Ok(select!(parameters, [], [0, 1, 2, 3]))
}
