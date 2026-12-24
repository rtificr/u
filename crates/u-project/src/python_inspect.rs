//! Explicit inspection of a trusted interpreter for both the editor and CLI.
//! This code runs only on request. Project analysis never calls it.
//! Live inspection imports user code. Static inspection only parses local files.
use serde_json::Value;
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const SCRIPT: &str = include_str!("inspect_python.py");
const STDOUT_LIMIT: usize = 24 * 1024 * 1024;
const STDERR_LIMIT: usize = 64 * 1024;

#[derive(Debug, Hash, PartialEq, Eq, Clone, PartialOrd, Ord)]
pub struct Key {
    pub directory: PathBuf,
    pub interpreter: PathBuf,
    pub module: String,
}

pub fn valid_module(module: &str) -> bool {
    module.len() <= 512
        && module.split('.').all(|name| {
            let mut chars = name.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// Keep draining after the limit. Stopping the reader would block the child's
/// next write and turn a size error into a timeout.
fn drain(
    mut input: impl Read + Send + 'static,
    limit: usize,
    tail: bool,
) -> mpsc::Receiver<Result<Vec<u8>, String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match input.read(&mut buf) {
                Ok(0) => {
                    let _ = tx.send(Ok(bytes));
                    break;
                }
                Ok(n) => {
                    if tail {
                        let overflow = (bytes.len() + n).saturating_sub(limit);
                        bytes.drain(..overflow);
                        bytes.extend_from_slice(&buf[..n]);
                    } else {
                        let keep = n.min((limit + 1).saturating_sub(bytes.len()));
                        bytes.extend_from_slice(&buf[..keep]);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    break;
                }
            }
        }
    });
    rx
}

#[derive(Clone, Copy)]
enum Inspection {
    Runtime,
    Static,
    Editor,
    Overlay,
}

pub fn inspect(key: &Key, timeout: Duration, cancel: &AtomicBool) -> Result<Value, String> {
    run(key, timeout, cancel, Inspection::Runtime)
}

/// Look up typing files without importing even a parent package. This runs
/// in the inspection worker, never during U graph analysis. Only an explicit
/// static CLI request can select an unmarked implementation as its input.
fn local_declarations(key: &Key, explicit: bool) -> Option<(&str, PathBuf)> {
    let candidate = |module: &str| {
        let mut parts = module.split('.');
        let root = parts.next()?;
        let mut package = key.directory.join(root);
        let mut stubs = key.directory.join(format!("{root}-stubs"));
        let mut marked = package.join("py.typed").is_file();
        for part in parts {
            package.push(part);
            stubs.push(part);
            marked |= package.join("py.typed").is_file();
        }
        for base in [&stubs, &package] {
            let init = base.join("__init__.pyi");
            if init.is_file() {
                return Some(init);
            }
            let stub = base.with_extension("pyi");
            if stub.is_file() {
                return Some(stub);
            }
        }
        (explicit || marked)
            .then(|| [package.join("__init__.py"), package.with_extension("py")])
            .and_then(|paths| paths.into_iter().find(|path| path.is_file()))
    };
    let name = key.module.as_str();
    if let Some(path) = candidate(name) {
        return Some((name, path));
    }
    if explicit {
        // The CLI requires a module. Only editor imports can select attributes.
        return None;
    }
    // An untyped implementation is still a real submodule, even if the
    // parent package has a stub.
    let direct = name
        .split('.')
        .fold(key.directory.clone(), |base, p| base.join(p));
    if direct.with_extension("py").is_file() || direct.join("__init__.py").is_file() {
        return None;
    }
    // 'use pkg.Name' may select a symbol from pkg rather than a submodule.
    let (parent, _) = name.rsplit_once('.')?;
    candidate(parent).map(|path| (parent, path))
}

