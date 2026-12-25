//! End-to-end editor regressions. Exercise the installed protocol shape,
//! including async notifications interleaved with ordinary request replies.

use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
use url::Url;

struct Client {
    child: Child,
    input: ChildStdin,
    messages: Receiver<Value>,
    notifications: Vec<Value>,
    seq: i64,
}

fn file(path: &Path) -> String {
    Url::from_file_path(path).unwrap().to_string()
}
fn pos(line: u32, character: u32) -> Value {
    json!({"line":line,"character":character})
}
fn range(line: u32, start: u32, end: u32) -> Value {
    json!({"start":pos(line,start),"end":pos(line,end)})
}
fn at(uri: &str, line: u32, col: u32) -> Value {
    json!({"textDocument":{"uri":uri},"position":pos(line,col)})
}
fn labels(items: &Value) -> Vec<&str> {
    items["items"]
        .as_array()
        .expect("completion list")
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect()
}

impl Client {
    fn start(root: &Path, options: Value) -> Self {
        Self::with_capabilities(root, options, json!({}))
    }
    fn with_capabilities(root: &Path, options: Value, capabilities: Value) -> Self {
        Self::launch(
            root,
            options,
            capabilities,
            Command::new(env!("CARGO_BIN_EXE_u-lsp")),
        )
    }
    // Opt-in package tests use the repository Python explicitly. Their
    // temporary workspace folders are separate projects from the server's
    // point of view and should not discover an ancestor's environment.
    fn project(root: &Path, mut options: Value) -> Self {
        let python = u_project::python_interpreter(Path::new(env!("CARGO_MANIFEST_DIR")));
        options["pythonInterpreter"] = json!(python);
        Self::start(root, options)
    }
    fn launch(root: &Path, options: Value, capabilities: Value, mut server: Command) -> Self {
        let mut child = server
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (tx, messages) = mpsc::channel();
        thread::spawn(move || {
            loop {
                let mut line = String::new();
                if output.read_line(&mut line).unwrap_or_default() == 0 {
                    break;
                }
                let len = line
                    .strip_prefix("Content-Length: ")
                    .unwrap()
                    .trim()
                    .parse::<usize>()
                    .unwrap();
                line.clear();
                output.read_line(&mut line).unwrap();
                assert_eq!(line, "\r\n");
                let mut bytes = vec![0; len];
                output.read_exact(&mut bytes).unwrap();
                if tx.send(serde_json::from_slice(&bytes).unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            child,
            input,
            messages,
            notifications: vec![],
            seq: 0,
        };
        let result = this.call(
            "initialize",
            json!({"rootUri":file(root),"initializationOptions":options,"capabilities":capabilities}),
        );
        assert_eq!(result["capabilities"]["positionEncoding"], "utf-16");
        assert_eq!(
            result["capabilities"]["codeActionProvider"]["codeActionKinds"],
            json!(["quickfix"])
        );
        this.notify("initialized", json!({}));
        this
    }

    fn send(&mut self, msg: Value) {
        let body = serde_json::to_vec(&msg).unwrap();
        write!(self.input, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
        self.input.write_all(&body).unwrap();
        self.input.flush().unwrap();
    }
    fn notify(&mut self, method: &str, p: Value) {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":p}));
    }
    fn begin(&mut self, method: &str, p: Value) -> i64 {
        self.seq += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.seq,"method":method,"params":p}));
        self.seq
    }
    fn read(&mut self, id: i64) -> Value {
        loop {
            let msg = self
                .messages
                .recv_timeout(Duration::from_secs(20))
                .expect("LSP reply");
            if msg["id"] == id {
                return msg;
            }
            self.notifications.push(msg);
        }
    }
    fn call(&mut self, method: &str, p: Value) -> Value {
        let id = self.begin(method, p);
        let response = self.read(id);
        assert!(
            response.get("error").is_none(),
            "{method} failed: {response}"
        );
        response["result"].clone()
    }
    fn open(&mut self, path: &Path, text: &str) -> String {
        let uri = file(path);
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument":{"languageId":"u","uri":uri,"text":text,"version":1}}),
        );
        uri
    }
    fn change(&mut self, uri: &str, text: &str, version: u32) {
        self.notify(
            "textDocument/didChange",
            json!({"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}),
        );
    }
    fn sync(&mut self, uri: &str) -> Value {
        self.call("textDocument/documentSymbol", at(uri, 0, 0))
    }
    fn diagnostics(&self, uri: &str) -> Vec<Value> {
        self.notifications
            .iter()
            .rev()
            .find(|n| n["method"] == "textDocument/publishDiagnostics" && n["params"]["uri"] == uri)
            .and_then(|n| n["params"]["diagnostics"].as_array())
            .cloned()
            .unwrap_or_default()
    }
    fn inspect(&mut self, module: &str) -> Value {
        self.call(
            "workspace/executeCommand",
            json!({"command":"u.python.inspect","arguments":[module]}),
        )
    }
    fn finish(mut self) {
        self.call("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn l01_to_l04_scope_identity_and_item_resolution() {
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main.u");
    fs::write(&main, "let disk = 3\n").unwrap();
    fs::write(temp.path().join("other.u"), "let count = 4\nprint(count)\n").unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let uri=c.open(&main,"let count = 1\nfn inc(count: int) -> int: count + 1\nprint(inc(count))\nfn user(name: str): print(name)\n");
    let mut rename = at(&uri, 0, 7);
    rename["newName"] = json!("total");
    let changes = c.call("textDocument/rename", rename.clone());
    assert_eq!(changes["changes"].as_object().unwrap().len(), 1);
    let edits = changes["changes"][&uri].as_array().unwrap();
    assert_eq!(edits.len(), 2);
    assert_eq!(edits[0]["range"], range(0, 4, 9));
    assert_eq!(edits[1]["range"], range(2, 10, 15));
    for bad in ["return", "inc", "print", "self", "bad name"] {
        rename["newName"] = json!(bad);
        assert_eq!(c.call("textDocument/rename", rename.clone()), Value::Null);
    }
    assert_eq!(
        c.call("textDocument/prepareRename", at(&uri, 2, 2)),
        Value::Null
    );
    let print = c.call("textDocument/definition", at(&uri, 2, 2));
    assert_eq!(print[0]["uri"], "u://stdlib/core/prelude.u");
    assert!(
        c.call("u/virtualDocument", json!({"uri":print[0]["uri"]}))
            .as_str()
            .unwrap()
            .contains("fn print")
    );
    assert_eq!(
        c.call("textDocument/definition", at(&uri, 1, 29))[0]["range"],
        range(1, 7, 12)
    );
    assert_eq!(
        c.call("textDocument/definition", at(&uri, 3, 27))[0]["range"],
        range(3, 8, 12)
    );
    let refs = c.call("textDocument/references", at(&uri, 0, 7));
    assert_eq!(refs, json!([{"uri":uri,"range":range(2,10,15)}]));
    let highlights = c.call("textDocument/documentHighlight", at(&uri, 0, 7));
    assert_eq!(highlights.as_array().unwrap().len(), 2);

    let items = c.call("textDocument/completion", at(&uri, 2, 8));
    let inc = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["label"] == "inc")
        .unwrap();
    let resolved = c.call("completionItem/resolve", inc.clone());
    assert_eq!(resolved["label"], "inc");
    assert!(
        resolved["documentation"]["value"]
            .as_str()
            .unwrap()
            .contains("inc(count: int)")
    );
    assert!(resolved.get("jsonrpc").is_none());
    let lens = c.call("textDocument/codeLens", at(&uri, 0, 0));
    let resolved = c.call("codeLens/resolve", lens[0].clone());
    assert_eq!(resolved["command"]["title"], "1 reference");
    assert_eq!(
        resolved["command"]["arguments"],
        json!([uri,pos(1,3),[{"uri":uri,"range":range(2,6,9)}]])
    );
    let item = c.call("textDocument/prepareCallHierarchy", at(&uri, 1, 4));
    for method in ["callHierarchy/incomingCalls", "callHierarchy/outgoingCalls"] {
        assert_eq!(c.call(method, json!({"item":item[0]})), json!([]));
    }

    c.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri":uri,"type":2}]}),
    );
    assert_eq!(c.sync(&uri)[0]["name"], "count");
    c.finish();
}

#[test]
fn l05_l06_l10_interfaces_overlays_and_graph_invalidation() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("api.ui");
    fs::write(&path, "module api\nfn run(p: int) -> str\n").unwrap();
    fs::write(
        temp.path().join("unrelated.ui"),
        "module unfinished\nfn broken(",
    )
    .unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let main = c.open(&temp.path().join("main.u"), "use api\napi.run(2)\n");
    let defined = c.call("textDocument/definition", at(&main, 1, 5));
    assert_eq!(defined[0]["uri"], file(&path));
    assert_eq!(defined[0]["range"], range(1, 3, 6));
    let items = c.call("textDocument/completion", at(&main, 2, 0));
    assert!(!labels(&items).contains(&"p") && !labels(&items).contains(&"run"));
    assert!(labels(&items).contains(&"for") && labels(&items).contains(&"in"));
    assert!(c.diagnostics(&main).is_empty());
    let api = c.open(&path, "module api\nfn broken(");
    c.sync(&main);
    assert!(!c.diagnostics(&api).is_empty());
    c.change(&api, "module api\nfn run(p: str) -> str\n", 2);
    c.sync(&main);
    assert!(c.diagnostics(&api).is_empty());
    assert!(!c.diagnostics(&main).is_empty());
    c.notify("textDocument/didClose", json!({"textDocument":{"uri":api}}));
    c.sync(&main);
    assert!(c.diagnostics(&main).is_empty());
    c.change(&main, "let a: int = \"bad\"\nlet b: str = 42\n", 2);
    c.sync(&main);
    assert_eq!(c.diagnostics(&main).len(), 2);
    c.change(&main, "let a = \nlet b = \n", 3);
    c.sync(&main);
    assert_eq!(c.diagnostics(&main).len(), 2);
    c.change(&main, "let a = \"unfinished", 4);
    c.sync(&main);
    assert!(!c.diagnostics(&main).is_empty());
    c.finish();
}

#[test]
fn l07_l08_ranges_utf16_literal_safety_and_verified_actions() {
    let temp = tempfile::tempdir().unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let uri = c.open(
        &temp.path().join("m # %20 ñ.u"),
        "fn f(x: int) {\r\nprint(\"a   \r\n  😀b\")\r\n}\r\nlet other = 1   \r\n",
    );
    let mut p = at(&uri, 4, 1);
    p["range"] = range(4, 0, 10);
    p["options"] = json!({"tabSize":2,"insertSpaces":true});
    assert_eq!(c.call("textDocument/rangeFormatting", p.clone()), json!([]));
    let edits = c.call("textDocument/formatting", p.clone());
    assert_eq!(
        edits,
        json!([{"range":range(1,0,0),"newText":"  "},{"range":range(4,13,16),"newText":""}])
    );
    let hints = c.call("textDocument/inlayHint", p.clone());
    assert_eq!(hints[0]["position"], pos(4, 9));
    assert_eq!(hints[0]["label"], ": int");
    assert_eq!(hints.as_array().unwrap().len(), 1);
    let tokens = c.call("textDocument/semanticTokens/range", p.clone());
    assert_eq!(tokens["data"][0], 4);
    assert_eq!(tokens["data"].as_array().unwrap().len(), 10);
    p["range"] = range(2, 0, 7);
    assert_eq!(
        c.call("textDocument/semanticTokens/range", p.clone())["data"],
        json!([2, 0, 6, 18, 0])
    );
    p["range"] = range(1, 0, 0);
    assert_eq!(
        c.call("textDocument/semanticTokens/range", p.clone())["data"],
        json!([])
    );
    assert_eq!(c.call("textDocument/inlayHint", p.clone()), json!([]));
    c.change(
        &uri,
        "print(\"{\")\nlet callback: fn(int) -> int = |x: int| x\n",
        2,
    );
    p["range"] = range(0, 0, 10);
    assert_eq!(c.call("textDocument/codeAction", p.clone()), json!([]));
    c.change(&uri, "fn f(x): print(x)\n", 3);
    let actions = c.call("textDocument/codeAction", p);
    assert_eq!(actions[0]["edit"]["changes"][&uri][0]["newText"], ": any");
    c.change(&uri, "let y = 1\n", 4);
    c.change(&uri, "let stale = 1\n", 3);
    assert_eq!(c.sync(&uri)[0]["name"], "y");
    c.finish();
}

#[test]
fn l09_l11_signatures_calls_comparisons_and_hierarchies() {
    let temp = tempfile::tempdir().unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let main = c.open(
        &temp.path().join("main.u"),
        concat!(
            "fn outer(a: int, b: int) -> int: a + b\n",
            "fn inner(x: int) -> int: x\n",
            "outer(inner(2), 3)\n",
            "fn useIt() -> int: outer(inner(2), 3)\n",
            "fn noise(): print(\"inner(0)\") # outer(1,2)\n",
            "let a = 3\nlet b = 4\nif a < b { print(b) }\nlet cmp = 1 < 2\n",
            "outer(b: 3, a: 2)\n",
        ),
    );
    let help = c.call("textDocument/signatureHelp", at(&main, 2, 16));
    assert!(
        help["signatures"][0]["label"]
            .as_str()
            .unwrap()
            .contains("outer(")
    );
    assert_eq!(help["activeParameter"], 1);
    assert_eq!(
        c.call("textDocument/signatureHelp", at(&main, 9, 8))["activeParameter"],
        1
    );
    let mut p = at(&main, 7, 0);
    p["range"] = range(7, 7, 8);
    assert_eq!(
        c.call("textDocument/semanticTokens/range", p.clone())["data"],
        json!([7, 7, 1, 8, 0])
    );
    p["range"] = range(8, 0, 15);
    assert_eq!(c.call("textDocument/inlayHint", p)[0]["label"], ": bool");
    let caller = c.call("textDocument/prepareCallHierarchy", at(&main, 3, 5));
    let outgoing = c.call("callHierarchy/outgoingCalls", json!({"item":caller[0]}));
    assert_eq!(outgoing.as_array().unwrap().len(), 2);
    let callee = c.call("textDocument/prepareCallHierarchy", at(&main, 0, 4));
    let incoming = c.call("callHierarchy/incomingCalls", json!({"item":callee[0]}));
    assert_eq!(incoming.as_array().unwrap().len(), 1);
    assert_eq!(incoming[0]["from"]["name"], "useIt");
    assert_eq!(incoming[0]["fromRanges"], json!([range(3, 19, 24)]));
    c.finish();
}

#[test]
fn class_fields_members_and_implementation_edges_are_receiver_specific() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = Client::start(tmp.path(), json!({}));
    let uri = c.open(
        &tmp.path().join("main.u"),
        concat!(
            "class Red { let value = 1\n fn read() -> int: self.value }\n",
            "class Blue { let value = 2 }\n",
            "let red = Red()\nlet blue = Blue()\n",
            "print(red.value)\nprint(blue.value)\n",
            "interface Named { fn name() -> str }\n",
            "impl Named for Red { fn name() -> str: \"red\" }\n",
            "class Dark: Red {}\n",
        ),
    );
    let mut p = at(&uri, 5, 11);
    let red = c.call("textDocument/definition", p.clone());
    let blue = c.call("textDocument/definition", at(&uri, 6, 12));
    assert_eq!(red[0]["range"], range(0, 16, 21));
    assert_eq!(blue[0]["range"], range(2, 17, 22));
    let fields = c.call("textDocument/completion", at(&uri, 5, 10));
    assert!(labels(&fields).contains(&"value") && labels(&fields).contains(&"read"));
    assert!(!labels(&fields).contains(&"red"));
    p["newName"] = json!("rating");
    let result = c.call("textDocument/rename", p);
    let lines = result["changes"][&uri]
        .as_array()
        .unwrap()
        .iter()
        .map(|edit| edit["range"]["start"]["line"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(lines, [0, 1, 5]);
    let ty = c.call("textDocument/typeDefinition", at(&uri, 5, 7));
    assert_eq!(ty[0]["range"], range(0, 6, 9));
    let implementation = c.call("textDocument/implementation", at(&uri, 7, 11));
    assert_eq!(implementation[0]["range"], range(0, 6, 9));
    let item = c.call("textDocument/prepareTypeHierarchy", at(&uri, 0, 7));
    let sup = c.call("typeHierarchy/supertypes", json!({"item":item[0]}));
    assert_eq!(sup[0]["name"], "Named");
    let sub = c.call("typeHierarchy/subtypes", json!({"item":item[0]}));
    assert_eq!(sub[0]["name"], "Dark");
    let outline = c.sync(&uri);
    assert_eq!(outline[0]["children"][1]["name"], "read");
    c.finish();
}

#[test]
fn aliases_links_cross_file_binding_and_unsaved_dependency() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("utils.u");
    fs::write(
        &path,
        "pub fn plus(x: int) -> int: x + 1\nfn private(): print(0)\n",
    )
    .unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let uri = c.open(
        &temp.path().join("main.u"),
        concat!(
            "use utils as helpers\nuse utils.plus as add\n",
            "let a = helpers.plus(2)\nlet b = add(2)\n",
        ),
    );
    let result = c.call("textDocument/definition", at(&uri, 3, 9));
    assert_eq!(result[0]["uri"], file(&path));
    let links = c.call("textDocument/documentLink", at(&uri, 0, 0));
    assert_eq!(links[0]["target"], file(&path));
    let items = c.call("textDocument/completion", at(&uri, 2, 16));
    assert_eq!(labels(&items), vec!["plus"]);
    let mut rename = at(&uri, 3, 9);
    rename["newName"] = json!("bump");
    let result = c.call("textDocument/rename", rename);
    assert_eq!(result["changes"].as_object().unwrap().len(), 1);
    assert_eq!(result["changes"][&uri].as_array().unwrap().len(), 2);
    let mut rename = at(&uri, 2, 17);
    rename["newName"] = json!("bump");
    let result = c.call("textDocument/rename", rename);
    assert_eq!(result["changes"][&file(&path)].as_array().unwrap().len(), 1);
    assert_eq!(result["changes"][&uri].as_array().unwrap().len(), 2);
    let dep = c.open(&path, "pub fn plus(x: str) -> str: x\n");
    c.sync(&uri);
    assert!(!c.diagnostics(&uri).is_empty());
    c.notify("textDocument/didClose", json!({"textDocument":{"uri":dep}}));
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty());
    c.finish();
}

