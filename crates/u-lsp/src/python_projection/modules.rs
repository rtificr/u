//! Keep an imported U module's bindings in their own lexical scope. Pyright
//! cannot import a file that exists only in a didOpen message. Each helper
//! therefore returns just the public, Python-derived symbols of one U module.
use super::{Document, Index, Projection, Server, subclasses};
use crate::document::file_uri_to_path;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    rc::Rc,
};
use u_syntax::{Expr, ExprKind};

type Exports = BTreeMap<String, String>;

#[derive(Default)]
pub(super) struct Dependencies {
    direct: HashMap<usize, String>,
    modules: HashMap<usize, Rc<Exports>>,
}

impl Dependencies {
    pub fn lookup(&self, index: &Index, expr: &Expr) -> Option<&str> {
        match &expr.kind {
            ExprKind::Name(name) if !self.direct.is_empty() => {
                let id = index.local(name, expr.span.start)?;
                self.direct.get(&id).map(String::as_str)
            }
            ExprKind::Member { target, name, .. } if !self.modules.is_empty() => {
                if let ExprKind::Name(alias) = &target.kind {
                    let id = index.local(alias, target.span.start)?;
                    return self.modules.get(&id)?.get(name).map(String::as_str);
                }
                None
            }
            _ => None,
        }
    }
}

pub(super) struct Graph {
    pub environment: (PathBuf, PathBuf),
    pub lines: Vec<String>,
    pub dependencies: BTreeMap<String, Rc<Exports>>,
    budget: usize,
}

impl Graph {
    pub fn new(environment: (PathBuf, PathBuf)) -> Self {
        Self {
            environment,
            lines: vec![
                "import builtins as _u_builtins".into(),
                "from typing import Any as __u_Any, Callable as _u_Callable".into(),
                "__u_unknown: __u_Any = ...".into(),
            ],
            dependencies: BTreeMap::new(),
            budget: 512 * 1024,
        }
    }

    fn inputs(&mut self, server: &Server, doc: &Document, root: &str) -> Dependencies {
        let mut inputs = Dependencies::default();
        for import in &doc.index().imports {
            let Some(binding) = import.binding else {
                continue;
            };
            if import.dynamic || server.cancelled() {
                continue;
            }
            let path = import.path.join(".");
            let (module, name) = if doc.modules.contains_key(&path) {
                (path.as_str(), None)
            } else if let Some((prefix, name)) = path.rsplit_once('.') {
                (prefix, Some(name))
            } else {
                continue;
            };
            let Some(target) = doc.modules.get(module) else {
                continue;
            };
            if doc.interfaces.contains_key(module)
                || !target.starts_with("file:")
                || !target.ends_with(".u")
                || target == root
            {
                continue;
            }
            if !self.dependencies.contains_key(target) {
                // The same import can refer to different Python files in
                // different source directories or virtual environments.
                if self.dependencies.len() >= 16
                    || self.budget == 0
                    || server.environment(Some(target)).as_ref() != Some(&self.environment)
                {
                    continue;
                }
                // Register first to break cycles in incomplete graphs.
                self.dependencies.insert(target.clone(), Rc::default());
                self.project(server, target, root);
            }
            let exports = &self.dependencies[target];
            if let Some(name) = name {
                if let Some(label) = exports.get(name) {
                    inputs.direct.insert(binding, label.clone());
                }
            } else if !exports.is_empty() {
                inputs.modules.insert(binding, Rc::clone(exports));
            }
        }
        inputs
    }