/// The editor can prefer declarations or explicitly request a live overlay.
pub fn inspect_editor(
    key: &Key,
    timeout: Duration,
    cancel: &AtomicBool,
    live: bool,
) -> Result<Value, String> {
    let mode = if live {
        Inspection::Overlay
    } else {
        Inspection::Editor
    };
    run(key, timeout, cancel, mode)
}

fn run(
    key: &Key,
    timeout: Duration,
    cancel: &AtomicBool,
    mode: Inspection,
) -> Result<Value, String> {
    if !valid_module(&key.module) {
        return Err("Invalid Python module path".into());
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Inspection cancelled".into());
    }
    let declarations = match mode {
        Inspection::Runtime => None,
        Inspection::Static => Some(local_declarations(key, true).ok_or_else(|| {
            format!(
                "No local .pyi or .py file for {} under {}. Static inspection never imports the module",
                key.module, key.directory.display()
            )
        })?),
        Inspection::Editor | Inspection::Overlay => local_declarations(key, false),
    };
    let mut command = Command::new(&key.interpreter);
    if declarations.is_some() && !matches!(mode, Inspection::Overlay) {
        // Exclude cwd, PYTHONPATH and site initialization from the parser.
        command.args(["-I", "-S"]);
    }
    command
        .current_dir(&key.directory)
        .args(["-B", "-", &key.module]);
    if let Some((module, path)) = declarations {
        let flag = if matches!(mode, Inspection::Overlay) {
            "--overlay"
        } else {
            "--declarations"
        };
        command.args([flag, module]).arg(path);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", key.interpreter.display()))?;
    let deadline = Instant::now() + timeout;
    let stdout = drain(child.stdout.take().expect("piped"), STDOUT_LIMIT, false);
    let stderr = drain(child.stderr.take().expect("piped"), STDERR_LIMIT, true);
    // The inspector can exceed the Windows process command-line limit.
    // Feed it through stdin and close the pipe before Python runs the module.
    // A stalled interpreter must still be subject to the deadline below.
    let mut script = child.stdin.take().expect("piped");
    let (tx, written) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(script.write_all(SCRIPT.as_bytes()));
    });
    let status = loop {
        let error = if cancel.load(Ordering::Acquire) {
            "Inspection cancelled".to_owned()
        } else if Instant::now() >= deadline {
            format!(
                "Inspection timed out after {} seconds",
                timeout.as_secs_f32()
            )
        } else {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    thread::sleep(Duration::from_millis(15));
                    continue;
                }
                Err(e) => e.to_string(),
            }
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    };
    let read = |rx: mpsc::Receiver<Result<Vec<u8>, String>>| {
        rx.recv_timeout(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(1)),
        )
        .map_err(|_| "Inspection streams did not close".to_owned())?
    };
    let output = read(stdout)?;
    let errors = read(stderr)?;
    if !status.success() {
        let reason = String::from_utf8_lossy(&errors);
        let last = reason.trim().lines().last().unwrap_or("no details");
        return Err(format!(
            "Python failed ({status}): {}",
            last.chars().take(500).collect::<String>()
        ));
    }
    written
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| "Python inspector input did not close".to_owned())?
        .map_err(|e| format!("Could not send Python inspector: {e}"))?;
    if output.len() > STDOUT_LIMIT {
        return Err("Python metadata exceeded the 24 MiB limit".into());
    }
    let result: Value =
        serde_json::from_slice(&output).map_err(|e| format!("Invalid Python metadata: {e}"))?;
    Ok(result)
}

/// Import a trusted Python module and generate a checked host interface.
pub fn interface(key: &Key, timeout: Duration, cancel: &AtomicBool) -> Result<String, String> {
    generate(key, timeout, cancel, Inspection::Runtime)
}

