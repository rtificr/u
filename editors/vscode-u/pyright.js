// A private, stdio-only LSP connection. All Python semantics, including
// import resolution, overloads and reading .py/.pyi files, belong to Pyright.
const { spawn } = require("node:child_process");
const { randomUUID } = require("node:crypto");
const fs = require("node:fs/promises");
const path = require("node:path");
const { pathToFileURL } = require("node:url");
const { executable } = require("./python");
const {
  CancellationTokenSource, createMessageConnection, StreamMessageReader, StreamMessageWriter
} = require("vscode-jsonrpc/node");

async function directory(file) {
  return fs.stat(file).then(s => s.isDirectory(), () => false);
}

// U puts the script directory and the nearest project's src on sys.path.
// The U server has already checked the manifest. Only locate its directory.
async function projectSources(start, root) {
  for (let folder = start; ; folder = path.dirname(folder)) {
    const relative = path.relative(root, folder);
    if (path.isAbsolute(relative) || relative === ".." || relative.startsWith(".." + path.sep)) return;
    if (await fs.stat(path.join(folder, "u.toml")).then(s => s.isFile(), () => false)) {
      return path.join(folder, "src");
    }
    if (!relative || path.dirname(folder) === folder) return;
  }
}

// Keep the venv prefix of a symlinked python. Never launch an interpreter to
// obtain sys.path (that could run sitecustomize.py, .pth hooks, etc.).
async function packagePaths(interpreter, root) {
  if (!interpreter) return [];
  let file = interpreter;
  if (!path.isAbsolute(file)) {
    if (path.basename(file) !== file) file = path.resolve(root, file);
    else {
      const names = process.platform === "win32" && !file.endsWith(".exe") ? [file + ".exe", file] : [file];
      file = undefined;
      for (const dir of (process.env.PATH || "").split(path.delimiter)) {
        if (!path.isAbsolute(dir)) continue;
        for (const name of names) {
          const candidate = path.join(dir, name);
          if (await executable(candidate)) {
            file = candidate;
            break;
          }
        }
        if (file) break;
      }
      if (!file) return [];
    }
  }
  const prefixOf = location => {
    const bin = path.dirname(location);
    return /^(?:bin|scripts)$/i.test(path.basename(bin)) ? path.dirname(bin) : bin;
  };
  const versionOf = location => /^python(3\.\d+t?)(?:\.exe)?$/i.exec(path.basename(location))?.[1];
  const prefix = prefixOf(file);
  const resolved = await fs.realpath(file).catch(() => file);
  const version = versionOf(file) || versionOf(resolved);
  const paths = await siteDirectories(prefix, version);
  // Homebrew and framework Pythons often have an outer command symlink.
  // Never follow a venv into its base installation's site-packages.
  if (prefix !== prefixOf(resolved) &&
      !await fs.stat(path.join(prefix, "pyvenv.cfg")).then(s => s.isFile(), () => false)) {
    paths.push(...await siteDirectories(prefixOf(resolved), version));
  }
  return [...new Set(paths)];
}

async function siteDirectories(prefix, version) {
  const candidates = [path.join(prefix, "Lib", "site-packages")];
  for (const lib of ["lib", "lib64"]) {
    const base = path.join(prefix, lib);
    const entries = await fs.readdir(base).catch(() => []);
    for (const name of entries.sort((a, b) => b.localeCompare(a, "en", { numeric: true }))) {
      if (!/^python3(?:\.\d+t?)?$/.test(name)) continue;
      if (version && name !== "python3" && name !== "python" + version) continue;
      for (const packages of ["site-packages", "dist-packages"]) {
        candidates.push(path.join(base, name, packages));
      }
    }
  }
  const found = await Promise.all(candidates.map(async entry =>
    await directory(entry) ? fs.realpath(entry).catch(() => entry) : undefined
  ));
  return found.filter(Boolean);
}