#[test]
fn l12_trust_local_u_and_multiline_strings_never_execute_python() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("localstub.u"), "pub let answer = 42\n").unwrap();
    for name in ["localstub", "hidden", "disabled"] {
        fs::write(
            tmp.path().join(format!("{name}.py")),
            "open('ran', 'w').close()\n",
        )
        .unwrap();
    }
    for options in [
        json!({"pythonAutoInspect":true}),
        json!({"workspaceTrusted":true}),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true}),
    ] {
        let mut c = Client::start(tmp.path(), options.clone());
        let imports = if options["pythonAutoInspect"] == true && options["workspaceTrusted"] == true
        {
            "use localstub\nlet value = \"text\nuse hidden\nmore\"\n"
        } else {
            "use disabled\n"
        };
        let uri = c.open(&tmp.path().join("main.u"), imports);
        c.change(&uri, &format!("{imports}let v = 3\n"), 2);
        c.sync(&uri);
        let diagnostics = c
            .notifications
            .iter()
            .filter(|n| {
                n["method"] == "textDocument/publishDiagnostics" && n["params"]["uri"] == uri
            })
            .count();
        assert_eq!(diagnostics, 2);
        if options["workspaceTrusted"] == true {
            // A successful independent request also acts as an async barrier.
            assert_eq!(c.inspect("types")["errors"], json!([]));
        } else {
            let id = c.begin(
                "workspace/executeCommand",
                json!({"command":"u.python.inspect","arguments":["disabled"]}),
            );
            assert_eq!(c.read(id)["error"]["code"], -32602);
        }
        c.finish();
        assert!(!tmp.path().join("ran").exists());
    }
}