/// Parse local Python declarations with a trusted, isolated interpreter.
/// Missing or invalid inputs are errors. This never falls back to importing.
pub fn static_interface(
    key: &Key,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<String, String> {
    generate(key, timeout, cancel, Inspection::Static)
}

fn generate(
    key: &Key,
    timeout: Duration,
    cancel: &AtomicBool,
    mode: Inspection,
) -> Result<String, String> {
    if !valid_module(&key.module) || !key.module.split('.').all(identifier) {
        return Err(format!(
            "Unsupported Python module name {:?}. Use dotted U identifiers",
            key.module
        ));
    }
    let data = run(key, timeout, cancel, mode)?;
    render(&key.module, &data, cancel)
}

fn identifier(name: &str) -> bool {
    u_syntax::lex("<python>", name).is_ok_and(|t| {
        t.len() == 2 && matches!(&t[0].kind, u_syntax::TokenKind::Ident(actual) if actual == name)
    })
}

fn class(item: &Value, name: &str) -> bool {
    item["kind"] == "class" && !u_types::reserved_class_name(name)
}

fn render(module: &str, data: &Value, cancel: &AtomicBool) -> Result<String, String> {
    if data["attribute"] == true {
        return Err(format!(
            "{module} is a Python attribute. Generate an interface for its containing module instead"
        ));
    }
    if data["truncated"] == true {
        return Err(format!(
            "Python metadata for {module} was truncated. Inspect a smaller submodule"
        ));
    }
    let declarations = data["declarations"] == true;
    let items = data["items"]
        .as_array()
        .ok_or("Missing Python metadata")?
        .iter()
        .filter(|item| !declarations || item["private"] != true);
    let mut classes = std::collections::HashMap::new();
    for item in items.clone() {
        if let Some(name) = item["name"].as_str()
            && identifier(name)
            && class(item, name)
        {
            let info = HostClass {
                name,
                parameters: type_parameters(item),
                mapping: item["typed_dict"] == true,
            };
            classes.insert(name.to_owned(), info.clone());
            classes.insert(format!("{module}.{name}"), info.clone());
            if let Some(path) = item["qualified"].as_str() {
                // Prefer a class's canonical name over re-exported aliases.
                if path.rsplit('.').next() == Some(name) {
                    classes.insert(path.to_owned(), info);
                } else {
                    classes.entry(path.to_owned()).or_insert(info);
                }
            }
        }
    }
    let imports = Imports {
        classes,
        declarations,
    };
    let mut out = format!("module {module}\n\n");
    for item in items {
        if cancel.load(Ordering::Acquire) {
            return Err("Inspection cancelled".into());
        }
        imports.declare(item, None, &mut out)?;
    }
    let filename = format!("{module}.ui");
    let program = u_syntax::parse_interface(&filename, &out).map_err(|e| {
        format!(
            "Invalid generated interface for {module} at byte {}: {e}",
            e.span.offset()
        )
    })?;
    u_types::check_interface(&program, &filename, &out).map_err(|e| {
        format!(
            "Invalid generated interface for {module} at byte {}: {e}",
            e.span.offset()
        )
    })?;
    Ok(out)
}

#[derive(Clone)]
struct HostClass<'a> {
    name: &'a str,
    parameters: Vec<&'a str>,
    mapping: bool,
}

// TypedDict annotations describe plain Python dictionaries. U can check
// their string keys but cannot express per-key types or optionality here.
const MAPPING: &str = "Dict<str, any>";

#[derive(Clone, Copy)]
struct Scope<'a> {
    owner: Option<&'a HostClass<'a>>,
    parameters: &'a [&'a str],
}

impl Scope<'_> {
    fn binds(self, name: &str) -> bool {
        self.parameters.contains(&name)
            || self
                .owner
                .is_some_and(|owner| owner.parameters.contains(&name))
    }
}

fn type_parameters(item: &Value) -> Vec<&str> {
    let Some(params) = item["type_parameters"].as_array() else {
        return Vec::new();
    };
    if params.len() > 32 || item["unsupported_generics"] == true {
        return Vec::new();
    }
    let mut names = Vec::new();
    for param in params {
        let Some(name) = param.as_str() else {
            return Vec::new();
        };
        if name.len() > 128
            || !identifier(name)
            || u_types::reserved_class_name(name)
            || matches!(name, "Self" | "None" | "Any")
            || names.contains(&name)
        {
            return Vec::new();
        }
        names.push(name);
    }
    names
}

