//! Exercise live library APIs over JSON-RPC. No package adapters or generated
//! interfaces are present in these workspaces.

use super::*;

/// Locate a cursor within a short, unique fragment of the actual buffer.
fn cursor(uri: &str, source: &str, marked: &str) -> Value {
    let (before, after) = marked.split_once('|').unwrap();
    let needle = format!("{before}{after}");
    let (prefix, rest) = source.split_once(&needle).expect(marked);
    assert!(!rest.contains(&needle), "ambiguous cursor {marked}");
    let line = prefix.matches('\n').count();
    let row = prefix.rsplit('\n').next().unwrap();
    let column = row.encode_utf16().count() + before.encode_utf16().count();
    at(uri, line as u32, column as u32)
}

fn expect_parameter(c: &mut Client, position: Value, name: &str) {
    let help = c.call("textDocument/signatureHelp", position);
    let active = help["activeSignature"].as_u64().unwrap_or_default() as usize;
    let signature = &help["signatures"][active];
    let slot = help["activeParameter"]
        .as_u64()
        .unwrap_or_else(|| panic!("missing active parameter {name}: {help}"))
        as usize;
    let param = &signature["parameters"][slot];
    assert!(
        param["label"].as_str().is_some_and(|s| s.starts_with(name)),
        "expected active parameter {name}, got {help}"
    );
}

#[test]
fn result_fields_keep_their_sibling_definition_without_exporting_the_class() {
    let source = concat!(
        "use dataset as d\n",
        "let result = d.max(d.Row(), dim: 1)\n",
        "result.values.detach()\n",
        "let row, index = result\n",
        "row.detach()\nindex.add(1)\n",
        "result[0].detach()\n",
        "let mapped = next(map(d.max, [row]))\n",
        "mapped.values.detach()\n",
    );
    for suffix in ["py", "pyi"] {
        let root = tempfile::tempdir().unwrap();
        let pkg = root.path().join("dataset");
        fs::create_dir(&pkg).unwrap();
        let init = pkg.join(format!("__init__.{suffix}"));
        let fields = pkg.join("results.pyi");
        fs::write(
            &init,
            concat!(
                "from . import results\n",
                "class Row:\n    def detach(self) -> 'Row': ...\n",
                "def max(x: Row, dim: int = 0) -> 'dataset.results.max': ...\n",
            ),
        )
        .unwrap();
        if suffix == "pyi" {
            fs::write(
                pkg.join("__init__.py"),
                "raise RuntimeError('must stay static')\n",
            )
            .unwrap();
        }
        fs::write(
            pkg.join("results.py"),
            "class max(tuple):\n    @property\n    def values(self): raise RuntimeError('do not call')\n",
        )
        .unwrap();
        fs::write(
            &fields,
            "from dataset import Row\nclass max(tuple[Row, int]):\n    @property\n    def values(self) -> Row: ...\n",
        )
        .unwrap();
        let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
        let uri = c.open(&root.path().join("main.u"), source);
        assert_eq!(c.inspect("dataset")["errors"], json!([]));
        let status = c.call("u/pythonStatus", json!({"uri":uri}));
        assert_eq!(status["loaded"], json!(["dataset"]), "{status}");
        assert_eq!(
            status["declarations"],
            if suffix == "pyi" {
                json!(["dataset"])
            } else {
                json!([])
            },
            "{status}"
        );
        assert_eq!(c.diagnostics(&uri), Vec::<Value>::new());
        let at = |marked| cursor(&uri, source, marked);
        let names = c.call("textDocument/completion", at("d.|max("));
        assert_eq!(labels(&names).iter().filter(|&&n| n == "max").count(), 1);
        assert!(!labels(&names).contains(&"dataset.results.max"));
        expect_parameter(&mut c, at("dim: |1"), "dim");
        for (marker, name) in [
            ("result.|values", "values"),
            ("result.values.|detach", "detach"),
            ("row.|detach", "detach"),
            ("index.|add", "add"),
            ("result[0].|detach", "detach"),
            ("mapped.values.|detach", "detach"),
        ] {
            let items = c.call("textDocument/completion", at(marker));
            assert!(
                labels(&items).contains(&name),
                "{suffix} {marker} missing {name}"
            );
        }
        let function = c.call("textDocument/definition", at("d.ma|x("));
        assert_eq!(function[0]["uri"], file(&init), "{function}");
        let field = c.call("textDocument/definition", at("result.va|lues"));
        assert_eq!(field[0]["uri"], file(&fields), "{field}");
        assert_eq!(field[0]["range"]["start"]["line"], 3);
        let class = c.call("textDocument/typeDefinition", at("let |result ="));
        assert_eq!(class[0]["uri"], file(&fields), "{class}");
        assert_eq!(class[0]["range"]["start"]["line"], 1);
        let hover = c.call("textDocument/hover", at("result.va|lues"));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("read-only"),
            "{hover}"
        );
        // Changing an explicitly referenced sibling invalidates the package
        // snapshot. A new inspection must navigate to the moved declaration.
        let before = fs::read_to_string(&fields).unwrap();
        fs::write(&fields, format!("\n\n{before}")).unwrap();
        c.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes":[{"uri":file(&fields),"type":2}]}),
        );
        assert!(
            c.call("textDocument/definition", at("result.va|lues"))
                .is_null()
        );
        assert_eq!(c.inspect("dataset")["errors"], json!([]));
        let field = c.call("textDocument/definition", at("result.va|lues"));
        assert_eq!(field[0]["range"]["start"]["line"], 5);
        // The annotated factory return is useful for completion. Only a
        // direct constructor establishes identity for assignment warnings.
        c.change(
            &uri,
            &format!("{source}result.values = row\nd.max(row, dmi: 1)\n"),
            2,
        );
        c.sync(&uri);
        let diagnostics = c.diagnostics(&uri);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0]["code"], "python.unknown-keyword");
        c.finish();
    }
}