#[test]
fn l13_python_metadata_noise_source_members_chain_and_dotted_imports() {
    let tmp = tempfile::tempdir().unwrap();
    let py = tmp.path().join("sample.py");
    fs::write(
        &py,
        concat!(
            "import os, sys, math\nprint(17)\nos.write(1, b'noise' * 40000)\n",
            "print('ignored' * 50000, file=sys.stderr)\n",
            "class Record:\n",
            "    def run(self, prefix: str, *, count: int = 1) -> str:\n",
            "        return prefix * count\n",
            "    @property\n    def title(self): return 'ok'\n",
            "def greet(name: str) -> Record:\n    return Record()\n",
            "greet.__doc__ = 'A greeting. ' + 'q'*200000\n",
            "answer = 42\n",
        ),
    )
    .unwrap();
    let mut c = Client::start(
        tmp.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":false}),
    );
    let uri = c.open(
        &tmp.path().join("main.u"),
        concat!(
            "use sample as s\nlet rec = s.greet(\"Ada\")\nrec.run(\"Hi\", count: 2)\n",
            "print(s.answer)\nuse math.sqrt as root\nprint(root(4.0))\n",
            "use python\nlet lib = python.import_module(\"sample\")\nlib.greet(\"A\")\n"
        ),
    );
    assert_eq!(c.inspect("sample")["errors"], json!([]));
    let hover = c.call("textDocument/hover", at(&uri, 1, 13));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("A greeting.")
    );
    let def = c.call("textDocument/definition", at(&uri, 1, 13));
    assert_eq!(def[0]["uri"], file(&py));
    assert_eq!(def[0]["range"]["start"], pos(9, 0));
    let def = c.call("textDocument/definition", at(&uri, 3, 10));
    assert_eq!(def[0]["range"]["start"], pos(12, 0));
    let items = c.call("textDocument/completion", at(&uri, 2, 4));
    assert!(labels(&items).contains(&"run") && labels(&items).contains(&"title"));
    let help = c.call("textDocument/signatureHelp", at(&uri, 2, 20));
    assert_eq!(help["activeParameter"], 1);
    assert!(
        help["signatures"][0]["label"]
            .as_str()
            .unwrap()
            .contains("count: int = 1")
    );
    let items = c.call("textDocument/completion", at(&uri, 8, 4));
    assert!(labels(&items).contains(&"greet"));
    assert_eq!(c.inspect("math.sqrt")["errors"], json!([]));
    let def = c.call("textDocument/definition", at(&uri, 5, 8));
    assert!(def[0]["uri"].as_str().unwrap().starts_with("python://"));
    let virtual_source = c.call("u/virtualDocument", json!({"uri":def[0]["uri"]}));
    assert!(virtual_source.as_str().unwrap().contains("def sqrt("));
    c.finish();
}

