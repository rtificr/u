// Run exactly one in-memory selection with the checked CLI. No terminal,
// shell, temporary source file or implicit fallback to the entire document.
const { spawn } = require("node:child_process");
const path = require("node:path");
const { StringDecoder } = require("node:string_decoder");
const tasks = require("./tasks");

const limit = 512 * 1024;

// Bound each stream independently so a noisy program cannot crowd out a
// diagnostic. Always drain excess bytes, including after a partial UTF-8 unit.
function capture(stream, label, append) {
  const decoder = new StringDecoder("utf8");
  let remaining = limit;
  let text = "";
  let truncated = false;
  const write = chunk => {
    text += chunk;
    if (chunk) append(chunk);
  };
  stream.on("data", chunk => {
    if (truncated) return;
    const bytes = Math.min(remaining, chunk.length);
    write(decoder.write(chunk.subarray(0, bytes)));
    remaining -= bytes;
    if (bytes < chunk.length) {
      truncated = true;
      append("\n[U " + label + " truncated at 512 KiB]\n");
    }
  });
  stream.once("end", () => { if (!truncated) write(decoder.end()); });
  return () => text;
}

function execute(job, launch, token, append) {
  return new Promise((resolve, reject) => {
    const child = launch(job.binary, ["run", "--echo", "--stdin-filename", job.file, "-"], {
      cwd: path.dirname(job.file), shell: false, windowsHide: true, stdio: ["pipe", "pipe", "pipe"],
      env: { ...process.env, ...job.env, NO_COLOR: "1", PYTHONDONTWRITEBYTECODE: "1", PYTHONUNBUFFERED: "1" }
    });
    let cancelled = false;
    let failure;
    const failed = error => { failure ??= error; };
    child.once("error", failed);
    const stdout = capture(child.stdout, "stdout", append);
    const stderr = capture(child.stderr, "stderr", append);
    for (const stream of [child.stdin, child.stdout, child.stderr]) stream.on("error", failed);
    job.cancel = () => {
      if (cancelled) return;
      cancelled = true;
      child.stdin.destroy();
      // Descendants may keep pipe handles open even after the CLI exits.
      child.stdout.destroy();
      child.stderr.destroy();
      if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    };
    const listener = token.onCancellationRequested(job.cancel);
    child.once("close", (code, signal) => {
      listener.dispose();
      job.cancel = undefined;
      if (cancelled) append("\n[U selection cancelled]\n");
      else if (failure && !(code && stderr())) return reject(failure);
      else if (signal) append("\n[U stopped by " + signal + "]\n");
      else if (code !== 0) append("\n[U exited with code " + code + "]\n");
      else if (!stdout() && !stderr()) append("Finished.\n");
      resolve({ code, cancelled, stdout: stdout(), stderr: stderr() });
    });
    if (token.isCancellationRequested) job.cancel();
    else child.stdin.end(job.source, "utf8");
  });
}

function createRunner(vscode, launch = spawn) {
  let output;
  let running;
  let disposed = false;
  const { window, workspace } = vscode;
  const warn = message => { void window.showWarningMessage(message); };
  const append = text => { if (!disposed) output.append(text); };

  async function run(config) {
    if (disposed || !workspace.isTrusted) return;
    if (running) return warn("A U selection is running. Cancel it in the progress notification first.");
    const editor = window.activeTextEditor;
    const doc = editor?.document;
    if (doc?.languageId !== "u" || doc.uri.scheme !== "file" || !doc.uri.fsPath.endsWith(".u") ||
        !workspace.workspaceFolders?.length) {
      return warn("Open a .u file in a trusted workspace folder to run a selection.");
    }
    const target = tasks.sourceTarget(vscode, doc);
    if (!target) return;
    const selection = editor.selection;
    if (editor.selections.length !== 1 || selection.isEmpty) return warn("Select one block of U code first.");
    const text = doc.getText(selection);
    if (!text.trim()) return warn("Select a nonempty block of U code first.");
    const { line, character } = selection.start;
    const version = doc.version;
    const job = { file: doc.uri.fsPath, target };
    running = job;
    try {
      return await window.withProgress({
        title: "Running U selection", location: vscode.ProgressLocation.Notification, cancellable: true
      }, async (_, token) => {
        const directory = path.dirname(job.file);
        const project = await tasks.projectRoot(directory);
        if (disposed || token.isCancellationRequested || !target.current() || doc.version !== version ||
            window.activeTextEditor !== editor || editor.selections.length !== 1 || !selection.isEqual(editor.selection)) return;
        if (!tasks.projectAllowed(vscode, project, target.folder, directory)) return;
        output ??= window.createOutputChannel("U Selection");
        output.clear();
        output.show(true);
        append(job.file + " · line " + (line + 1) + "\n");
        job.binary = tasks.command(config, vscode, target.folder);
        job.env = tasks.environment(config, target.folder, directory);
        job.source = "\n".repeat(line) + " ".repeat(character) + text;
        return execute(job, launch, token, append);
      });
    } catch (error) {
      if (disposed) return;
      const message = "Could not run U selection. Check u.cli.path. " + error.message;
      if (output) append(message + "\n");
      void window.showErrorMessage(message);
    } finally {
      running = undefined;
    }
  }

  return {
    run,
    workspaceChanged() {
      if (running && !running.target.current(false)) running.cancel?.();
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      running?.cancel?.();
      output?.dispose();
    }
  };
}

module.exports = { createRunner };