#[test]
fn callable_reader_and_operator_return_a_different_python_class() {
    let root = tempfile::tempdir().unwrap();
    let module = root.path().join("readings.py");
    fs::write(
        &module,
        r#"class Summary:
    def render(self, *, precision: int = 1) -> str:
        """Format the accumulated readings."""
        return "report"

class Reading:
    def __add__(self, other: "Reading") -> Summary:
        return Summary()
    def calibrate(self) -> None:
        pass

class Reader:
    def __call__(self, text: str, /, *, scale: int = 1) -> Reading:
        return Reading()

read = Reader()
"#,
    )
    .unwrap();
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let source = concat!(
        "use readings as lab\n",
        "let first = lab.read(\"20\", scale: 2)\n",
        "let total = first + lab.read(\"15\")\n",
        "total.render(precision: 1)\n",
    );
    let uri = c.open(&root.path().join("report.u"), source);
    let at = |marked| cursor(&uri, source, marked);
    let before = c.call("textDocument/completion", at("total.|render"));
    assert!(!labels(&before).contains(&"render"));
    assert_eq!(c.inspect("readings")["errors"], json!([]));
    expect_parameter(&mut c, at("scale: |2"), "scale");
    let items = c.call("textDocument/completion", at("total.|render"));
    let members = labels(&items);
    assert!(members.contains(&"render"), "{members:?}");
    assert!(!members.contains(&"calibrate"), "{members:?}");
    let hover = c.call("textDocument/hover", at("to|tal.render"));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Summary"),
        "{hover}"
    );
    let method = at("total.re|nder");
    let def = c.call("textDocument/definition", method.clone());
    assert_eq!(def[0]["uri"], file(&module));
    assert_eq!(def[0]["range"]["start"]["line"], 1);
    let hover = c.call("textDocument/hover", method);
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Format the accumulated readings.")
    );
    expect_parameter(&mut c, at("precision: |1"), "precision");
    assert_eq!(c.diagnostics(&uri), Vec::<Value>::new());

    // Keep the cached inspection while the next statement is still being typed.
    let edited = format!("{source}(first + lab.read(\"15\")).re");
    c.change(&uri, &edited, 2);
    let items = c.call("textDocument/completion", cursor(&uri, &edited, ")).re|"));
    assert!(labels(&items).contains(&"render"), "{items}");
    c.finish();
}

