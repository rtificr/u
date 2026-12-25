// Keep interpreter discovery side-effect free. Merely opening a picker or
// checking status must never run an interpreter, activate an env or import code.
const fs = require("node:fs");
const path = require("node:path");

const pythonPath = process.platform === "win32" ? "Scripts/python.exe" : "bin/python";
const ignoredDirectories = new Set([
  ".git", ".venv", "venv", ".tox", ".nox", "__pycache__", "site-packages",
  "node_modules", "target", "dist", "build"
]);

function environmentMetadata(file) {
  return /(?:^|[\\/])(?:u\.toml|pyproject\.toml|uv?\.lock|\.u[\\/]installed|\.venv[\\/](?:pyvenv\.cfg|\.ulang-updated))$/i.test(file);
}

function watchSource(file) {
  const metadata = /(?:\.pyi?|(?:^|[\\/])(?:py\.typed|pyrightconfig\.json))$/i.test(file);
  if (!metadata && !environmentMetadata(file)) return true;
  const ancestors = file.split(/[\\/]/).slice(0, -1);
  // A single marker after sync avoids reacting to every package install.
  if (ancestors.at(-1) === ".venv" && environmentMetadata(file)) {
    if (!/(?:^|[\\/])(?:pyvenv\.cfg|\.ulang-updated)$/i.test(file)) return false;
    ancestors.pop();
  }
  return !ancestors.some(s => ignoredDirectories.has(s));
}

