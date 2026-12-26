//! Native sequence operators keep receiver identity through real editor queries.
use super::flow::{includes, spot};
use super::*;

const PAYLOAD: &str = r#"pub class Row { fn score() -> int: 1 }
pub class Token { fn decode() -> str: "x" }
pub class Batch { fn train() -> bool: true }
pub fn pair() -> (Row, Token): (Row(), Token())
"#;

fn hover(c: &mut Client, uri: &str, source: &str, marker: &str, expected: &str) {
    let result = c.call("textDocument/hover", spot(uri, source, marker));
    assert!(
        result["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains(expected)),
        "{marker}: expected {expected}, got {result}"
    );
}

#[test]
fn native_sequence_slots_keep_defining_modules_in_checked_and_edited_code() {
    let root = tempfile::tempdir().unwrap();
    let module = root.path().join("payload.u");
    fs::write(&module, PAYLOAD).unwrap();
    let source = r#"use payload as p
class Row { fn shadow() -> int: 1 }
let count = 3
let rows = [p.Row()] * count
let flipped = count * [p.Row()]
let stacked = [[p.Row()] * 4] * 2
let banner = "=" * count
let mask = 16 * "0"
let pair = p.pair()
let fixed = pair * 2
let rev = 2 * pair
let joined = fixed + (p.Batch(),)
let first, second, third, fourth = fixed
let ...prefix, last = joined
let sparse = [p.Row()] * -1
let pads = 0 * [p.Token()]
let reversed = (p.Row(),) + (p.Token(),)
let labels = [p.Token()]
labels *= count
banner *= -4
rows[0].score()
flipped[-1].score()
stacked[1][3].score()
banner.upper()
mask.lower()
fixed[1].decode()
rev[2].score()
joined[-1].train()
first.score()
second.decode()
third.score()
fourth.decode()
last.train()
labels[0].decode()
reversed[0].score()
(pair * -(-2))[3].decode()
(2 * [p.Token()])[0].decode()
for item in rows { item.score() }
"#;
    let mut c = Client::start(root.path(), json!({}));
    let uri = c.open(&root.path().join("native.u"), source);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, ty) in [
        ("let ro§ws =", "rows: [Row]"),
        ("let spa§rse =", "sparse: [Row]"),
        ("let pa§ds =", "pads: [Token]"),
        ("let stac§ked =", "stacked: [[Row]]"),
        ("let ba§nner =", "banner: str"),
        ("let ma§sk =", "mask: str"),
        ("let fi§xed =", "fixed: (Row, Token, Row, Token)"),
        ("let re§v =", "rev: (Row, Token, Row, Token)"),
        ("let jo§ined =", "joined: (Row, Token, Row, Token, Batch)"),
    ] {
        hover(&mut c, &uri, source, marker, ty);
    }
    let hints = c.call(
        "textDocument/inlayHint",
        json!({"textDocument":{"uri":uri}}),
    );
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["label"] == ": (Row, Token, Row, Token)")
    );
    let partial = source.replace("rev[2].score()", "rev[2].");
    for (i, text) in [source, &partial].into_iter().enumerate() {
        if i > 0 {
            c.change(&uri, text, 2);
        }
        for (marker, name) in [
            ("rows[0].§score", "score"),
            ("flipped[-1].§score", "score"),
            ("stacked[1][3].§score", "score"),
            ("banner.§upper", "toUppercase"),
            ("mask.§lower", "toLowercase"),
            ("fixed[1].§decode", "decode"),
            ("rev[2].§", "score"),
            ("joined[-1].§train", "train"),
            ("first.§score", "score"),
            ("second.§decode", "decode"),
            ("third.§score", "score"),
            ("fourth.§decode", "decode"),
            ("last.§train", "train"),
            ("labels[0].§decode", "decode"),
            ("reversed[0].§score", "score"),
            ("-(-2))[3].§decode", "decode"),
            ("Token()])[0].§decode", "decode"),
            ("item.§score", "score"),
        ] {
            includes(&mut c, &uri, text, marker, name);
        }
        let target = c.call(
            "textDocument/typeDefinition",
            spot(&uri, text, "fi§rst.score"),
        );
        assert_eq!(target[0]["uri"], file(&module), "{target}");
        assert_eq!(target[0]["range"]["start"]["line"], 0, "{target}");
        let def = c.call(
            "textDocument/definition",
            spot(&uri, text, "joined[-1].tr§ain"),
        );
        assert_eq!(def[0]["uri"], file(&module), "{def}");
        assert_eq!(def[0]["range"]["start"]["line"], 2, "{def}");
    }
    c.finish();
}

