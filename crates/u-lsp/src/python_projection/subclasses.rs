//! A literal U python.subclass method table has enough information to show
//! Pyright the constructor and the other callbacks in the same class. This
//! lets it infer instance fields, including fields defined only in U.
use super::{Index, Projection, Server};
use crate::resolve::Id;
use std::collections::{HashMap, HashSet};
use u_syntax::{Expr, ExprKind, Program, Span, Stmt};

#[derive(Default)]
pub(super) struct Classes<'a> {
    pub definitions: HashMap<usize, Class<'a>>,
    pub callbacks: HashSet<usize>,
}

pub(super) struct Class<'a> {
    base: &'a Expr,
    methods: Vec<(&'a str, &'a Stmt)>,
}

impl<'a> Classes<'a> {
    pub fn collect(
        server: &'a Server,
        uri: &str,
        index: &Index,
        program: &'a Program,
        foreign: &HashSet<usize>,
    ) -> Self {
        let mut classes = Self::default();
        if index.flow.python_classes.is_empty() {
            return classes;
        }
        let mut functions = HashMap::new();
        let mut bases = HashMap::new();
        for stmt in u_syntax::statements(program) {
            match stmt {
                Stmt::Def {
                    span, decorators, ..
                } if decorators.is_empty() => {
                    functions.insert(span.start, stmt);
                }
                Stmt::Let { value, span, .. } => {
                    if let ExprKind::Call { args, .. } = &value.kind
                        && let Some(base) = args
                            .iter()
                            .find(|a| a.name.as_deref() == Some("base"))
                            .or_else(|| args.get(1).filter(|a| a.name.is_none()))
                    {
                        bases.insert(span.start, &base.value);
                    }
                }
                _ => {}
            }
        }
        // A callback with multiple owners cannot be given a unique receiver.
        let mut used = HashSet::new();
        let mut shared = HashSet::new();
        for class in index.flow.python_classes.values() {
            for &id in class.methods.values() {
                if !used.insert(id) {
                    shared.insert(id);
                }
            }
        }
        for &id in index.flow.python_classes.keys() {
            let Some(class) = server.python_class(&Id(uri.to_owned(), id)) else {
                continue;
            };
            let symbol = &index.symbols[id];
            if !class.complete
                || !class
                    .base
                    .as_ref()
                    .is_some_and(|(id, _)| foreign.contains(id))
            {
                continue;
            }
            let Some(&base) = bases.get(&symbol.range.start) else {
                continue;
            };
            let mut methods = vec![];
            for (name, &method) in &class.methods {
                let callback = &index.symbols[method];
                // Only an identifier can appear in a generated method header.
                if shared.contains(&method)
                    || callback.parent != symbol.parent
                    || !u_project::python_export::ident(name)
                {
                    break;
                }
                if let Some(&stmt) = functions.get(&callback.range.start) {
                    methods.push((name.as_str(), stmt));
                }
            }
            if !methods.is_empty() && methods.len() == class.methods.len() {
                classes.callbacks.extend(
                    class
                        .methods
                        .values()
                        .map(|&id| index.symbols[id].range.start),
                );
                classes.definitions.insert(id, Class { base, methods });
            }
        }
        classes
    }
}

impl Projection<'_> {
    pub(super) fn subclass(&mut self, id: usize, name: &str, span: &Span, class: Class<'_>) {
        self.line("class ");
        self.token("value", span, name);
        self.foreign.insert(id);
        self.push("(");
        self.expr(class.base);
        self.push("):");
        self.indent += 1;
        for (label, stmt) in &class.methods {
            if let Stmt::Def {
                params,
                body,
                return_type,
                ..
            } = stmt
            {
                self.line(&format!("def {label}("));
                // Leave the receiver implicit so Pyright sees the derived
                // instance even when a callback accepts the base class.
                self.params(params, false, true);
                self.push(")");

                self.result(return_type, body.span.start);
                self.push(":");
                self.suite(body, *label != "__init__" && return_type != "()");
            }
        }
        self.indent -= 1;
        for (label, stmt) in class.methods {
            if let Stmt::Def { name: function, .. } = stmt {
                self.line(&format!("{function} = {name}.{label}"));
            }
        }
    }
}