#[test]
fn inherited_stubs_and_return_aliases_keep_the_method_defining_scope() {
    let root = tempfile::tempdir().unwrap();
    for (module, method) in [("north", "up"), ("south", "down")] {
        fs::write(
            root.path().join(format!("{module}.py")),
            format!("class Row:\n    def {method}(self) -> int: ...\n"),
        )
        .unwrap();
    }
    fs::write(
        root.path().join("origin.py"),
        r#"
from __future__ import annotations
import north as model
class Origin:
    def mirror(self): ...
    def read(self) -> model.Row: ...
"#,
    )
    .unwrap();
    fs::write(
        root.path().join("origin.pyi"),
        "class Origin:\n    def mirror(self) -> Self: ...\n",
    )
    .unwrap();
    fs::write(
        root.path().join("bridges.py"),
        r#"
from __future__ import annotations
import south as model
from origin import Origin
class Child(Origin):
    mirror = Origin.mirror
    read = Origin.read
class Replacement(Origin):
    def mirror(self): ...
    def read(self) -> model.Row: ...
"#,
    )
    .unwrap();
    let mut c = Client::start(
        root.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true}),
    );
    let text = concat!(
        "use bridges as b\nuse north as n\nuse south as model\n",
        "let item = b.Child().mirror().read()\n",
        "item.up()\n",
        "let other = b.Replacement().read()\n",
        "other.down()\n",
        "let opaque = b.Replacement().mirror()\n",
        "opaque.read()\n",
    );
    let uri = c.open(&root.path().join("cross.u"), text);
    wait_for_packages(&mut c, &uri, &["bridges", "north", "south"]);
    for (marker, expected, excluded) in [("item.|up", "up", "down"), ("other.|down", "down", "up")]
    {
        let items = c.call("textDocument/completion", cursor(&uri, text, marker));
        assert!(
            labels(&items).contains(&expected) && !labels(&items).contains(&excluded),
            "{marker}: {items}"
        );
    }
    let items = c.call(
        "textDocument/completion",
        cursor(&uri, text, "opaque.|read"),
    );
    assert!(!labels(&items).contains(&"read"), "{items}");
    let location = c.call("textDocument/definition", cursor(&uri, text, "item.u|p"));
    assert_eq!(location[0]["uri"], file(&root.path().join("north.py")));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