#[test]
fn sequence_callbacks_use_the_correct_declared_slot_during_recovery() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let header = "class Row { fn score() -> int: 1 }\nclass Token { fn decode() -> str: \"x\" }\n";
    let uri = c.open(&root.path().join("callbacks.u"), header);
    for (i, (binding, name)) in [
        ("let f: [fn(Row) -> int] = [|x| x.§score()] * 3", "score"),
        ("let f: [fn(Row) -> int] = 3 * [|x| x.§score()]", "score"),
        ("let f: [fn(Row) -> int] = [] + [|x| x.§score()]", "score"),
        ("let f: (fn(Row) -> int, fn(Row) -> int) = (|x| x.§score(),) * 2", "score"),
        ("let f: (fn(Row) -> int, fn(Token) -> str) = (|x| x.score(),) + (|t| t.§decode(),)", "decode"),
        ("let f: (fn(Row) -> int, fn(Row) -> int, fn(Token) -> str) = 2 * (|x| x.score(),) + (|t| t.§decode(),)", "decode"),
    ].into_iter().enumerate() {
        let partial = binding.replace(&format!("{name}()"), "");
        for (n, marked) in [binding, &partial].into_iter().enumerate() {
            let source = format!("{header}{}", marked.replace('§', ""));
            c.change(&uri, &source, 2 + (i*2+n) as u32);
            includes(&mut c, &uri, &source, marked, name);
            if n == 0 {
                assert!(c.diagnostics(&uri).is_empty(), "{binding}: {:?}", c.diagnostics(&uri));
            }
        }
    }
    c.finish();
}

#[test]
fn invalid_counts_and_tuple_writes_defer_to_compiler_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Row { fn score() -> int: 1 }\n",
        "class Token { fn decode() -> str: \"x\" }\n",
        "let pair = (Row(), Token())\n",
        "let n = 2\n",
        "let bad = [Row()] * true\n",
        "1.5 * pair\n",
        "\"pad\" * &n\n",
        "let refcount = &n\n",
        "refcount * [Token()]\n",
        "let mul = n.mul\n",
        "mul([Row()])\n",
        "pair *= 2\n",
        "pair += (Row(),)\n",
        "pair[-1].decode()\n",
        "let good = (*refcount) * [Row()]\n",
        "good[0].score()\n",
    );
    let uri = c.open(&root.path().join("errors.u"), source);
    c.sync(&uri);
    let diagnostics = c.diagnostics(&uri);
    for (line, message) in [
        (4, "int count, found bool"),
        (5, "int count, found float"),
        (6, "int count, found &int"),
        (8, "int count, found &int"),
        (10, "expected type int"),
        (11, "changes the length of a fixed tuple"),
        (12, "changes the length of a fixed tuple"),
    ] {
        assert!(
            diagnostics
                .iter()
                .any(|d| d["range"]["start"]["line"] == line
                    && d["message"]
                        .as_str()
                        .is_some_and(|msg| msg.contains(message))),
            "{line}: {diagnostics:?}"
        );
    }
    assert_eq!(diagnostics.len(), 7, "{diagnostics:?}");
    includes(&mut c, &uri, source, "pair[-1].§decode", "decode");
    includes(&mut c, &uri, source, "good[0].§score", "score");
    c.finish();
}

