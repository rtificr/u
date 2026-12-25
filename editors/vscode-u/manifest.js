// Offer line-oriented templates in u.toml regardless of the active TOML
// extension. Validation and resolution stay in U's own manifest reader.
const path = require("node:path");

const sections = {
  package: "Package identity. Use src/main.u for an application and src/lib.u for a library.",
  dependencies: "U packages available to this project. The key is the local import name.",
  "dev-dependencies": "U packages used for development and tests.",
  workspace: "Group related U packages using member paths relative to this manifest.",
  python: "Environment preferences for the adjacent pyproject.toml and uv.lock."
};
const fields = {
  package: {
    name: ['"${1:demo}"', "U package name. Start with a lowercase letter and use lowercase letters, digits, underscores or hyphens."],
    version: ['"${1:0.1.0}"', "Semantic version of this package, such as 0.1.0."],
    description: ['"${1:Package description}"', "Brief description of the package."],
    authors: ['["${1:Author}"]', "List of package authors."],
    license: ['"${1:MIT}"', "Package license identifier."],
    repository: ['"${1:https://example.org/project}"', "Source repository URL."]
  },
  workspace: {
    members: ['["${1:packages/*}"]', "Member directories. Use packages/* for packages directly under packages/."],
    exclude: ["[$0]", "Optional list of paths to omit from the workspace members."]
  },
  python: {
    "auto-sync": ["${1|true,false|}", "Choose whether to synchronize Python dependencies automatically."],
    groups: ['["${1:dev}"]', "Dependency groups from pyproject.toml to include during sync."],
    extras: ['["${1:cpu}"]', "Optional dependencies from pyproject.toml to include during sync."]
  }
};
const sources = {
  version: ['"${1:^1}"', "Semantic version requirement for a U registry dependency."],
  path: ['{ path = "${1:../library}" }', "Local U package folder, relative to this manifest."],
  git: ['{ git = "${1:https://example.org/library.git}", tag = "${2:v1.0.0}" }',
    "Trusted Git repository. Choose at most one of tag, branch or rev."],
  package: ['{ package = "${1:original-name}", version = "${2:^1}" }',
    "Original package name when the key is a local alias."]
};
const references = {
  rev: "Git revision to check out.",
  tag: "Git tag to check out.",
  branch: "Git branch to track. The lock file records the resolved commit."
};

function isManifest(doc) {
  return doc?.uri.scheme === "file" && path.basename(doc.uri.fsPath) === "u.toml";
}

function context(doc, line) {
  const used = new Set();
  for (let i = line - 1; i >= 0; --i) {
    const text = doc.lineAt(i).text.trimStart();
    if (text.startsWith("[")) {
      const section = /^\[([\w-]+)\]\s*(?:#.*)?$/.exec(text)?.[1];
      return { section, used };
    }
    const key = /^([\w-]+)\s*=/.exec(text)?.[1];
    if (key) used.add(key);
  }
  return { used };
}

function dependency(section) {
  return section === "dependencies" || section === "dev-dependencies";
}

function suggestions(doc, position) {
  if (!isManifest(doc)) return [];
  const { line, character } = position;
  const text = doc.lineAt(line).text;
  const before = text.slice(0, character);
  const after = text.slice(character);
  // No suggestions within strings, comments or a partially typed value.
  if (!/^\]?\s*(?:#.*)?$/.test(after)) return [];
  const key = /^\s*([\w-]*)\s*$/.exec(before);
  const header = /^\s*\[[\w-]*$/.test(before);
  const assigned = /^\s*([\w-]+)\s*=\s*$/.exec(before)?.[1];
  if (!header && !key && !assigned) return [];
  if (after.startsWith("]") && !header) return [];
  const items = [];
  const start = assigned ? character : before.length - before.trimStart().length;
  const end = character + Number(after.startsWith("]"));
  const add = (label, insert, detail) => items.push({ label, insert, detail, start, end });
  if (header || !before.trim()) {
    for (const [name, detail] of Object.entries(sections)) {
      const label = "[" + name + "]";
      const insert = name === "workspace" ? label + "\nmembers = " + fields.workspace.members[0] : label;
      if (label.startsWith(before.trim())) add(label, insert, detail);
    }
    if (header) return items;
  }
  const { section, used } = context(doc, line);
  if (dependency(section)) {
    const name = assigned || key[1];
    if (name && !/^[a-z][a-z0-9_-]*$/.test(name)) return items;
    for (const [kind, [value, detail]] of Object.entries(sources)) {
      const prefix = assigned ? "" : (name || "${1:library}") + " = ";
      const template = name ? value : value.replace(/\$\{(\d+):/g, (_, n) => "${" + (Number(n) + 1) + ":");
      const label = (name ? name + " · " : "") + "U dependency · " + kind;
      add(label, prefix + template, detail);
    }
  } else if (Object.hasOwn(fields, section)) {
    for (const [name, [value, detail]] of Object.entries(fields[section])) {
      if (used.has(name) || (assigned ? name !== assigned : !name.startsWith(key[1]))) continue;
      add(name, assigned ? value : name + " = " + value, detail);
    }
  }
  return items;
}

function describe(doc, position) {
  if (!isManifest(doc)) return;
  const { line, character } = position;
  const text = doc.lineAt(line).text;
  if (text.slice(0, character).includes("#")) return;
  const header = /^\s*\[([\w-]+)\]/.exec(text);
  if (header && character < header[0].length && Object.hasOwn(sections, header[1])) return sections[header[1]];
  const { section } = context(doc, line);
  const key = /^\s*([\w-]+)\s*=/.exec(text);
  if (!key) return;
  if (character < key[0].length - 1) {
    if (dependency(section)) return "Local U dependency name. Use underscores for hyphens when importing the package.";
    if (Object.hasOwn(fields, section) && Object.hasOwn(fields[section], key[1])) return fields[section][key[1]][1];
  }
  if (!dependency(section)) return;
  for (const token of text.matchAll(/[{,]\s*([\w-]+)(?=\s*=)/g)) {
    const end = token.index + token[0].length;
    if (character < end - token[1].length || character > end) continue;
    if (Object.hasOwn(sources, token[1])) return sources[token[1]][1];
    if (Object.hasOwn(references, token[1])) return references[token[1]];
  }
}

function register(vscode) {
  const selector = { scheme: "file", pattern: "**/u.toml" };
  return [
    vscode.languages.registerCompletionItemProvider(selector, {
      provideCompletionItems(doc, position) {
        return suggestions(doc, position).map(({ label, insert, detail, start, end }) => {
          const item = new vscode.CompletionItem(label, vscode.CompletionItemKind.Snippet);
          item.detail = detail;
          item.insertText = new vscode.SnippetString(insert);
          item.range = new vscode.Range(position.line, start, position.line, end);
          return item;
        });
      }
    }, "[", "="),
    vscode.languages.registerHoverProvider(selector, {
      provideHover(doc, position) {
        const description = describe(doc, position);
        if (description) return new vscode.Hover(description);
      }
    })
  ];
}

module.exports = { isManifest, register, suggestions, describe };