class Pyright {
  constructor({ root, directory, interpreter, extraPaths = [], diagnostics, log, onExit }) {
    const entry = require.resolve("pyright/langserver.index.js");
    const home = path.dirname(entry);
    // Pyright checks its workspace root before any extraPaths. Use the U
    // file's own directory so a sibling adapter wins over a root namesake.
    const rootUri = pathToFileURL(directory).href;
    const workspaceFolders = [{ uri: rootUri, name: path.basename(directory) || "U" }];
    // Electron runs this copy of the extension host executable as Node.
    // Do not inherit project PATH, NODE_OPTIONS, PYTHONPATH, credentials or
    // virtual-environment activation. pythonPath is a directory by design.
    const env = { ELECTRON_RUN_AS_NODE: "1", PATH: home };
    for (const key of ["SystemRoot", "TEMP", "TMP", "TMPDIR", "LANG", "LC_ALL"]) {
      if (process.env[key]) env[key] = process.env[key];
    }
    const child = this.child = spawn(process.execPath, [entry, "--stdio"], {
      cwd: home, env, windowsHide: true, stdio: "pipe"
    });
    const rpc = this.rpc = createMessageConnection(
      new StreamMessageReader(child.stdout), new StreamMessageWriter(child.stdin)
    );
    this.documents = new Map();
    this.version = 0;
    this.closed = false;
    this.exited = new Promise(resolve => {
      child.once("close", () => {
        const unexpected = !this.closed;
        this.closed = true;
        rpc.dispose();
        resolve();
        if (unexpected) onExit?.();
      });
    });
    child.on("error", error => log?.(error.message));
    child.stdin.on("error", () => {}); // The process close handler disposes outstanding requests.
    child.stderr.on("data", chunk => log?.(chunk.toString().slice(0, 1024)));
    rpc.onError(([error]) => log?.(error.message));
    const folders = packagePaths(interpreter, root);
    const sources = projectSources(directory, root);
    rpc.onRequest("workspace/configuration", async ({ items }) => {
      const search = [directory, await sources, ...extraPaths, root, ...await folders];
      const python = {
        pythonPath: home,
        analysis: {
          extraPaths: [...new Set(search.filter(Boolean))],
          typeCheckingMode: "basic", diagnosticMode: "openFilesOnly",
          autoSearchPaths: false, autoImportCompletions: false, useLibraryCodeForTypes: true
        }
      };
      return items.map(({ section }) => section === "python" ? python : {});
    });
    rpc.onRequest("workspace/workspaceFolders", () => workspaceFolders);
    rpc.onRequest("client/registerCapability", () => null);
    rpc.onRequest("client/unregisterCapability", () => null);
    rpc.onNotification("textDocument/publishDiagnostics", params => {
      if (!this.closed && params.version !== undefined && this.documents.get(params.uri) === params.version) {
        diagnostics?.(params);
      }
    });
    rpc.onNotification("window/logMessage", ({ type, message }) => {
      if (type <= 2) log?.(message);
    });
    rpc.listen();
    this.ready = this.send("initialize", {
      processId: process.pid, rootUri, workspaceFolders,
      capabilities: {
        workspace: { configuration: true, workspaceFolders: true },
        textDocument: {
          hover: { contentFormat: ["plaintext"] },
          signatureHelp: { signatureInformation: {
            documentationFormat: ["plaintext"], parameterInformation: { labelOffsetSupport: true }
          } },
          completion: { completionItem: { documentationFormat: ["plaintext"] } },
          publishDiagnostics: { versionSupport: true }
        }
      }
    }).then(() => rpc.sendNotification("initialized", {}));
  }

  async send(method, params, token, timeout = 15000) {
    if (this.closed || token?.isCancellationRequested) return;
    const source = new CancellationTokenSource();
    let timer, cancel;
    try {
      const interrupted = new Promise((resolve, reject) => {
        timer = setTimeout(() => {
          source.cancel();
          reject(new Error("Pyright timed out during " + method));
        }, timeout);
        cancel = token?.onCancellationRequested(() => {
          source.cancel();
          resolve();
        });
      });
      return await Promise.race([this.rpc.sendRequest(method, params, source.token), interrupted]);
    } finally {
      clearTimeout(timer);
      cancel?.dispose();
      source.dispose();
    }
  }

  // Use server-local increasing versions, including after a document reopens.
  // Each write is queued on the same connection as subsequent queries.
  async update(uri, text) {
    const version = ++this.version;
    const open = this.documents.has(uri);
    this.documents.set(uri, version);
    if (open) {
      await this.rpc.sendNotification("textDocument/didChange", {
        textDocument: { uri, version }, contentChanges: [{ text }]
      });
    } else {
      await this.rpc.sendNotification("textDocument/didOpen", {
        textDocument: { uri, languageId: "python", version, text }
      });
    }
    return version;
  }

  async close(uri) {
    if (!this.documents.delete(uri) || this.closed) return;
    await this.rpc.sendNotification("textDocument/didClose", { textDocument: { uri } });
  }

  query(uri, method, position, token) {
    if (!this.documents.has(uri)) return;
    return this.send("textDocument/" + method, { textDocument: { uri }, position }, token);
  }

  async keywords(uri, position, lines, token) {
    const result = await this.query(uri, "completion", position, token);
    if (result?.items?.length || token?.isCancellationRequested || !this.documents.has(uri)) return result;
    // A trailing comma followed by an empty slot can produce no completions
    // from Pyright. Ask at a placeholder in a separate, short-lived buffer.
    // The real call keeps its exact argument count for checking and inference.
    const copy = lines.slice();
    const { line, character } = position;
    copy[line] = copy[line].slice(0, character) + "__u_cursor" + copy[line].slice(character);
    const temporary = new URL("__ulang_" + randomUUID() + ".py", uri).href;
    try {
      await this.update(temporary, copy.join("\n"));
      return await this.query(temporary, "completion", position, token);
    } finally {
      await this.close(temporary);
    }
  }

  async dispose() {
    if (this.closed) return this.exited;
    this.closed = true;
    this.documents.clear();
    const timeout = setTimeout(() => this.child.kill(), 1200);
    try {
      await this.rpc.sendRequest("shutdown");
      await this.rpc.sendNotification("exit");
    } catch {
      this.child.kill();
    } finally {
      await this.exited;
      clearTimeout(timeout);
    }
  }
}

module.exports = { Pyright, packagePaths };
