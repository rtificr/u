//! The numeric subset shared by the static checker and native loader.
//! Validation covers the U spelling only. The library must actually export a
//! symbol with the declared ABI, which cannot be determined from its name.

pub fn validate_c_signature(parameters: &[String], result: &str) -> Result<(), String> {
    for ty in parameters.iter().map(String::as_str).chain([result]) {
        if !matches!(ty, "int" | "float") {
            return Err(format!("C FFI supports only int and float, not `{ty}`"));
        }
    }
    if parameters.len() > 4 {
        return Err("C FFI supports at most four arguments".into());
    }
    Ok(())
}