#[test]
fn l13_background_cancellation_timeout_and_explicit_retry() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("slow.py"), "import time\ntime.sleep(20)\n").unwrap();
    fs::write(
        temp.path().join("broken.py"),
        "open('attempts', 'a').write('x')\nraise RuntimeError('fixture failed')\n",
    )
    .unwrap();
    let mut c = Client::start(
        temp.path(),
        json!({"workspaceTrusted":true,"pythonInspectionTimeout":1}),
    );
    let uri = c.open(&temp.path().join("main.u"), "let x = 42\n");
    let slow = c.begin(
        "workspace/executeCommand",
        json!({"command":"u.python.inspect","arguments":["slow"]}),
    );
    let start = Instant::now();
    assert_eq!(c.sync(&uri)[0]["name"], "x");
    assert!(start.elapsed() < Duration::from_millis(950));
    c.notify("$/cancelRequest", json!({"id":slow}));
    assert_eq!(c.read(slow)["error"]["code"], -32800);
    let timeout = c.inspect("slow");
    assert!(timeout["errors"][0].as_str().unwrap().contains("timed out"));
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"u":{"python":{"autoInspectImports":true}}}}),
    );
    c.change(&uri, "use broken\nlet x = 42\n", 2);
    for _ in 0..100 {
        c.sync(&uri);
        if c.notifications.iter().any(|n| {
            n["params"]["message"]
                .as_str()
                .is_some_and(|s| s.contains("fixture failed"))
        }) {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        fs::read_to_string(temp.path().join("attempts")).unwrap(),
        "x"
    );
    c.change(&uri, "use broken\nlet x = 43\n", 3);
    c.sync(&uri);
    c.inspect("types");
    assert_eq!(
        fs::read_to_string(temp.path().join("attempts")).unwrap(),
        "x"
    );
    let error = c.inspect("broken");
    assert!(
        error["errors"][0]
            .as_str()
            .unwrap()
            .contains("fixture failed")
    );
    assert_eq!(
        fs::read_to_string(temp.path().join("attempts")).unwrap(),
        "xx"
    );
    c.finish();
}