fn type_arguments(names: &[&str]) -> String {
    if names.is_empty() {
        String::new()
    } else {
        format!("<{}>", names.join(", "))
    }
}

/// Split one Python subscript or callback parameter list. Quoted forward
/// references and Annotated metadata can contain commas and brackets.
fn python_arguments(text: &str) -> Option<Vec<&str>> {
    if text.trim().is_empty() {
        return Some(Vec::new());
    }
    let mut arguments = Vec::new();
    let mut closing = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    let mut start = 0;
    for (index, ch) in text.char_indices() {
        if let Some(end) = quote {
            if !escaped && ch == end {
                quote = None;
            }
            escaped = !escaped && ch == '\\';
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '[' => closing.push(']'),
            '(' => closing.push(')'),
            '{' => closing.push('}'),
            ']' | ')' | '}' => {
                if closing.pop() != Some(ch) {
                    return None;
                }
            }
            ',' if closing.is_empty() => {
                arguments.push(text[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
        if closing.len() > 16 || arguments.len() > 32 {
            return None;
        }
    }
    let last = text[start..].trim();
    if !last.is_empty() {
        arguments.push(last);
    }
    (closing.is_empty()
        && quote.is_none()
        && arguments.len() <= 32
        && arguments.iter().all(|arg| !arg.is_empty()))
    .then_some(arguments)
}

/// Only emit types with a known U spelling. Never splice a Python annotation,
/// docstring, default value or unevaluated expression into generated source.
struct Imports<'a> {
    classes: std::collections::HashMap<String, HostClass<'a>>,
    declarations: bool,
}

impl Imports<'_> {
    fn ty(&self, value: &Value, scope: Scope<'_>) -> String {
        self.type_name(value.as_str().unwrap_or_default(), scope, 0)
            .unwrap_or_else(|| "any".into())
    }

    fn type_name(&self, raw: &str, scope: Scope<'_>, depth: u8) -> Option<String> {
        if depth >= 8 || raw.len() > 2048 {
            return None;
        }
        let raw = raw.trim().trim_matches(['\'', '"']);
        // inspect.formatannotation includes a variance marker on nested TypeVars.
        let variable = raw.strip_prefix(['~', '+', '-']).unwrap_or(raw);
        if scope.binds(variable) {
            return Some(variable.to_owned());
        }
        let name = raw.strip_prefix("builtins.").unwrap_or(raw);
        match name {
            "None" | "NoneType" | "types.NoneType" => return Some("()".into()),
            "bool" | "int" | "float" | "str" => return Some(name.into()),
            "typing.Any" | "typing_extensions.Any" => return Some("any".into()),
            "typing.Self" | "typing_extensions.Self" | "Self" => {
                let class = scope.owner?;
                // A Python type parameter may shadow its declaring class.
                // A U reference to that class would bind the parameter instead.
                if scope.binds(class.name) {
                    return None;
                }
                return Some(format!(
                    "{}{}",
                    class.name,
                    type_arguments(&class.parameters)
                ));
            }
            _ => {}
        }
        if let Some(class) = self.classes.get(raw) {
            if class.mapping {
                return Some(MAPPING.into());
            }
            return (!scope.binds(class.name)).then(|| class.name.to_owned());
        }
        if name == "Any" {
            return Some("any".into());
        }
        let (base, inner) = name.strip_suffix(']')?.split_once('[')?;
        let base = base.trim();
        let args = python_arguments(inner)?;
        let nested = |text: &str| self.type_name(text, scope, depth + 1);
        let list = |fields: &[&str]| {
            fields
                .iter()
                .map(|field| nested(field))
                .collect::<Option<Vec<_>>>()
        };
        let result = match (base, args.as_slice()) {
            (_, fields) if self.classes.contains_key(base) => {
                let class = &self.classes[base];
                if scope.binds(class.name)
                    || fields.is_empty()
                    || fields.len() != class.parameters.len()
                {
                    return None;
                }
                if class.mapping {
                    return Some(MAPPING.into());
                }
                format!("{}<{}>", class.name, list(fields)?.join(", "))
            }
            ("list" | "typing.List" | "List", [t]) => format!("Array<{}>", nested(t)?),
            ("dict" | "typing.Dict" | "Dict", [k, v]) => {
                let key = nested(k)?;
                matches!(key.as_str(), "int" | "str" | "bool").then_some(())?;
                format!("Dict<{key}, {}>", nested(v)?)
            }
            ("tuple" | "typing.Tuple" | "Tuple", fields) if !fields.is_empty() => {
                // () is Python None at the bridge, not an empty Python tuple.
                // Ellipsis, unpacked packs and () have no nested U type.
                let comma = if fields.len() == 1 { "," } else { "" };
                format!("({}{comma})", list(fields)?.join(", "))
            }
            (
                "typing.Callable"
                | "typing_extensions.Callable"
                | "collections.abc.Callable"
                | "Callable",
                [params, result],
            ) => {
                let params = params.strip_prefix('[')?.strip_suffix(']')?;
                let params = list(&python_arguments(params)?)?.join(", ");
                format!("fn({params}) -> {}", nested(result)?)
            }
            ("typing.Annotated" | "typing_extensions.Annotated" | "Annotated", [inner, _, ..]) => {
                nested(inner)?
            }
            _ => return None,
        };
        (result.len() <= 2048).then_some(result)
    }

    fn declare(
        &self,
        item: &Value,
        owner: Option<&HostClass<'_>>,
        out: &mut String,
    ) -> Result<(), String> {
        let name = item["name"].as_str().ok_or("Missing Python name")?;
        if item["parameters_truncated"] == true {
            return Err(format!("Python parameter list for {name} was truncated"));
        }
        // Reserved U words cannot name interface declarations. Do not invent an
        // alias that the imported Python object does not actually provide.
        if !identifier(name) || (owner.is_some() && matches!(name, "init" | "__init__")) {
            return Ok(());
        }
        let indent = if owner.is_some() { "    " } else { "" };
        let mut scope = Scope {
            owner,
            parameters: &[],
        };
        // Nested Python classes have no equivalent class declaration inside a
        // .ui class. The value can still be referenced and called dynamically.
        if owner.is_some() && item["kind"] == "class" {
            out.push_str(&format!("{indent}const {name}: any\n"));
        } else if item["typed_dict"] == true {
            // The Python factory accepts the normal dict forms. In
            // particular a declaration's keys are not required keywords.
            out.push_str(&format!(
                "fn {name}(*args: any, **kwargs: any) -> {MAPPING}\n"
            ));
        } else if class(item, name) {
            let class = &self.classes[name];
            let generics = type_arguments(&class.parameters);
            out.push_str(&format!("class {name}{generics} {{\n"));
            scope.owner = Some(class);
            let params = self.parameters(item, scope);
            out.push_str(&format!("    fn init({params}) -> ()\n"));
            for member in item["members"].as_array().into_iter().flatten() {
                self.declare(member, Some(class), out)?;
            }
            out.push_str("}\n");
        } else if item["kind"] == "function" || item["kind"] == "class" {
            let mut variables = type_parameters(item);
            if item["signature_hint_only"] == true || item["kind"] == "class" {
                variables.clear();
            }
            // U disallows method binders shadowing a class type parameter.
            // Drop the conflicting scope rather than binding the wrong T.
            if owner
                .is_some_and(|class| variables.iter().any(|name| class.parameters.contains(name)))
            {
                scope.owner = None;
                variables.clear();
            }
            scope.parameters = &variables;
            let generics = type_arguments(&variables);
            let params = self.parameters(item, scope);
            let ty = self.call_result(item, scope);
            out.push_str(&format!("{indent}fn {name}{generics}({params}) -> {ty}\n"));
        } else {
            let ty = self.ty(&item["returns"], scope);
            let keyword = if item["readonly"] == true {
                "const"
            } else {
                "let"
            };
            out.push_str(&format!("{indent}{keyword} {name}: {ty}\n"));
        }
        Ok(())
    }

    fn call_result(&self, item: &Value, scope: Scope<'_>) -> String {
        let uncertain = std::iter::once(item)
            .chain(self.overloads(item))
            .any(|shape| {
                shape["return_hint_only"] == true
                    || shape["signature_hint_only"] == true
                    || shape["async"] == true
            });
        if uncertain || item["kind"] == "class" {
            "any".into()
        } else {
            self.ty(&item["returns"], scope)
        }
    }

    fn parameters(&self, item: &Value, scope: Scope<'_>) -> String {
        self.known_parameters(item, scope)
            .unwrap_or_else(|| "*args: any, **kwargs: any".to_owned())
    }

    // Live inspection describes the actual implementation separately. The
    // declaration parser instead uses the first overload as an editor preview.
    fn overloads<'a>(&self, item: &'a Value) -> &'a [Value] {
        if self.declarations
            && let Some(shapes) = item["overloads"].as_array()
        {
            shapes
        } else {
            &[]
        }
    }

    fn known_parameters(&self, item: &Value, scope: Scope<'_>) -> Option<String> {
        // A delegated method or the first overload of an opaque native
        // function is a useful editor hint, not a static calling contract.
        if item["signature_hint_only"] == true {
            return None;
        }
        let params = item["parameters"].as_array()?;
        let signature = item["signature"].as_str()?;
        if signature.is_empty() || (params.is_empty() && !signature.starts_with("()")) {
            return None;
        }
        // A .ui declaration has one signature. Preserve common parameter
        // positions and names, widening disagreeing types and optionality.
        // Distinct call shapes require an unrestricted callable.
        let overloads = self.overloads(item);
        if overloads.iter().any(|alt| {
            alt["signature_hint_only"] == true
                || alt["parameters_truncated"] == true
                || alt["parameters"]
                    .as_array()
                    .is_none_or(|p| p.len() != params.len())
        }) {
            return None;
        }
        let mut pieces = Vec::new();
        let mut names = std::collections::HashSet::new();
        let mut keyword_only = false;
        for (i, p) in params.iter().enumerate() {
            let name = p["name"].as_str()?;
            if !identifier(name) || !names.insert(name) {
                return None;
            }
            let prefix = match p["kind"].as_str()? {
                "POSITIONAL_ONLY" | "POSITIONAL_OR_KEYWORD" => "",
                "VAR_POSITIONAL" => {
                    keyword_only = true;
                    "*"
                }
                "VAR_KEYWORD" => "**",
                "KEYWORD_ONLY" => {
                    if !keyword_only {
                        pieces.push("*".into());
                        keyword_only = true;
                    }
                    ""
                }
                _ => return None,
            };
            let mut ty = self.ty(&p["annotation"], scope);
            let mut optional = p["optional"] == true;
            for alt in overloads {
                let other = &alt["parameters"][i];
                if other["name"] != name || other["kind"] != p["kind"] {
                    return None;
                }
                if other["annotation"] != p["annotation"] {
                    ty = "any".into();
                }
                optional |= other["optional"] == true;
            }
            let optional = if optional { " = ..." } else { "" };
            pieces.push(format!("{prefix}{name}: {ty}{optional}"));
            if p["kind"] == "POSITIONAL_ONLY"
                && params
                    .get(i + 1)
                    .is_none_or(|p| p["kind"] != "POSITIONAL_ONLY")
            {
                pieces.push("/".into());
            }
        }
        Some(pieces.join(", "))
    }
}