    pub fn project(&mut self, server: &Server, uri: &str, root: &str) -> Option<Vec<Value>> {
        let primary = uri == root;
        let doc = server.documents.get(uri)?;
        let index = doc.index();
        if index.is_interface || !server.valid_inspection_graph(uri) || server.cancelled() {
            return None;
        }
        if !primary {
            self.budget = self.budget.checked_sub(doc.text.len())?;
        }
        let number = self.dependencies.len();
        let mut imports = server.python_imports(uri);
        let inputs = self.inputs(server, doc, root);
        let partial = if primary {
            unfinished_imports(server, uri, doc)
        } else {
            vec![]
        };
        let bridge = index.imports.iter().any(|i| {
            !i.dynamic
                && i.path == ["python"]
                && server
                    .import_target(uri, i)
                    .is_some_and(|target| target.uri == "u://stdlib/python/python.ui")
        });
        if partial.is_empty()
            && !bridge
            && imports.is_empty()
            && inputs.direct.is_empty()
            && inputs.modules.is_empty()
        {
            return None;
        }
        let text = index.recovered.as_deref().unwrap_or(&doc.text);
        let (program, _) = u_syntax::parse_recovering("<python-tools>", text);
        imports.sort_by_key(|import| import.selection.start);
        let foreign = imports.iter().filter_map(|i| i.binding).collect();
        let dynamic = imports
            .iter()
            .filter(|i| i.dynamic)
            .filter_map(|&i| i.binding.map(|id| (id, i)))
            .collect();
        let wildcards = imports
            .iter()
            .filter(|i| i.binding.is_none())
            .map(|i| &i.scope)
            .collect();
        let classes = subclasses::Classes::collect(server, uri, index, &program, &foreign);
        let mut out = Projection {
            server,
            uri,
            doc,
            index,
            annotations: &program.annotations,
            foreign,
            classes,
            imports,
            dynamic,
            wildcards,
            inputs,
            inline_imports: None,
            primary,
            lines: std::mem::take(&mut self.lines),
            links: Vec::new(),
            indent: 0,
            col: 0,
        };
        let before = out.lines.len();
        if !primary {
            out.line(&format!("def _u_scope_{number}():"));
            out.indent = 1;
        }
        // Inline literal imports need a declaration before their first use
        // even when the call occurs in a nested expression.
        if bridge {
            out.inline_imports = Some(out.lines.len());
            out.line("");
        }
        out.body(&program.items, false);
        for (end, path) in partial {
            out.line(&format!("from {path} import "));
            out.link("import", &(end..end), out.point(), out.col);
            out.push("__u_cursor");
        }
        if !primary {
            let public: BTreeMap<_, _> = index
                .symbols
                .iter()
                .enumerate()
                .filter(|(id, s)| s.public && s.top_level() && out.foreign.contains(id))
                .map(|(id, s)| (s.name.clone(), out.symbol_label(id)))
                .take(256)
                .collect();
            if public.is_empty() {
                out.lines.truncate(before);
            } else {
                let names = public.values().cloned().collect::<Vec<_>>().join(", ");
                let exports: Exports = public
                    .into_keys()
                    .map(|name| {
                        let label = format!("_u_export_{number}_{name}");
                        (name, label)
                    })
                    .collect();
                let values = exports.values().cloned().collect::<Vec<_>>().join(", ");
                out.line(&format!("return ({names},)"));
                out.indent = 0;
                out.line(&format!("({values},) = _u_scope_{number}()"));
                self.dependencies.insert(uri.to_owned(), Rc::new(exports));
            }
        }
        self.lines = out.lines;
        Some(out.links)
    }
}

// A trailing dot in a U use statement has no import node yet. Offer
// static suggestions at that one position only. This must never create an
// inspection site or authorize an import of the unfinished name.
fn unfinished_imports(server: &Server, uri: &str, doc: &Document) -> Vec<(usize, String)> {
    let index = doc.index();
    let mut result = vec![];
    for &dot in &index.masked_dots {
        if result.len() >= 16 || server.cancelled() {
            break;
        }
        if dot < 2 {
            continue;
        }
        let mut start = dot - 1;
        while start >= 2 && index.token(start - 1) == "." {
            start -= 2;
        }
        if start == 0 || index.token(start - 1) != "use" || index.token(start) == "python" {
            continue;
        }
        let parts: Vec<_> = (start..dot)
            .step_by(2)
            .map(|i| index.token(i).to_owned())
            .collect();
        if parts.len() > 32
            || !parts
                .iter()
                .all(|name| u_project::python_export::ident(name))
        {
            continue;
        }
        let Some(file) = file_uri_to_path(uri) else {
            continue;
        };
        let name = parts.join(".");
        if doc.modules.contains_key(&name)
            || u_project::resolve_module(&file, &parts, &server.overlays).is_some()
        {
            continue;
        }
        result.push((index.tokens[dot].span.end, name));
    }
    result
}