#[test]
fn folders_framing_and_shutdown() {
    let temp = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    fs::write(extra.path().join("extra.u"), "pub let fromExtra = 42\n").unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    c.input.write_all(b"Content-Length: 1\r\n\r\n!").unwrap();
    let folder = json!({"uri":file(extra.path()),"name":"other"});
    c.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({"event":{"added":[folder],"removed":[]}}),
    );
    let result = c.call("workspace/symbol", json!({"query":"fromExtra"}));
    assert_eq!(result[0]["name"], "fromExtra");
    assert!(c.notifications.iter().any(|n| n["error"]["code"] == -32700));
    c.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({"event":{"removed":[folder],"added":[]}}),
    );
    assert_eq!(
        c.call("workspace/symbol", json!({"query":"fromExtra"})),
        json!([])
    );
    c.call("shutdown", Value::Null);
    let after = c.begin("workspace/symbol", json!({"query":"missing"}));
    assert_eq!(c.read(after)["error"]["code"], -32600);
    c.notify("exit", Value::Null);
    assert!(c.child.wait().unwrap().success());
}

#[test]
#[ignore = "requires installed torch and numpy in the selected project Python environment"]
fn project_environment_neural_and_array_package_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let mut c = Client::project(
        temp.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true,"pythonInspectionTimeout":30}),
    );
    let uri = c.open(
        &temp.path().join("main.u"),
        concat!(
            "use torch as t\n",
            "use numpy as np\n",
            "let x = t.tensor([1.0], dtype: t.float32)\n",
            "x.sum()\n",
            "let layer = t.nn.Linear(1, 2)\n",
            "layer.weight\n",
            "let array = np.array([1.0])\n",
            "array.shape\n",
        ),
    );
    let start = Instant::now();
    assert_eq!(c.sync(&uri)[0]["name"], "t");
    assert!(start.elapsed() < Duration::from_secs(2));
    let wait = |c: &mut Client, line, col, name: &str| {
        for _ in 0..300 {
            let items = c.call("textDocument/completion", at(&uri, line, col));
            if labels(&items).contains(&name) {
                return;
            }
            if items["isIncomplete"] == false {
                panic!(
                    "Missing completion {name} at {line}, {col}. Notifications: {:?}",
                    c.notifications
                );
            }
            thread::sleep(Duration::from_millis(100));
        }
        panic!("Timed out waiting for {name}");
    };
    wait(&mut c, 2, 10, "tensor");
    wait(&mut c, 3, 2, "sum");
    wait(&mut c, 4, 17, "Linear");
    wait(&mut c, 5, 6, "weight");
    wait(&mut c, 7, 6, "shape");
    let signature = c.call("textDocument/signatureHelp", at(&uri, 2, 31));
    let label = signature["signatures"][0]["label"].as_str().unwrap();
    assert!(label.contains("dtype") && label.contains("Tensor"));
    assert_eq!(signature["activeParameter"], 1);
    let def = c.call("textDocument/definition", at(&uri, 2, 35));
    assert!(def[0]["uri"].is_string());
    let hover = c.call("textDocument/hover", at(&uri, 4, 20));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("in_features")
    );
    let linear = c.call("textDocument/definition", at(&uri, 4, 20));
    assert!(linear[0]["uri"].as_str().unwrap().ends_with(".py"));
    assert!(linear[0]["range"]["start"]["line"].as_u64().unwrap() > 0);
    c.finish();
}

