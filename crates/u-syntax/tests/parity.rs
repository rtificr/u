//! A project resolver may use a recovered snapshot only if it has zero
//! diagnostics. For those snapshots the AST, including all spans and type
//! trees, must equal the one produced by the strict execution path.
use u_syntax::{CORE_SOURCES, lex, parse, parse_recovering};

fn parity(source: &str) {
    let strict = parse("source.u", source);
    let (snapshot, errors) = parse_recovering("source.u", source);
    assert_eq!(
        strict.is_ok(),
        errors.is_empty(),
        "source: {source:?}\nstrict: {strict:?}\nrecovered: {errors:?}"
    );
    match strict {
        Ok(program) => assert_eq!(snapshot, program, "source: {source:?}"),
        Err(error) => {
            if let Err(lexical) = lex("source.u", source) {
                assert_eq!(lexical.span, error.span);
                if errors.len() < 64 {
                    assert!(
                        errors
                            .iter()
                            .any(|e| e.span == lexical.span && e.message == lexical.message),
                        "lexical error {lexical:?} missing from {errors:?} in {source:?}"
                    );
                }
            }
            for e in errors {
                assert!(
                    source
                        .get(e.span.offset()..e.span.offset() + e.span.len())
                        .is_some()
                );
            }
        }
    }
}

const CASES: &[&str] = &[
    "pub fn* chunks<T>(rows:[T])->Iterator<T> { for row in rows { yield row }; yield from rows }",
    "fn* f()->Iterator<int> { fn yield(from:int)->int:from; let g=||{yield(1)}; yield g() }\nyield(5)",
    "with (open(\"🌱\") as file,\nrows(file) as (head, ...tail), guard(head),) { print(tail) }",
    "let a,b=0,1\n(a,(b,...rest)),...tail = (('🍎', b), pair), a, b",
    "let v: Option<int>=Some(2)\nlet t: fn((int,str))->int=|p:(int,str)|p[0]\n",
    "pub enum R<T>{ OkValue(T) Missing }\nfn read<T>(x:R<T>,fallback:T)->T:match x {OkValue(v):v _:fallback}",
    "if true { let x=1\nx } \nelse:2\n-2\nprint(\"🌱\\n🍏\")",
    "use data.{files as f, records.*}\nlet y=f.x[0,1:2,::-1] @ w ** 2",
    "class C {let x=0 fn increment(){self.x++}}\nimpl Neg for C {fn neg()->int:-self.x}",
    "@factory() pub fn id<Value>(item:Value)->Value:item\nlet x=||{return 1}",
    "extern c \"fixture\" {fn x(a:float,b:float)->float as \"real\"}\n",
    "fn outer(){ let bad=\nlet x=0\nlet y=42z\nlet z=\"\\q\"\nlet n=1e999\n}",
    "let a=1 2 99999999999999999999999; let bad=🤔\nlet safe=3",
];

#[test]
fn valid_and_truncated_programs_have_identical_success_criteria() {
    for (_, source) in CORE_SOURCES {
        parity(source);
    }
    for source in CASES {
        for (end, _) in source.char_indices() {
            parity(&source[..end]);
        }
        parity(source);
    }
}

#[test]
fn single_mutations_cannot_turn_a_failed_parse_into_a_clean_snapshot() {
    let replacements = [
        "",
        "`",
        "\"",
        "\\q",
        "@",
        "-",
        ";",
        ",",
        "☃",
        "\n",
        "{",
        "}",
        "let ",
        "\r\n",
        "--",
        "||",
        "9223372036854775808",
        "[",
        "=>",
        "?",
    ];
    let mut seed = 0x918a_b7c1_4000_1fadu64;
    let mut pick = |n: usize| {
        seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        (seed >> 32) as usize % n
    };
    for _ in 0..4000 {
        let original = CASES[pick(CASES.len())];
        let mut source = original.to_owned();
        let offsets = original
            .char_indices()
            .map(|(i, _)| i)
            .chain([original.len()])
            .collect::<Vec<_>>();
        let from = pick(offsets.len());
        let to = (from + pick(3)).min(offsets.len() - 1);
        source.replace_range(
            offsets[from]..offsets[to],
            replacements[pick(replacements.len())],
        );
        parity(&source);
    }
}

#[test]
fn diagnostics_are_bounded_and_invalid_statements_are_never_silently_accepted() {
    let source = "let x=🤔\n".repeat(4096);
    let (_, errors) = parse_recovering("open.u", &source);
    assert_eq!(errors.len(), 64);
    assert!(parse("open.u", &source).is_err());
}
