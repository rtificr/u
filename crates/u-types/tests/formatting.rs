//! Native specifications are checked per field, host specifications stay opaque.
use std::collections::HashMap;
use u_types::{Analysis, Type};

fn analyze(text: &str) -> Analysis {
    let host = u_syntax::parse_interface(
        "host.ui",
        "module host\nclass Tensor {}\nfn get() -> Tensor",
    )
    .unwrap();
    let program = u_syntax::parse("fields.u", text)
        .unwrap_or_else(|e| panic!("parse error at {}: {e}\n{text}", e.span.offset()));
    u_types::analyze(&program, "fields.u", text, &[host], &HashMap::new())
}

fn result(text: &str) -> Type {
    let mut analysis = analyze(text);
    assert!(analysis.errors.is_empty(), "{:?}\n{text}", analysis.errors);
    analysis.expr_types.pop().unwrap().1
}

#[test]
fn interpolations_are_strings_unless_a_field_diverges() {
    assert_eq!(
        result(r#"let label="train"; f"[{label:<8}] {1:04d} {0.125:.3%} {true} {()}""#),
        Type::Str
    );
    assert_eq!(result(r#"f"{raise "fail"}""#), Type::Never);
    assert_eq!(
        result(r#"let x=if true: 2 else: 1.5; f"{x:.3f}""#),
        Type::Str
    );
}

#[test]
fn diagnostics_highlight_only_the_invalid_spec_and_check_every_field() {
    for (expr, spec) in [
        ("1", "🧪>8q"),
        ("true", "04d"),
        ("1", ".2d"),
        ("1.0", "04d"),
        (r#""str""#, ".2f"),
        ("[1]", "s"),
        ("1", "4097d"),
        ("1", ".257E"),
        ("(if true: 2 else: 1.5)", "d"),
    ] {
        let text = format!(r#"f"🔥 {{{expr}:{spec}}}""#);
        let errors = analyze(&text).errors;
        assert_eq!(errors.len(), 1, "{errors:?}\n{text}");
        let span = &errors[0].span;
        assert_eq!(&text[span.offset()..span.offset() + span.len()], spec);
    }
    let errors = analyze(r#"f"{missing} {1:bogus} {also_missing}""#).errors;
    assert_eq!(errors.len(), 3, "{errors:?}");
}

#[test]
fn host_and_dynamic_fields_preserve_non_native_specifications() {
    assert_eq!(
        result(
            r#"
use host
fn describe<T>(x:T) -> str: f"{x:custom}"
let opaque:any=host.get()
f"{opaque:%Y-%m-%d} {host.get():custom} {host.Tensor:anything} {host:module}"
"#
        ),
        Type::Str
    );
}