#[test]
fn bounded_shapes_preserve_aliases_beyond_the_editor_prefix_and_widen_unknown_counts() {
    let root = tempfile::tempdir().unwrap();
    let module = root.path().join("payload.u");
    fs::write(&module, PAYLOAD).unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "use payload as p\n",
        "class Row { fn shadow() -> int: 1 }\n",
        "let pair = p.pair()\n",
        "let count = 2\n",
        "let large = pair * 1_000\n",
        "let extended = large + (p.Row(),)\n",
        "let start, ..._, end = extended\n",
        "large[1024].score()\n",
        "large[-2].score()\n",
        "large[::-1][1].score()\n",
        "start.score()\nend.score()\n",
        "let dynamic = pair * count\n",
        "let zero = 0 * pair\n",
        "let negative = pair * -2\n",
        "let huge = pair * 9223372036854775807\n",
        "let nested = 2 * huge\n",
        "dynamic[0].unknown()\nzero[0].unknown()\nnegative[0].unknown()\n",
        "huge[0].unknown()\nnested.unknown()\n",
    );
    let uri = c.open(&root.path().join("bounded.u"), source);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for marker in [
        "large[1024].§score",
        "large[-2].§score",
        "large[::-1][1].§score",
        "start.§score",
        "end.§score",
    ] {
        let result = c.call("textDocument/completion", spot(&uri, source, marker));
        let names = labels(&result);
        assert!(
            names.contains(&"score") && !names.contains(&"shadow"),
            "{marker}: {names:?}"
        );
    }
    let def = c.call(
        "textDocument/typeDefinition",
        spot(&uri, source, "en§d.score()"),
    );
    assert_eq!(def[0]["uri"], file(&module), "{def}");
    for marker in [
        "dynamic[0].§unknown",
        "zero[0].§unknown",
        "negative[0].§unknown",
        "huge[0].§unknown",
        "nested.§unknown",
    ] {
        let result = c.call("textDocument/completion", spot(&uri, source, marker));
        let names = labels(&result);
        assert!(
            !names
                .iter()
                .any(|s| matches!(*s, "score" | "decode" | "shadow" | "mul")),
            "{marker}: {names:?}"
        );
    }
    c.finish();
}

#[test]
fn python_reflected_multiply_is_distinct_from_repeating_a_native_container() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("samples.pyi"),
        concat!(
            "class Scaled:\n",
            "    def norm(self) -> float: ...\n",
            "class Sample:\n",
            "    def predict(self) -> int: ...\n",
            "    def __rmul__(self, n: int) -> Scaled: ...\n",
            "    def __mul__(self, n: int) -> Scaled: ...\n",
            "def sample() -> Sample: ...\n",
        ),
    )
    .unwrap();
    let source = concat!(
        "use samples as s\n",
        "let x = s.sample()\n",
        "let scaled = 2 * x\n",
        "let product = x * 2\n",
        "let rows = 2 * [x]\n",
        "let pack = (x, scaled) * 3 + (x,)\n",
        "scaled.norm()\nproduct.norm()\nrows[1].predict()\n",
        "pack[3].norm()\npack[-1].predict()\n",
    );
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("signals.u"), source);
    assert_eq!(c.inspect("samples")["errors"], json!([]));
    for (marker, member) in [
        ("scaled.§norm", "norm"),
        ("product.§norm", "norm"),
        ("rows[1].§predict", "predict"),
        ("pack[3].§norm", "norm"),
        ("pack[-1].§predict", "predict"),
    ] {
        includes(&mut c, &uri, source, marker, member);
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn large_literal_repetition_and_concatenation_follow_the_original_expression() {
    let root = tempfile::tempdir().unwrap();
    let module = root.path().join("payload.u");
    fs::write(&module, PAYLOAD).unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = format!(
        concat!(
            "use payload as p\n",
            "class Row {{ fn shadow() -> int: 1 }}\n",
            "let row = ({}p.Row(),)\n",
            "let copies = 2 * row\n",
            "let result = copies + (p.Batch(),)\n",
            "let ..._, penultimate, final = result\n",
            "row[-1].score()\n",
            "copies[80].score()\n",
            "result[-2].score()\n",
            "penultimate.score()\n",
            "final.train()\n",
        ),
        "0, ".repeat(80)
    );
    let uri = c.open(&root.path().join("literal.u"), &source);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for marker in [
        "row[-1].§score",
        "copies[80].§score",
        "result[-2].§score",
        "penultimate.§score",
    ] {
        includes(&mut c, &uri, &source, marker, "score");
    }
    includes(&mut c, &uri, &source, "final.§train", "train");
    let ty = c.call(
        "textDocument/typeDefinition",
        spot(&uri, &source, "penultim§ate.score"),
    );
    assert_eq!(ty[0]["uri"], file(&module), "{ty}");
    c.finish();
}
