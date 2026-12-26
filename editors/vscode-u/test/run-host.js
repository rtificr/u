// Run against a standalone VS Code installation in a disposable profile.
// No user workspace, settings, extensions or installed Python packages required.
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const source = path.resolve(__dirname, "..");
const extension = process.env.U_EXTENSION_PATH || source;
const target = process.env.CARGO_TARGET_DIR || path.resolve(source, "..", "..", "target");
const binary = process.env.U_LSP || path.join(target, "debug", process.platform === "win32" ? "u-lsp.exe" : "u-lsp");
if (!fs.existsSync(binary)) throw new Error("Build u-lsp or set U_LSP to its executable first.");
const cli = process.env.U_CLI || path.join(path.dirname(binary), process.platform === "win32" ? "ulang.exe" : "ulang");
if (!fs.existsSync(cli)) throw new Error("Build u-cli or set U_CLI to its executable first.");

const temp = fs.mkdtempSync(path.join(os.tmpdir(), "u-extension-host-"));
try {
  const workspace = path.join(temp, "workspace");
  fs.mkdirSync(path.join(workspace, ".vscode"), { recursive: true });
  // Simulate the trusted source checkout's standard Cargo build layout.
  fs.mkdirSync(path.join(workspace, "crates", "u-lsp"), { recursive: true });
  fs.writeFileSync(path.join(workspace, "crates", "u-lsp", "Cargo.toml"), '[package]\nname = "u-lsp"\n');
  const debug = path.join(workspace, "target", "debug");
  fs.mkdirSync(debug, { recursive: true });
  fs.copyFileSync(binary, path.join(debug, process.platform === "win32" ? "u-lsp.exe" : "u-lsp"));
  fs.copyFileSync(cli, path.join(debug, process.platform === "win32" ? "ulang.exe" : "ulang"));
  fs.writeFileSync(path.join(workspace, ".vscode", "settings.json"), JSON.stringify({
    "u.python.autoInspectImports": false
  }));
  fs.writeFileSync(path.join(workspace, "sample.u"), "use math\nlet count = 2\nprint(math.sqrt(count))\n");
  fs.writeFileSync(path.join(workspace, "calls.u"), [
    "let counts: Dict<str, int> = {}",
    'let first = Dict::getOrInsert(&counts, "fox", 1)',
    'let second = counts.getOrInsert("fox", 2)',
    'let oldName = counts.get_or_insert("fox", 3)',
    'let labels = [" Red "].iter().map(str::toTrimmed).collect()',
    "let fallback = Option::Some(7).unwrapOr(0)",
    "assert(first == second && first == oldName && fallback == 7)",
    ""
  ].join("\n"));
  fs.writeFileSync(path.join(workspace, "predict.py"), [
    "from pathlib import Path",
    "Path(__file__).with_suffix('.imported').touch()",
    "class Score:",
    "    def compute(self, x: int, *, scale: float = 1.0) -> float:",
    "        return x * scale",
    "def make():",
    "    return Score()",
    ""
  ].join("\n"));
  fs.writeFileSync(path.join(workspace, "analysis.u"), [
    "use predict as model",
    "let score = model.make()",
    "let answer = score.compute(4, scale: 2.0)",
    'let wrong = score.compute("💡")',
    "let missing = score.unknown",
    "let pending = score.compute(4, )",
    "use missing_u_fixture",
    ""
  ].join("\n"));
  fs.writeFileSync(path.join(workspace, "helper.u"), "use predict\npub fn get() -> any { predict.make() }\n");
  fs.writeFileSync(path.join(workspace, "consumer.u"), "use helper.get\nlet obj = get()\nobj.compute(1)\n");
  if (process.env.ULANG_PYTHON_TEST_ENV) {
    fs.writeFileSync(path.join(workspace, "scientific.u"), [
      "use torch", "use numpy as np", "let x = torch.tensor([1.0, 2.0])",
      "let loss = x.relu().mean()", "let data = np.array([1.0, 2.0])",
      "loss.backward()", "data.reshape((1, 2))", ""
    ].join("\n"));
  }
  fs.writeFileSync(path.join(workspace, "slow_fixture.py"), "import time\ntime.sleep(3)\n");
  fs.writeFileSync(path.join(workspace, "cancel_fixture.py"), [
    "from pathlib import Path",
    "import time",
    "Path(__file__).with_suffix('.started').touch()",
    "time.sleep(3)",
    "Path(__file__).with_suffix('.finished').touch()",
    ""
  ].join("\n"));
  fs.writeFileSync(path.join(workspace, "stale_fixture.py"), [
    "from pathlib import Path",
    "import time",
    "Path(__file__).with_suffix('.started').touch()",
    "for _ in range(200):",
    "    if Path(__file__).with_suffix('.release').exists():",
    "        break",
    "    time.sleep(0.05)",
    ""
  ].join("\n"));
  for (const name of ["declared_pkg", "inline_pkg"]) {
    const dir = path.join(workspace, name);
    fs.mkdirSync(dir);
    fs.writeFileSync(path.join(dir, "__init__.py"), [
      "from pathlib import Path",
      "Path(__file__).with_name('imported.flag').touch()",
      "def typed(value: int) -> int:",
      "    return value",
      "globals()['dynamic'] = 1",
      ""
    ].join("\n"));
    if (name === "declared_pkg") {
      fs.writeFileSync(path.join(dir, "__init__.pyi"), "def typed(value: int) -> int: ...\n");
    } else {
      fs.writeFileSync(path.join(dir, "py.typed"), "");
    }
  }
  fs.writeFileSync(path.join(workspace, "declarations.u"), [
    "use declared_pkg as a",
    "use inline_pkg as b",
    "let first = a.typed",
    "let second = b.typed",
    ""
  ].join("\n"));
  const tools = path.join(workspace, "typed_tools");
  fs.mkdirSync(tools);
  fs.writeFileSync(path.join(tools, "__init__.py"), "");
  fs.writeFileSync(path.join(tools, "batches.pyi"), "def fit(x: int) -> int: ...\n");
  fs.writeFileSync(path.join(tools, "labels.pyi"), "def take(x: int) -> int: ...\n");
  fs.writeFileSync(path.join(tools, "batches.py"), [
    "from pathlib import Path",
    "Path(__file__).with_suffix('.imported').touch()",
    ""
  ].join("\n"));
  fs.writeFileSync(path.join(workspace, "groups.u"), [
    "use math.{sin as sine, cos}",
    "use typed_tools.{",
    "    batches as train,",
    "    labels,",
    "}",
    ""
  ].join("\n"));
  fs.writeFileSync(path.join(workspace, "scoreboard.py"), [
    "def score(value: int, *, scale: int = 1) -> int:",
    "    \"\"\"Calculate a scaled score.",
    "",
    "    Args:",
    "        value: Input quantity.",
    "        scale: Scale factor.",
    "    \"\"\"",
    "    return value * scale",
    ""
  ].join("\n"));
  fs.writeFileSync(path.join(workspace, "library.u"),
    "use scoreboard as s\nlet predict = s.score\nlet result = s.score(2, scale: 3)\n");
  const project = path.join(workspace, "project with spaces");
  fs.mkdirSync(path.join(project, "src"), { recursive: true });
  fs.mkdirSync(path.join(project, "tests"));
  fs.writeFileSync(path.join(project, "u.toml"), '[package]\nname = "sample"\n');
  fs.writeFileSync(path.join(project, "src", "main.u"), "print(42)\n");
  fs.writeFileSync(path.join(project, "src", "selection.u"), "print(0)\n");
  fs.writeFileSync(path.join(project, "src", "cell_input.py"), [
    "from pathlib import Path",
    "Path(__file__).with_suffix('.imported').touch()",
    "def twice(value: int) -> int:",
    "    return 2 * value",
    ""
  ].join("\n"));
  fs.mkdirSync(path.join(project, "src", "demo"));
  fs.writeFileSync(path.join(project, "src", "demo", "__init__.py"), "");
  fs.writeFileSync(path.join(project, "src", "demo", "adapter.py"),
    "def train(x: int, /, *, count: int = 1) -> int:\n    return x * count\n");
  for (const [name, signature] of [
    ["offline", "def normalize(batch: float) -> float: ...\n"], ["broken", "def broken(:\n"]
  ]) {
    const file = path.join(project, "src", "demo", name);
    fs.writeFileSync(file + ".pyi", signature);
    fs.writeFileSync(file + ".py", [
      "from pathlib import Path",
      "Path(__file__).with_suffix('.imported').touch()",
      "raise RuntimeError('static generation must never import this module')",
      ""
    ].join("\n"));
  }
  fs.writeFileSync(path.join(project, "tests", "test.u"), "assert(2 + 2 == 4)\n");
  // Keep the adjacent generic closers here to distinguish them from a shift.
  fs.writeFileSync(path.join(project, "tests", "operators.u"), [
    "let flags = 1_000 // 100",
    "flags >>= 1",
    "flags ^= 3",
    "flags |= 8",
    "flags &= ~8",
    "flags <<= 1",
    "flags //= 2",
    "let shared = &flags",
    "let masks: Array<Array<int>>=[[*shared]]",
    "let low = |n: int| n & 7",
    "assert(low(masks[0][0]) == 6 && (1 << 3 | 3) == 11)",
    ""
  ].join("\n"));
  console.log("Review only the generated test folder", workspace);
  console.log("Select Trust in the Extension Development Host to begin the tests.");
  const result = spawnSync(process.env.VSCODE_BIN || "code", [
    ...(process.env.U_TEST_VERBOSE ? ["--verbose"] : []),
    "--new-window", "--wait", "--disable-extensions", "--disable-telemetry",
    "--skip-welcome", "--skip-release-notes", "--disable-updates",
    "--user-data-dir=" + path.join(temp, "profile"),
    "--extensions-dir=" + path.join(temp, "extensions"),
    "--extensionDevelopmentPath=" + extension,
    "--extensionTestsPath=" + path.join(__dirname, "host.js"),
    workspace
  ], { stdio: "inherit", timeout: 180000, env: { ...process.env, U_TEST_FIXTURE: workspace } });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error("VS Code host exited with status " + result.status);
  if (!fs.existsSync(path.join(workspace, "verified"))) throw new Error("The extension tests did not run.");
  console.log("VS Code host verified U, Pyright, Python inspection, interface generation and CLI tasks.");
} finally {
  fs.rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