async function executable(file) {
  try {
    if (!(await fs.promises.stat(file)).isFile()) return false;
    await fs.promises.access(file, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

function contains(root, file) {
  const relative = path.relative(root, file);
  return relative !== ".." && !relative.startsWith(".." + path.sep) && !path.isAbsolute(relative);
}

// Follow the language server's discovery boundary. A venv may legitimately
// link its binary to a base Python, so check the environment and its marker.
async function localEnvironment(directory, root) {
  const marker = path.join(directory, "pyvenv.cfg");
  try {
    return (await fs.promises.stat(marker)).isFile() &&
      contains(root, await fs.promises.realpath(directory)) &&
      contains(root, await fs.promises.realpath(marker));
  } catch {
    return false;
  }
}

async function interpreters({ directory, roots = [], selected = "", active = process.env.VIRTUAL_ENV,
  pythonSelection, pythonDefault }) {
  const results = new Map();
  function add(location, origin, root) {
    if (!location || !path.isAbsolute(location)) return;
    // A venv's python is often a symlink to a base interpreter. Realpath would
    // lose its environment and merge independent environments into one entry.
    const candidate = path.normalize(location);
    if (!results.has(candidate)) results.set(candidate, { origin, root });
  }
  add(selected, "Configured interpreter");
  for (const [location, origin] of [[pythonSelection, "Python extension"], [pythonDefault, "Python default"]]) {
    if (typeof location !== "string" || !path.isAbsolute(location)) continue;
    const folder = await fs.promises.stat(location).then(entry => entry.isDirectory(), () => false);
    add(folder ? path.join(location, pythonPath) : location, origin);
  }
  if (active) add(path.join(active, pythonPath), "Active environment");
  const canonical = file => file && fs.promises.realpath(file).catch(() => undefined);
  const [start, ...folders] = await Promise.all([directory, ...roots].map(canonical));
  const nearest = !roots.length ? start : folders.filter(root => root && start && contains(root, start))
    .sort((a, b) => b.length - a.length)[0];
  for (let p = nearest && start; p; p = path.dirname(p)) {
    add(path.join(p, ".venv", pythonPath), "Project environment", nearest);
    if (!path.relative(p, nearest) || path.dirname(p) === p) break;
  }
  for (const root of folders) {
    if (!root) continue;
    for (const name of [".venv", "venv"]) add(path.join(root, name, pythonPath), "Workspace environment", root);
  }
  const choices = Array.from(results, async ([location, { origin, root }]) => {
    const environment = path.dirname(path.dirname(location));
    if (root && !await localEnvironment(environment, root)) return undefined;
    if (!await executable(location)) return undefined;
    const venv = root || await fs.promises.stat(path.join(environment, "pyvenv.cfg")).then(f => f.isFile(), () => false);
    const label = path.basename(venv ? environment : location);
    return { label, detail: location, description: origin, value: location };
  });
  return (await Promise.all(choices)).filter(Boolean);
}

function validModule(name) {
  return typeof name === "string" && name.length <= 512 && /^[A-Za-z_]\w*(\.[A-Za-z_]\w*)*$/.test(name);
}

// Only surface the quick action for imports the server resolved to Python.
// Use the server's module name verbatim. Never execute text edited into a line
// between the status request and the lightbulb appearing.
function moduleOnLine(text, candidates) {
  const match = /^\s*(?:pub\s+)?use\s+([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)(?:\s+as\s+[A-Za-z_]\w*)?\s*(?:;\s*)?(?:#.*)?$/.exec(text);
  if (!match) return;
  return candidates.find(name => name === match[1] && validModule(name));
}

// Each grouped import has a separate server-resolved module and source span.
// Work in LSP/VS Code UTF-16 positions, including aliases and multiline groups.
// Older servers only identify files, so keep their exact single-import match.
function inspectionModules(status, version, range, text) {
  if (!status || status.interpreter === null || range.start.line !== range.end.line) return [];
  if (status.version !== undefined && status.version !== version) return [];
  const { available = [], failed = [], loaded = [], pending = [] } = status;
  const candidates = new Set([...available, ...failed, ...loaded]);
  for (const module of pending) candidates.delete(module);
  if (status.imports === undefined) {
    const module = moduleOnLine(text, [...candidates]);
    return module ? [module] : [];
  }
  if (!Array.isArray(status.imports) || status.version !== version) return [];
  const names = new Set();
  const before = (a, b) => a.line < b.line || (a.line === b.line && a.character < b.character);
  const cursor = range.start.character === range.end.character;
  for (const site of status.imports) {
    if (!candidates.has(site?.module) || !validModule(site.module)) continue;
    const { start, end } = site.range || {};
    if (!start || !end || !before(start, end)) continue;
    // A cursor at the end of a name still belongs to that name. A nonempty
    // selection must overlap, not just touch a neighboring branch.
    if (cursor ? !before(range.start, start) && !before(end, range.start)
      : before(range.start, end) && before(start, range.end)) names.add(site.module);
  }
  return [...names];
}

// A declaration-only module is loaded, but its runtime-only members still
// require a separate, explicit import. Older servers omit this subset.
function moduleGroups(status) {
  const { loaded = [], declarations = [], pending = [], failed = [], available = [] } = status || {};
  const typed = new Set(declarations);
  return {
    pending, available, failed,
    declarations: loaded.filter(name => typed.has(name)),
    live: loaded.filter(name => !typed.has(name))
  };
}

// The individual progress button and the palette command cancel the same
// RPC. Keep each source until its result settles so stale responses stay hidden.
function inspections(createSource, activity) {
  const active = new Set();
  return {
    get size() { return active.size; },
    cancelAll() {
      for (const source of active) source.cancel();
    },
    async run(progress, operation) {
      if (progress.isCancellationRequested) return;
      const source = createSource();
      active.add(source);
      if (active.size === 1) activity(true);
      const listener = progress.onCancellationRequested(() => source.cancel());
      try {
        const result = await operation(source.token);
        if (!source.token.isCancellationRequested) return result;
      } catch (error) {
        if (!source.token.isCancellationRequested && error.code !== -32800) throw error;
      } finally {
        listener.dispose();
        source.dispose();
        active.delete(source);
        if (!active.size) activity(false);
      }
    }
  };
}

function summary(status, automatic, interpreter) {
  if (status?.interpreter === null) {
    return { text: "$(shield) U", detail: "Python inspection unavailable outside a trusted workspace folder." };
  }
  const { pending, declarations, live, available, failed } = moduleGroups(status);
  const display = [
    ["Inspecting", pending], ["Local declarations", declarations], ["Ready", live],
    ["Awaiting inspection", available], ["Failed", failed]
  ].filter(([, names]) => names.length).map(([title, names]) => {
    const suffix = names.length > 8 ? " (+" + (names.length - 8) + " more)" : "";
    return title + " · " + names.slice(0, 8).join(", ") + suffix;
  });
  const mode = automatic ? "Automatic" : "Manual";
  const detail = [interpreter || "Automatic interpreter selection", mode + " Python inspection", ...display].join("\n");
  if (pending.length) return { text: "$(sync~spin) U · Inspecting " + pending.length, detail };
  if (failed.length) return { text: "$(warning) U · Python errors", detail };
  if (available.length && !automatic) return { text: "$(code) U · Inspect Python", detail };
  if (declarations.length || live.length) return { text: "$(code) U · Python", detail };
  return { text: "$(code) U", detail };
}

// VS Code discards empty completion lists. If a first "." arrives before a
// trusted Python import finishes, retry in the same cancellable request. This
// never opens a second suggest widget after the user typed elsewhere or hit Esc.
async function completeAfterInspection(next, token, onMetadata, timeout = 5000) {
  let changed = false;
  let wake;
  let timer;
  const subscription = onMetadata(() => {
    changed = true;
    wake?.();
  });
  const cancellation = token.onCancellationRequested(() => wake?.());
  const deadline = Date.now() + timeout;
  try {
    if (token.isCancellationRequested) return;
    let result = await next();
    while (!token.isCancellationRequested && result?.isIncomplete && result.items.length === 0) {
      const remaining = deadline - Date.now();
      if (remaining <= 0) break;
      if (!changed) {
        await new Promise(resolve => {
          wake = resolve;
          timer = setTimeout(resolve, remaining);
        });
        wake = undefined;
        clearTimeout(timer);
      }
      if (!changed || token.isCancellationRequested) break;
      changed = false;
      result = await next();
    }
    return token.isCancellationRequested ? undefined : result;
  } finally {
    clearTimeout(timer);
    subscription.dispose();
    cancellation.dispose();
  }
}

module.exports = {
  pythonPath, interpreters, contains, executable, environmentMetadata, watchSource, validModule, moduleOnLine, inspectionModules,
  moduleGroups, inspections, summary, completeAfterInspection
};