#[test]
#[ignore = "local latency benchmark, run with --release --ignored --nocapture"]
fn latency_benchmark() {
    fn median(values: &mut [Duration]) -> f64 {
        values.sort();
        values[values.len() / 2].as_secs_f64() * 1000.0
    }
    println!("lines,files,cold_ms,edit_ms,search_ms,tokens_ms,complete_ms,hints_ms");
    for (lines, files) in [(100, 0), (500, 25), (1000, 100), (2000, 250)] {
        let temp = tempfile::tempdir().unwrap();
        let source: String = (0..lines)
            .map(|i| format!("let value{i} = {i}\n"))
            .collect();
        let mut cold = Vec::new();
        for _ in 0..3 {
            let start = Instant::now();
            let mut c = Client::start(temp.path(), json!({}));
            let uri = c.open(&temp.path().join("main.u"), &source);
            let tokens = c.call("textDocument/semanticTokens/full", at(&uri, 0, 0));
            assert_eq!(tokens["data"].as_array().unwrap().len(), lines * 20);
            c.finish();
            cold.push(start.elapsed());
        }
        for n in 0..files {
            fs::write(
                temp.path().join(format!("file_{n}.u")),
                format!("pub fn search{n}() -> str: \"😀 {n}\"\n"),
            )
            .unwrap();
        }
        let mut c = Client::start(temp.path(), json!({}));
        let text: String = (0..lines)
            .map(|i| format!("let value{i} = \"😀 λ {i}\"\n"))
            .collect();
        let uri = c.open(&temp.path().join("main.u"), &text);
        let search = || json!({"query":"search"});
        c.call("workspace/symbol", search());
        let mut edits = Vec::new();
        let mut searches = Vec::new();
        let mut full = Vec::new();
        let mut completions = Vec::new();
        let mut hints = Vec::new();
        for version in 2..11 {
            let start = Instant::now();
            c.notify("textDocument/didChange",json!({"textDocument":{"uri":uri,"version":version},"contentChanges":[{"range":range(0,14,16),"text":if version%2==0{"🌿"}else{"😀"}}]}));
            c.call("textDocument/hover", at(&uri, 0, 4));
            edits.push(start.elapsed());
            let start = Instant::now();
            let result = c.call("workspace/symbol", search());
            assert_eq!(result.as_array().unwrap().len(), files);
            searches.push(start.elapsed());
            let start = Instant::now();
            let data = c.call("textDocument/semanticTokens/full", at(&uri, 0, 0));
            assert_eq!(data["data"].as_array().unwrap().len(), lines * 20);
            full.push(start.elapsed());
            // Completion for the prefix "value" near the end of the file
            // includes both inference and serializing all matching symbols.
            let start = Instant::now();
            let items = c.call("textDocument/completion", at(&uri, lines as u32 - 1, 9));
            completions.push(start.elapsed());
            assert!(labels(&items).contains(&"value1"));
            let mut viewport = at(&uri, 0, 0);
            viewport["range"] = json!({"start":pos(0,0),"end":pos(100,0)});
            let start = Instant::now();
            let visible = c.call("textDocument/inlayHint", viewport);
            hints.push(start.elapsed());
            assert_eq!(visible.as_array().unwrap().len(), 100);
        }
        assert!(c.diagnostics(&uri).is_empty());
        c.finish();
        println!(
            "{lines},{files},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2}",
            median(&mut cold),
            median(&mut edits),
            median(&mut searches),
            median(&mut full),
            median(&mut completions),
            median(&mut hints)
        );
    }
}

#[test]
fn internal_spacing_edits_respect_ranges_and_comment_and_literal_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let uri = c.open(
        &temp.path().join("main.u"),
        "let x=foo(1,2)\nlet msg=\"😀  a,b\" # keep   this\n",
    );
    let mut p = at(&uri, 0, 0);
    p["range"] = range(0, 10, 14);
    p["options"] = json!({"tabSize":2,"insertSpaces":true});
    let edits = c.call("textDocument/rangeFormatting", p.clone());
    assert_eq!(edits, json!([{"range":range(0,12,12),"newText":" "}]));
    let edits = c.call("textDocument/onTypeFormatting", p.clone());
    assert_eq!(edits.as_array().unwrap().len(), 3);
    assert_eq!(edits[0]["range"], range(0, 5, 5));
    assert_eq!(edits[1]["range"], range(0, 6, 6));
    p["range"] = range(1, 9, 32);
    assert_eq!(c.call("textDocument/rangeFormatting", p), json!([]));
    c.finish();
}