/// Wait on the status API, not a fixed delay or an extra synchronous import.
pub(super) fn wait_for_packages(client: &mut Client, uri: &str, expected: &[&str]) {
    let start = Instant::now();
    loop {
        let status = client.call("u/pythonStatus", json!({"uri":uri}));
        assert_eq!(
            status["failed"],
            json!([]),
            "{status}: {:?}",
            client.notifications
        );
        if status["pending"] == json!([]) {
            let loaded = status["loaded"].as_array().unwrap();
            for &name in expected {
                assert!(loaded.iter().any(|m| m == name), "{name}: {status}");
            }
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(120), "{status}");
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "requires the CPU PyTorch project environment"]
fn project_environment_pocket_transformer() {
    let root = tempfile::tempdir().unwrap();
    let main = include_str!("../../../../examples/python-ai/main.u");
    let model = include_str!("../../../../examples/python-ai/transformer.u");
    let data = include_str!("../../../../examples/python-ai/pockets.u");
    for (file, source) in [
        ("main.u", main),
        ("transformer.u", model),
        ("pockets.u", data),
    ] {
        fs::write(root.path().join(file), source).unwrap();
    }
    let mut c = Client::project(
        root.path(),
        json!({
            "workspaceTrusted":true, "pythonAutoInspect":true, "pythonInspectionTimeout":60
        }),
    );
    let main_uri = c.open(&root.path().join("main.u"), main);
    let model_uri = c.open(&root.path().join("transformer.u"), model);
    let data_uri = c.open(&root.path().join("pockets.u"), data);
    wait_for_packages(
        &mut c,
        &main_uri,
        &["torch", "torch.nn.functional", "torch.optim.AdamW"],
    );
    wait_for_packages(&mut c, &model_uri, &["torch.nn"]);
    wait_for_packages(&mut c, &data_uri, &["torch"]);
    for uri in [&main_uri, &model_uri, &data_uri] {
        assert_eq!(c.diagnostics(uri), Vec::<Value>::new(), "{uri}");
    }
    let current = |s| cursor(&main_uri, main, s);
    for (marker, uri) in [
        ("= da|taset(heldOut: false)", &data_uri),
        ("= Pocket|Transformer(", &model_uri),
    ] {
        let def = c.call("textDocument/definition", current(marker));
        assert_eq!(def[0]["uri"], *uri, "{def}");
    }
    expect_parameter(&mut c, current("PocketTransformer(|"), "colors");
    expect_parameter(&mut c, current("lr: |rate"), "lr");
    expect_parameter(&mut c, current("F.cross_entropy(logits, |labels"), "target");
    expect_parameter(&mut c, cursor(&model_uri, model, "bias: |false"), "bias");
    for (uri, source, marker, member) in [
        (&main_uri, main, "colors.|len()", "len"),
        (&main_uri, main, "model.|parameters()", "parameters"),
        (&main_uri, main, "F.|cross_entropy", "cross_entropy"),
        (&main_uri, main, "torch.|inference_mode", "inference_mode"),
        (&data_uri, data, "tokens.|push(", "push"),
        (&model_uri, model, "nn.|Embedding(colors", "Embedding"),
    ] {
        let items = c.call("textDocument/completion", cursor(uri, source, marker));
        assert!(labels(&items).contains(&member), "{marker} {member}");
    }
    c.finish();
}

#[test]
#[ignore = "requires torch, numpy, scipy and pandas in the project Python environment"]
fn project_environment_scientific_chains() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::project(
        root.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true,"pythonInspectionTimeout":60}),
    );
    let source = concat!(
        "use torch as t\nuse torch.nn as nn\nuse numpy as np\nuse pandas as pd\n",
        "let x = t.tensor([1.0, 2.0, 3.0, 4.0]).reshape([2, 2])\n",
        "let scores = (x @ x.transpose(0, 1)).clone().sum(dim: 1)\n",
        "let maxima = x.max(0)\n",
        "let chosen = maxima.values\n",
        "let location = maxima.indices\n",
        "let high = x.topk(1).values\n",
        "let selected = t.max(x, dim: 0).indices\n",
        "let reduced = x.max(1)[0]\n",
        "let activated = t.relu(x)\n",
        "let ready = next(map(t.relu, [x]))\n",
        "let compared = x.max(x)\n",
        "chosen.detach()\nlocation.contiguous()\nhigh.abs()\n",
        "selected.detach()\nreduced.square()\nactivated.flatten()\nready.mean()\ncompared.clone()\n",
        "let (top, indices) = x.topk(1)\n",
        "top.relu()\nindices.contiguous()\n",
        "let (stddev, mean) = t.std_mean(x, dim: 0)\n",
        "stddev.abs()\nmean.detach()\n",
        "x.sort()[0].reshape([2, 2])\n",
        "let (small, positions) = x.min(dim: 1)\n",
        "small.detach()\npositions.contiguous()\n",
        "for part in x.chunk(2) { part.relu() }\n",
        "let layer = nn.Linear(2, 3)\n",
        "let logits = layer(x).relu().softmax(dim: 1)\n",
        "let row = x[..., -1]\nrow\n    .contiguous()\n    .relu()\n",
        "let a = np.array([1.0, 2.0, 3.0, 4.0]).reshape([2, 2])\n",
        "let dims = (a @ a.transpose()).flatten().shape\n",
        "let pads = 8 * [x]\n",
        "pads[-1].contiguous()\n",
        "let views = (x, a) * 2 + (scores,)\n",
        "views[2].relu()\n",
        "views[3].reshape([2, 2])\n",
        "let transformed = map(|tensor, array| (tensor.relu(), array.copy()), [x], [a], strict: true)\n",
        "let batch, dense = next(transformed)\n",
        "batch.contiguous()\n",
        "dense.reshape([2, 2])\n",
        "let kept = filter(|feature| feature.numel() > 0, pads)\n",
        "next(kept).detach()\n",
        "let table = pd.DataFrame({\"x\": [1, 2]})\n",
        "let matrix = x.detach().cpu().numpy().reshape([-1, 1])\n",
        "let values = table.to_numpy().reshape([1, -1])\n",
        "let series = pd.Series([1, 2]).to_numpy().flatten()\n",
        "table.copy().head(n: 2).sort_values(by: \"x\", ascending: false)\n",
    );
    let uri = c.open(&root.path().join("analysis.u"), source);
    wait_for_packages(&mut c, &uri, &["torch", "torch.nn", "numpy", "pandas"]);
    let at = |marked| cursor(&uri, source, marked);
    for (marker, member) in [
        ("x.|transpose", "transpose"),
        (")).|clone", "clone"),
        ("clone().|sum", "sum"),
        ("maxima.|values", "values"),
        ("maxima.|indices", "indices"),
        ("chosen.|detach", "detach"),
        ("location.|contiguous", "contiguous"),
        ("high.|abs", "abs"),
        ("selected.|detach", "detach"),
        ("reduced.|square", "square"),
        ("activated.|flatten", "flatten"),
        ("ready.|mean", "mean"),
        ("compared.|clone", "clone"),
        ("top.|relu", "relu"),
        ("indices.|contiguous", "contiguous"),
        ("stddev.|abs", "abs"),
        ("mean.|detach", "detach"),
        ("sort()[0].|reshape", "reshape"),
        ("small.|detach", "detach"),
        ("positions.|contiguous", "contiguous"),
        ("part.|relu", "relu"),
        ("layer(x).|relu", "relu"),
        ("    .|contiguous", "contiguous"),
        ("relu().|softmax", "softmax"),
        ("a.|transpose", "transpose"),
        ("pads[-1].|contiguous", "contiguous"),
        ("views[2].|relu", "relu"),
        ("views[3].|reshape", "reshape"),
        ("tensor.|relu", "relu"),
        ("array.|copy", "copy"),
        ("batch.|contiguous", "contiguous"),
        ("dense.|reshape", "reshape"),
        ("feature.|numel", "numel"),
        ("next(kept).|detach", "detach"),
        (")).|flatten", "flatten"),
        ("flatten().|shape", "shape"),
        ("copy().|head", "head"),
        ("head(n: 2).|sort_values", "sort_values"),
        ("detach().|cpu", "cpu"),
        ("cpu().|numpy", "numpy"),
        ("cpu().numpy().|reshape", "reshape"),
        ("table.to_numpy().|reshape", "reshape"),
        ("to_numpy().|flatten", "flatten"),
    ] {
        let items = c.call("textDocument/completion", at(marker));
        assert!(
            labels(&items).contains(&member),
            "{marker} missing {member}"
        );
    }
    // All tensor values should navigate to the same class, irrespective of
    // whether the package exposes real source, a stub, or a virtual listing.
    let tensor = c.call("textDocument/typeDefinition", at("let |x ="));
    assert!(tensor[0]["uri"].is_string(), "{tensor}");
    for token in [
        "let |scores =",
        "let |chosen =",
        "let |location =",
        "let |high =",
        "let |selected =",
        "let |reduced =",
        "let |activated =",
        "let |ready =",
        "let |compared =",
        "let |logits =",
        "let (|top,",
        "top, |indices)",
        "(|stddev,",
        "stddev, |mean)",
        "let |batch, dense",
    ] {
        assert_eq!(
            c.call("textDocument/typeDefinition", at(token)),
            tensor,
            "{token}"
        );
    }
    let hover = c.call("textDocument/hover", at("x.trans|pose"));
    let label = hover["contents"]["value"].as_str().unwrap();
    assert!(label.contains("dim0") && label.contains("dim1"), "{label}");
    for marker in ["maxima.va|lues", "maxima.in|dices", "x.topk(1).va|lues"] {
        let def = c.call("textDocument/definition", at(marker));
        let path = def[0]["uri"].as_str().unwrap_or_default();
        assert!(path.ends_with("return_types.pyi"), "{marker} {def}");
        assert!(def[0]["range"]["start"]["line"].as_u64().unwrap() > 0);
    }
    expect_parameter(&mut c, at("x.max(|0)"), "dim");
    expect_parameter(&mut c, at("x.max(|x)"), "other");
    expect_parameter(&mut c, at("t.max(x, dim: |0)"), "dim");
    expect_parameter(&mut c, at("t.relu(|x)"), "input");
    expect_parameter(&mut c, at("transpose(0, |1)"), "dim1");
    expect_parameter(&mut c, at("sum(dim: |1)"), "dim");
    // The class delegates its variadic call to a typed method in Python.
    // This is evidence for signature help, not a binding contract for diagnostics.
    expect_parameter(&mut c, at("layer(|x)"), "input");
    expect_parameter(&mut c, at("ascending: |false"), "ascending");
    let location = c.call("textDocument/definition", at("sort_|values"));
    assert!(
        location[0]["uri"].as_str().unwrap().ends_with(".py"),
        "{location}"
    );
    assert!(location[0]["range"]["start"]["line"].as_u64().unwrap() > 0);
    assert_eq!(c.diagnostics(&uri), Vec::<Value>::new());

    // Explicit dynamic annotations must reuse the already inspected classes,
    // just as values returned by library functions do.
    let typed = concat!(
        "use torch\nuse numpy as np\n",
        "fn activate(x: torch.Tensor) -> torch.Tensor: x.clone().relu()\n",
        "fn flatten(y: np.ndarray) -> np.ndarray: y.flatten()\n",
        "let output = activate(torch.zeros(2))\n",
        "output.contiguous()\n",
        "let vector = flatten(np.array([1, 2]))\n",
        "vector.reshape([2, 1])\n",
    );
    let typed_uri = c.open(&root.path().join("typed.u"), typed);
    wait_for_packages(&mut c, &typed_uri, &["torch", "numpy"]);
    let typed_at = |marked| cursor(&typed_uri, typed, marked);
    for (marker, member) in [
        ("x.|clone", "clone"),
        ("y.|flatten", "flatten"),
        ("output.|contiguous", "contiguous"),
        ("vector.|reshape", "reshape"),
        ("x: torch.|Tensor", "Tensor"),
        ("y: np.|ndarray", "ndarray"),
    ] {
        let items = c.call("textDocument/completion", typed_at(marker));
        assert!(
            labels(&items).contains(&member),
            "{marker} missing {member}"
        );
    }
    for (usage, annotation, ty) in [
        ("|x.clone", "x: torch.Ten|sor", "torch.Tensor"),
        ("|y.flatten", "y: np.nd|array", "np.ndarray"),
    ] {
        let hover = c.call("textDocument/hover", typed_at(usage));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(ty)),
            "{ty}: {hover}"
        );
        let def = c.call("textDocument/definition", typed_at(annotation));
        assert!(def[0]["uri"].is_string(), "{annotation}: {def}");
        assert_eq!(c.call("textDocument/typeDefinition", typed_at(usage)), def);
    }
    assert_eq!(c.diagnostics(&typed_uri), Vec::<Value>::new());

    for (file, text, modules) in [
        (
            "tensor.u",
            include_str!("../../../../examples/python-pytorch/main.u"),
            &["torch"][..],
        ),
        (
            "scientific.u",
            include_str!("../../../../examples/python-scientific/main.u"),
            &["numpy", "pandas", "scipy.linalg", "scipy.integrate.quad"][..],
        ),
    ] {
        let path = c.open(&root.path().join(file), text);
        wait_for_packages(&mut c, &path, modules);
        assert_eq!(c.diagnostics(&path), Vec::<Value>::new(), "{file}");
    }

    // Reuse only the loaded packages. The optional compiler and tracing
    // imports in this example need not run for editor assistance.
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"pythonAutoInspect":false}}),
    );
    let model = include_str!("../../../../examples/python-pytorch/custom-model.u");
    let model_uri = c.open(&root.path().join("custom-model.u"), model);
    wait_for_packages(&mut c, &model_uri, &["torch", "torch.nn"]);
    let site = |marker| cursor(&model_uri, model, marker);
    for (marker, member) in [
        ("network.|hidden(inputs)", "hidden"),
        ("let before = model.|output", "output"),
        ("let before = model.output.|weight", "weight"),
        ("let before = model.output.weight.|detach", "detach"),
        ("scores.|sum()", "sum"),
        ("scores.sum().|backward", "backward"),
    ] {
        let items = c.call("textDocument/completion", site(marker));
        assert!(
            labels(&items).contains(&member),
            "{marker} missing {member}"
        );
    }
    let field = c.call("textDocument/definition", site("network.hid|den(inputs)"));
    assert_eq!(field[0]["uri"], model_uri);
    assert_eq!(
        field[0]["range"]["start"],
        site("network.|hidden =")["position"]
    );
    assert_eq!(
        c.call("textDocument/typeDefinition", site("let |scores =")),
        tensor
    );
    expect_parameter(&mut c, site("model(|inputs: x)"), "inputs");
    expect_parameter(&mut c, site("network.hidden(|inputs)"), "input");
    assert_eq!(c.diagnostics(&model_uri), Vec::<Value>::new());
    c.finish();
}
