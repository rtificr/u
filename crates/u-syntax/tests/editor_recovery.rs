#[test]
fn incomplete_editor_input_returns_a_diagnostic_instead_of_panicking() {
    let error = u_syntax::parse("untitled:u", "let").unwrap_err();
    assert!(error.message.contains("identifier"));
}

#[test]
fn functions_require_typed_parameters_and_default_to_unit() {
    let error = u_syntax::parse("test.u", "fn show(value): value").unwrap_err();
    assert!(error.message.contains("type after parameter"));

    let program = u_syntax::parse("test.u", "fn show(value: any): value").unwrap();
    let u_syntax::Stmt::Def {
        params,
        return_type,
        ..
    } = &program.items[0]
    else {
        panic!("expected function")
    };
    assert_eq!(params[0].annotation, "any");
    assert_eq!(return_type, "()");
}

#[test]
fn lang_attributes_explicitly_link_runtime_declarations() {
    let program =
        u_syntax::parse("core.u", "@lang(\"print\")\nfn print(value: any) -> ()").unwrap();
    let u_syntax::Stmt::Def { name, lang, .. } = &program.items[0] else {
        panic!("expected function")
    };
    assert_eq!(name, "print");
    assert_eq!(lang.as_deref(), Some("print"));
}

#[test]
fn lang_attributes_can_link_runtime_backed_classes() {
    let source = "@lang(\"array\")\nclass Array<T> {}";
    let program = u_syntax::parse("test.u", source).unwrap();
    assert!(
        matches!(program.items.first(), Some(u_syntax::Stmt::Class { name, lang: Some(lang), .. }) if name == "Array" && lang == "array")
    );
}

#[test]
fn python_style_decorators_parse_before_every_declaration_kind() {
    for source in [
        "@tag\nlet value = 1",
        "@tag\nfn value() -> (): ()",
        "@tag\nclass Value {}",
        "@tag\nenum Value { One }",
        "@tag\ninterface Value {}",
        "@tag\nmod value",
        "@tag\nuse value",
        "@tag\nimpl Value for Value {}",
    ] {
        u_syntax::parse("test.u", source).unwrap();
    }
}

#[test]
fn classes_accept_highlightable_type_parameters() {
    let source = "class Box<T> {\n    let value: T = ()\n}";
    let program = u_syntax::parse("test.u", source).unwrap();
    assert!(
        matches!(program.items.first(), Some(u_syntax::Stmt::Class { name, .. }) if name == "Box")
    );
}

#[test]
fn typed_rust_style_lambdas_parse() {
    let program = u_syntax::parse("test.u", "let double = |value: int| value * 2").unwrap();
    assert!(matches!(
        &program.items[0],
        u_syntax::Stmt::Let { value, .. }
            if matches!(&value.kind, u_syntax::ExprKind::Lambda { params, .. } if params.len() == 1 && params[0].annotation == "int")
    ));
    u_syntax::parse("test.u", "let answer = || 42").unwrap();
}

#[test]
fn enums_distinguish_unit_tuple_and_field_variants() {
    let source = r#"
enum Message {
    Quit
    Move(int, int)
    Failure { code: int, message: str }
}
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    let u_syntax::Stmt::Enum { variants, .. } = &program.items[0] else {
        panic!("expected enum");
    };
    assert!(matches!(variants[0].kind, u_syntax::EnumVariantKind::Unit));
    assert!(
        matches!(variants[1].kind, u_syntax::EnumVariantKind::Tuple(ref fields) if fields.iter().map(String::as_str).eq(["int", "int"]))
    );
    assert!(
        matches!(variants[2].kind, u_syntax::EnumVariantKind::Fields(ref fields) if fields[0] == ("code".into(), "int".into()))
    );
}

#[test]
fn enums_accept_typed_literal_discriminators() {
    let source = r#"
enum Vehicle: str {
    "car": Car(float)
    "truck": Truck(int)
}
"#;
    assert!(u_syntax::parse("test.u", source).is_ok());
}
