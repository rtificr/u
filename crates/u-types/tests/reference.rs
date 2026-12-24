//! Keep executable reference examples synchronized with the compiler.
use u_syntax::{parse, parse_interface};
use u_types::{check, check_interface};

#[test]
fn every_reference_program_and_interface_checks() {
    for (name, source) in [
        ("grammar.md", include_str!("../../../docs/grammar.md")),
        (
            "type-system.md",
            include_str!("../../../docs/type-system.md"),
        ),
    ] {
        let mut examples = 0;
        for block in source.split("```").skip(1).step_by(2) {
            let Some((language, body)) = block.split_once('\n') else {
                continue;
            };
            match language {
                "u" => {
                    let program = parse(name, body)
                        .unwrap_or_else(|e| panic!("{name} parse error: {e}\n{body}"));
                    check(&program, name, body)
                        .unwrap_or_else(|e| panic!("{name} type error: {e}\n{body}"));
                }
                "ui" => {
                    let interface = parse_interface(name, body).unwrap();
                    check_interface(&interface, name, body).unwrap();
                }
                _ => continue,
            }
            examples += 1;
        }
        assert!(examples > 0, "missing runnable examples in {name}");
    }
}