#[test]
fn lexical_completion_survives_incomplete_member_access_but_rename_declines() {
    let temp = tempfile::tempdir().unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let uri = c.open(
        &temp.path().join("main.u"),
        "class Point { let x = 1 }\nfn show(point: Point) {\n  point.\n}\n",
    );
    let items = c.call("textDocument/completion", at(&uri, 2, 8));
    assert!(labels(&items).contains(&"x"));
    assert_eq!(
        c.call("textDocument/prepareRename", at(&uri, 1, 9)),
        Value::Null
    );
    c.change(
        &uri,
        "class Point { let x = 1 }\nfn show(point: Point) {\n  point.",
        2,
    );
    let items = c.call("textDocument/completion", at(&uri, 2, 8));
    assert!(labels(&items).contains(&"x"));
    c.change(
        &uri,
        "class Point { let x = 1 }\nfn show(point: any) { print(point.x) }\n",
        3,
    );
    assert_eq!(
        c.call("textDocument/prepareRename", at(&uri, 0, 18)),
        Value::Null
    );
    c.finish();
}

#[test]
fn aliases_do_not_rewrite_identically_named_path_segments_and_labels_follow_parameters() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("lib.u"),
        "pub fn twice(x: int) -> int: x * 2\n",
    )
    .unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let uri = c.open(
        &temp.path().join("main.u"),
        concat!(
            "use lib.twice as lib\nprint(lib(2))\n",
            "fn foo(count: int) -> int: count\nfoo(count: 3)\n",
            "let answer = 42\nfn closure(total: int) -> int: answer + total\n",
        ),
    );
    let mut p = at(&uri, 0, 18);
    p["newName"] = json!("double");
    let edits = c.call("textDocument/rename", p);
    assert_eq!(edits["changes"][&uri].as_array().unwrap().len(), 2);
    assert_eq!(edits["changes"][&uri][0]["range"], range(0, 17, 20));
    let mut p = at(&uri, 2, 8);
    p["newName"] = json!("number");
    let edits = c.call("textDocument/rename", p);
    assert_eq!(edits["changes"][&uri].as_array().unwrap().len(), 3);
    assert_eq!(edits["changes"][&uri][2]["range"], range(3, 4, 9));
    let mut p = at(&uri, 4, 6);
    p["newName"] = json!("total");
    assert_eq!(c.call("textDocument/rename", p), Value::Null);
    c.finish();
}

#[test]
fn local_python_name_does_not_authorize_dynamic_import_and_revocation_is_enforced() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("python.u"),
        "pub fn import_module(name: str) -> int: 1\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("hidden.py"),
        "open('unexpected', 'w').close()\n",
    )
    .unwrap();
    let mut c = Client::start(
        temp.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true}),
    );
    c.open(
        &temp.path().join("main.u"),
        "use python\nlet x = python.import_module(\"hidden\")\n",
    );
    assert_eq!(c.inspect("math")["errors"], json!([]));
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"workspaceTrusted":false}}),
    );
    let id = c.begin(
        "workspace/executeCommand",
        json!({"command":"u.python.inspect","arguments":["hidden"]}),
    );
    assert_eq!(c.read(id)["error"]["code"], -32602);
    c.finish();
    assert!(!temp.path().join("unexpected").exists());
}

#[test]
fn cancelling_a_queued_query_keeps_server_usable() {
    let temp = tempfile::tempdir().unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let source: String = (0..4000).map(|i| format!("let x{i} = {i}\n")).collect();
    let uri = c.open(&temp.path().join("main.u"), &source);
    let id = c.begin("workspace/symbol", json!({"query":"x"}));
    c.notify("$/cancelRequest", json!({"id":id}));
    let response = c.read(id);
    // A fast server may have replied before the cancellation reached stdin.
    if response.get("result").is_none() {
        assert_eq!(response["error"]["code"], -32800);
    }
    assert_eq!(
        c.call("textDocument/definition", at(&uri, 0, 5))[0]["range"],
        range(0, 4, 6)
    );
    c.finish();
}

#[test]
fn static_host_call_specifications_drive_keyword_completion_and_signature_help() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("api.ui"),
        "module api\nfn run(x: int, /, cap: int = ..., *, flag: bool = ...) -> int\n",
    )
    .unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let uri = c.open(
        &temp.path().join("main.u"),
        "use api\napi.run(2, flag: true, cap: 3)\n",
    );
    let completions = c.call("textDocument/completion", at(&uri, 1, 8));
    let names = labels(&completions);
    assert!(names.contains(&"flag:") && names.contains(&"cap:"));
    assert!(!names.contains(&"x:"));
    let help = c.call("textDocument/signatureHelp", at(&uri, 1, 17));
    assert_eq!(help["activeParameter"], 2);
    assert_eq!(
        help["signatures"][0]["parameters"][2]["label"],
        "flag: bool = ..."
    );
    let after = c.call("textDocument/completion", at(&uri, 1, 23));
    assert!(labels(&after).contains(&"cap:"));
    assert!(!labels(&after).contains(&"flag:"));
    c.finish();
}

