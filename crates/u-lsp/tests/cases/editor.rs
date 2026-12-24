//! Position and capability sensitive behavior shared by editors.
use super::*;

fn with_snippets(root: &Path) -> Client {
    Client::with_capabilities(
        root,
        json!({"workspaceTrusted":true}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
}

fn item(c: &mut Client, uri: &str, line: u32, col: u32, name: &str) -> Value {
    let response = c.call("textDocument/completion", at(uri, line, col));
    response["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["label"] == name)
        .unwrap_or_else(|| panic!("missing {name} at {line}:{col} in {:?}", labels(&response)))
        .clone()
}

#[test]
fn snippets_follow_the_client_and_the_current_position() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("edit.u");
    let source = "fn sum(left: int, right: int) -> int: left + right\nlet add = sum\nsum(1, 2)\n";
    let mut c = with_snippets(root.path());
    let uri = c.open(&path, source);
    let call = item(&mut c, &uri, 1, 12, "sum");
    assert_eq!(call["insertTextFormat"], 2);
    let mut invalid = call.clone();
    invalid["data"][2] = json!(u64::MAX);
    assert!(
        c.call("completionItem/resolve", invalid)
            .get("documentation")
            .is_none()
    );
    assert_eq!(call["insertText"], "sum(${1:left}, ${2:right})$0");
    for col in [0, 1, 3] {
        assert!(
            item(&mut c, &uri, 2, col, "sum")
                .get("insertText")
                .is_none()
        );
    }
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"u":{"completion":{"callSnippets":false}}}}),
    );
    assert!(
        item(&mut c, &uri, 1, 12, "sum")
            .get("insertTextFormat")
            .is_none()
    );
    c.change(&uri, "let renamed = 1\n", 2);
    let stale = c.call("completionItem/resolve", call.clone());
    assert!(stale.get("documentation").is_none());
    c.notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}));
    // Same version, name and selection offset in a new editor snapshot.
    let reopened = c.open(&path, "fn sum(value: int) -> int: value\n");
    c.sync(&reopened);
    let stale = c.call("completionItem/resolve", call);
    assert!(stale.get("documentation").is_none());
    c.finish();
    let mut plain = Client::start(root.path(), json!({"callSnippets":true}));
    let uri = plain.open(&path, source);
    assert!(
        item(&mut plain, &uri, 1, 12, "sum")
            .get("insertText")
            .is_none()
    );
    plain.finish();
}

#[test]
fn native_snippets_insert_only_required_inputs_and_keep_variadics_open() {
    let root = tempfile::tempdir().unwrap();
    let mut c = with_snippets(root.path());
    let text = concat!(
        "let output = print\n",
        "let rows = zip\n",
        "let low = min\n",
        "let parts = \"text\".split\n",
        "let merge = \",\".join\n",
        "let groups = batched\n",
    );
    let uri = c.open(&root.path().join("intrinsics.u"), text);
    for (line, name, expected) in [
        (0, "print", "print($0)"),
        (1, "zip", "zip($0)"),
        (2, "min", "min(${1:items})$0"),
        (3, "split", "split($0)"),
        (4, "join", "join(${1:parts})$0"),
        (5, "batched", "batched(${1:items}, ${2:n})$0"),
    ] {
        let col = text.lines().nth(line).unwrap().len();
        let value = item(&mut c, &uri, line as u32, col as u32, name);
        assert_eq!(value["insertText"], expected, "{name}: {value}");
    }
    c.finish();
}

#[test]
fn unbound_inherited_methods_static_methods_and_keyword_documentation() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("drawing.py"),
        r#"class Base:
    def paint(self, color: str, /, *, size: int, bold: bool = False) -> str:
        """Paint a sample.

        Args:
            color: Fill color.
            size: Width in pixels.
            bold: Draw a border.
        """
        return color
    @classmethod
    def create(cls, name: str): return cls()
    @staticmethod
    def encode(text: str) -> str: return text
    def __add__(self, other): return self

class Brush(Base):
    pass
"#,
    )
    .unwrap();
    let source = concat!(
        "use drawing as d\nlet brush = d.Brush()\n",
        "brush.paint(\"red\", size: 8)\n",
        "d.Brush.paint(brush, \"red\", size: 8)\n",
        "d.Brush.create(\"one\")\nd.Brush.encode(\"abc\")\n",
        "let apply = brush.paint\n"
    );
    let mut c = with_snippets(root.path());
    let uri = c.open(&root.path().join("art.u"), source);
    assert_eq!(c.inspect("drawing")["errors"], json!([]));
    let result = c.call("textDocument/completion", at(&uri, 6, 18));
    assert!(!labels(&result).contains(&"__add__"));
    let paint = item(&mut c, &uri, 6, 18, "paint");
    assert_eq!(paint["insertText"], "paint(${1:color}, size: ${2:size})$0");
    for (line, extra) in [(2, 0), (3, 1)] {
        let row = source.lines().nth(line).unwrap();
        let cursor = row.find('8').unwrap() as u32;
        let help = c.call("textDocument/signatureHelp", at(&uri, line as u32, cursor));
        let shape = &help["signatures"][0];
        assert_eq!(
            shape["parameters"].as_array().unwrap().len(),
            3 + extra,
            "{help}"
        );
        assert_eq!(help["activeParameter"], 1 + extra);
        assert_eq!(
            shape["parameters"][1 + extra]["documentation"]["value"],
            "Width in pixels."
        );
        let key = row.find("size").unwrap() as u32;
        let hover = c.call("textDocument/hover", at(&uri, line as u32, key + 1));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("Width in pixels."),
            "{hover}"
        );
        let suggestion = item(&mut c, &uri, line as u32, key, "size:");
        assert_eq!(suggestion["insertText"], "size");
        assert_eq!(suggestion["documentation"]["value"], "Width in pixels.");
    }
    for line in [4, 5] {
        let help = c.call("textDocument/signatureHelp", at(&uri, line, 16));
        assert_eq!(
            help["signatures"][0]["parameters"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "{help}"
        );
    }
    c.change(&uri, &format!("{source}brush.paint(\"red\", si"), 2);
    assert_eq!(item(&mut c, &uri, 7, 21, "size:")["insertText"], "size: ");
    c.finish();
}

#[test]
fn completion_never_executes_a_module_and_only_suggests_known_imports() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("tools.py"),
        "def width(text: str) -> int: return len(text)\n",
    )
    .unwrap();
    let mut c = with_snippets(root.path());
    let uri = c.open(&root.path().join("main.u"), "use tools\n");
    let before = c.call("textDocument/completion", at(&uri, 0, 6));
    assert!(!labels(&before).contains(&"tools"));
    assert_eq!(c.inspect("tools")["errors"], json!([]));
    let after = item(&mut c, &uri, 0, 6, "tools");
    assert_eq!(after["kind"], 9);
    c.change(&uri, "use tools\nuse tools.w", 2);
    assert!(
        item(&mut c, &uri, 1, 11, "width")
            .get("insertText")
            .is_none()
    );
    c.finish();
}