#[test]
fn python_constructor_navigation_and_receiver_binding() {
    for live in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let file_name = if live { "api.py" } else { "api.ui" };
        fs::write(
            temp.path().join(file_name),
            if live {
                "class Item:\n    def __init__(self, count: int = 1):\n        pass\n"
            } else {
                "module api\nclass Item {\n    fn init(count: int = ...) -> ()\n}\n"
            },
        )
        .unwrap();
        let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
        let class = "api.Item.__init__(item, count: 2)";
        let bound = "item.__init__(count: 3)";
        let uri = c.open(
            &temp.path().join("main.u"),
            &format!("use api\nlet item = api.Item()\n{class}\n{bound}\n"),
        );
        if live {
            assert_eq!(c.inspect("api")["errors"], json!([]));
        }
        for (line, row, slot) in [(2, class, 1), (3, bound, 0)] {
            let pos = row.find("__init__").unwrap() as u32;
            let completions = c.call("textDocument/completion", at(&uri, line, pos));
            let completion = completions["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["label"] == "__init__")
                .unwrap();
            let resolved = c.call("completionItem/resolve", completion.clone());
            let detail = resolved["detail"].as_str().unwrap();
            assert!(
                detail.contains("__init__") && detail.contains("count"),
                "{detail}"
            );
            assert_eq!(detail.contains("self"), line == 2, "{detail}");
            let help = c.call(
                "textDocument/signatureHelp",
                at(&uri, line, row.len() as u32 - 1),
            );
            assert_eq!(help["activeParameter"], slot, "{help}");
            assert_eq!(help["signatures"][0]["label"], detail);
            let def = c.call("textDocument/definition", at(&uri, line, pos + 2));
            assert_eq!(def[0]["uri"], file(&temp.path().join(file_name)));
            assert_eq!(def[0]["range"]["start"]["line"], if live { 1 } else { 2 });
        }
        c.finish();
    }
}

#[test]
fn variadics_keep_keyword_only_suggestions_and_correct_active_slot() {
    let temp = tempfile::tempdir().unwrap();
    let signature = "fn draw(x: int, /, *values: int, flag: bool = ..., **options: str) -> int";
    fs::write(
        temp.path().join("api.ui"),
        format!("module api\n{signature}\n"),
    )
    .unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let source = "api.draw(2, 3, 4, 5, 6, flag: true, x: \"extra\")";
    let uri = c.open(&temp.path().join("main.u"), &format!("use api\n{source}\n"));
    let position = |token: &str| at(&uri, 1, source.find(token).unwrap() as u32);
    let completions = c.call("textDocument/completion", position("flag"));
    let names = labels(&completions);
    assert!(names.contains(&"flag:"));
    for name in ["values:", "options:", "x:"] {
        assert!(!names.contains(&name), "{names:?}");
    }
    for (token, slot, expected) in [
        ("6", 1, "*values: int"),
        ("true", 2, "flag: bool = ..."),
        ("extra", 3, "**options: str"),
    ] {
        let help = c.call("textDocument/signatureHelp", position(token));
        assert_eq!(help["activeParameter"], slot);
        assert_eq!(help["signatures"][0]["parameters"][slot]["label"], expected);
    }
    let def = c.call("textDocument/definition", position("x:"));
    let start = signature.find("options").unwrap() as u32;
    assert_eq!(def[0]["range"], range(1, start, start + 7));
    c.finish();
}

#[test]
fn interface_sidecars_distinguish_definitions_declarations_and_implementations() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("util.u");
    let sidecar = temp.path().join("util.ui");
    fs::write(&source, "pub fn calculate(value: int) -> int: value * 2\n").unwrap();
    fs::write(&sidecar, "module util\nfn calculate(value: int) -> int\n").unwrap();
    let mut c = Client::start(temp.path(), json!({}));
    let main = c.open(
        &temp.path().join("main.u"),
        "use util\nlet result = util.calculate(21)\n",
    );
    let use_site = at(&main, 1, 19);
    assert_eq!(
        c.call("textDocument/definition", use_site.clone())[0]["uri"],
        file(&source)
    );
    assert_eq!(
        c.call("textDocument/declaration", use_site.clone())[0]["uri"],
        file(&sidecar)
    );
    assert_eq!(
        c.call("textDocument/implementation", at(&file(&sidecar), 1, 5))[0]["uri"],
        file(&source)
    );
    assert_eq!(c.call("textDocument/prepareRename", use_site), Value::Null);
    assert_eq!(
        c.call("textDocument/prepareRename", at(&file(&source), 0, 18)),
        Value::Null
    );
    c.finish();
}

#[test]
fn generated_directories_stay_out_of_workspace_search_even_after_watch_notifications() {
    let temp = tempfile::tempdir().unwrap();
    let mut events = Vec::new();
    for dir in ["target", ".u", ".venv", "node_modules", "__pycache__"] {
        let path = temp.path().join(dir).join("example.u");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "let generatedSymbol = 2\n").unwrap();
        events.push(json!({"uri":file(&path),"type":2}));
    }
    let mut c = Client::start(temp.path(), json!({}));
    c.notify("workspace/didChangeWatchedFiles", json!({"changes":events}));
    assert_eq!(
        c.call("workspace/symbol", json!({"query":"generatedSymbol"})),
        json!([])
    );
    c.finish();
}

#[path = "cases/assignments.rs"]
mod assignments;

#[path = "cases/conversions.rs"]
mod conversions;

#[path = "cases/flow.rs"]
mod flow;

#[path = "cases/generators.rs"]
mod generators;

#[path = "cases/call_diagnostics.rs"]
mod call_diagnostics;

#[path = "cases/inspection.rs"]
mod inspection;

#[path = "cases/libraries.rs"]
mod libraries;

#[path = "cases/editor.rs"]
mod editor;

#[path = "cases/packages.rs"]
mod packages;

#[path = "cases/syntax.rs"]
mod syntax;

#[path = "cases/records.rs"]
mod records;

#[path = "cases/sequences.rs"]
mod sequences;

#[path = "cases/storage.rs"]
mod storage;
#[path = "cases/streams.rs"]
mod streams;
