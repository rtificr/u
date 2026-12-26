//! U functions supplied in a literal method table to python.subclass are
//! callable declarations with an implicit first argument on instances.
//! Resolve only static names. This never loads or calls a Python object.
use crate::{
    analysis::SymbolKind as Kind,
    index::{Index, Step, Symbol},
    resolve::Id,
    server::Server,
};
use std::collections::{BTreeMap, HashMap};
use u_syntax::{Expr, ExprKind, ParameterKind, Program, Span, Stmt};

#[derive(Debug)]
pub struct Subclass {
    bridge: usize,
    // A directly imported base or one named member of an imported module.
    pub(crate) base: Option<(usize, Option<String>)>,
    pub methods: BTreeMap<String, usize>,
    pub fields: BTreeMap<String, usize>,
    pub(crate) complete: bool,
}

impl Index {
    pub fn index_subclass(&mut self, id: usize, expr: &Expr) {
        let ExprKind::Call { callee, args } = &expr.kind else {
            return;
        };
        let ExprKind::Member { target, name, .. } = &callee.kind else {
            return;
        };
        let ExprKind::Name(alias) = &target.kind else {
            return;
        };
        if name != "subclass" || args.len() != 3 || args.iter().any(|a| a.spread.is_some()) {
            return;
        }
        let Some(bridge) = self.local(alias, target.span.start) else {
            return;
        };
        if !self
            .imports
            .iter()
            .any(|imp| imp.binding == Some(bridge) && imp.path == ["python"])
        {
            return;
        }
        let arg = |slot: usize, name: &str| {
            args.iter()
                .find(|arg| arg.name.as_deref() == Some(name))
                .or_else(|| args.get(slot).filter(|arg| arg.name.is_none()))
                .map(|a| &a.value)
        };
        let Some(Expr {
            kind: ExprKind::Dict(items),
            ..
        }) = arg(2, "methods")
        else {
            return;
        };
        let base = arg(1, "base").and_then(|base| {
            let (root, member) = match &base.kind {
                ExprKind::Member { target, name, .. } => (target.as_ref(), Some(name.clone())),
                _ => (base, None),
            };
            let ExprKind::Name(name) = &root.kind else {
                return None;
            };
            let key = self.local(name, root.span.start)?;
            (self.symbols[key].kind == Kind::Module).then_some((key, member))
        });
        let mut methods = BTreeMap::new();
        for (key, value) in items {
            // The fixed-signature Python adapter forwards to its single
            // callback. Resolve the actual bridge binding before looking
            // through it, never an arbitrary function with the same name.
            let value = if let ExprKind::Call { callee, args } = &value.kind
                && let [arg] = args.as_slice()
                && arg.name.is_none()
                && arg.spread.is_none()
                && let ExprKind::Member { target, name, .. } = &callee.kind
                && u_syntax::contracts::canonical_name("python", name) == "asFunction"
                && let ExprKind::Name(alias) = &target.kind
                && self.local(alias, target.span.start) == Some(bridge)
            {
                &arg.value
            } else {
                value
            };
            let (ExprKind::Str(label), ExprKind::Name(function)) = (&key.kind, &value.kind) else {
                continue;
            };
            let Some(method) = self.local(function, value.span.start) else {
                continue;
            };
            if self.symbols[method].kind != Kind::Function
                || !self.symbols[method].params.first().is_some_and(|p| {
                    matches!(
                        p.kind,
                        ParameterKind::PositionalOnly | ParameterKind::PositionalOrNamed
                    )
                })
            {
                continue;
            }
            methods.insert(label.clone(), method);
            let first = &self.symbols[method].params[0].name;
            let receiver = self.named(first).find(|&arg| {
                let p = &self.symbols[arg];
                p.kind == Kind::Parameter
                    && p.parent == Some(method)
                    && p.ty.as_deref() == Some("any")
            });
            if let Some(receiver) = receiver {
                // A callback reused by multiple classes has no unique receiver.
                self.flow
                    .python_receivers
                    .entry(receiver)
                    .and_modify(|owner| {
                        if *owner != Some(id) {
                            *owner = None
                        }
                    })
                    .or_insert(Some(id));
            }
        }
        self.flow.python_classes.insert(
            id,
            Subclass {
                bridge,
                base,
                complete: methods.len() == items.len(),
                methods,
                fields: BTreeMap::new(),
            },
        );
    }

    /// Associate a direct write on a callback's first parameter with its
    /// method. Also notice later mutations on a named instance or simple
    /// alias. These only invalidate a candidate, never establish a type.
    fn field_writer<'a>(&'a self, mut span: &'a Span) -> Option<usize> {
        for _ in 0..8 {
            let call = self.flow.steps.get(span);
            let root = match call {
                Some(Step::Call(callee, _)) => callee,
                None => span,
                _ => return None,
            };
            let name = self.tokens.get(self.first(root.start))?;
            if name.span != *root {
                return None;
            }
            let binding = self.local(&name.text, root.start)?;
            if call.is_some() {
                return self
                    .flow
                    .python_classes
                    .get(&binding)?
                    .methods
                    .get("__init__")
                    .copied();
            }
            if self.flow.python_receivers.contains_key(&binding) {
                return self.symbols[binding].parent;
            }
            span = self.symbols[binding].initializer.as_ref()?;
        }
        None
    }

    /// Wait for all method tables before assigning a field to a class. A
    /// constructor reused by another class has no unique receiver. Keep only
    /// direct, unconditional writes with no other assignment in any method,
    /// including writes in branches and compound assignments.
    pub fn index_subclass_fields(&mut self, program: &Program) {
        if self.flow.python_classes.is_empty() {
            return;
        }
        let mut writes = HashMap::<usize, HashMap<String, Option<usize>>>::new();
        for &token in &self.writes {
            if let Some(method) = self
                .receivers
                .get(&token)
                .and_then(|s| self.field_writer(s))
            {
                writes
                    .entry(method)
                    .or_default()
                    .entry(self.token(token).to_owned())
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(token));
            }
        }
        if writes.is_empty() {
            return;
        }
        let mut fields = Vec::new();
        for stmt in u_syntax::statements(program) {
            let Stmt::Def {
                body,
                span,
                params,
                decorators,
                ..
            } = stmt
            else {
                continue;
            };
            let Some(receiver) = params
                .first()
                .and_then(|p| self.local(&p.name, body.span.start))
            else {
                continue;
            };
            let Some(&Some(owner)) = self.flow.python_receivers.get(&receiver) else {
                continue;
            };
            let class = &self.flow.python_classes[&owner];
            let Some(&init) = class.methods.get("__init__") else {
                continue;
            };
            if !class.complete
                || self.symbols[init].range != *span
                || !decorators.is_empty()
                || self.flow.writes.contains_key(&receiver)
            {
                continue;
            }
            let items = match &body.kind {
                ExprKind::Block(items) => items.as_slice(),
                _ => &[],
            };
            // A return inside an earlier branch could bypass a later field.
            // Only direct statements (or a single expression body) qualify.
            let end = self.tokens[self.first(body.span.start)..]
                .iter()
                .take_while(|t| t.span.start < body.span.end)
                .find(|t| t.text == "return")
                .map_or(body.span.end, |t| t.span.start);
            let expressions = items.iter().filter_map(|item| match item {
                Stmt::Expr(expr) => Some(expr),
                _ => None,
            });
            for expr in std::iter::once(body).chain(expressions) {
                let ExprKind::Assign { target, value } = &expr.kind else {
                    continue;
                };
                let ExprKind::Member {
                    target: root, name, ..
                } = &target.kind
                else {
                    continue;
                };
                let Some(token) = self.before(target.span.end) else {
                    continue;
                };
                if expr.span.end <= end
                    && matches!(&root.kind, ExprKind::Name(n) if self.local(n, root.span.start) == Some(receiver))
                    && !class.methods.contains_key(name)
                    && writes.get(&init).and_then(|set| set.get(name)) == Some(&Some(token))
                    && !class.methods.values().any(|&method| {
                        method != init
                            && writes
                                .get(&method)
                                .is_some_and(|set| set.contains_key(name))
                    })
                {
                    fields.push((owner, init, token, expr.span.clone(), value.span.clone()));
                }
            }
        }
        for (owner, init, token, range, initializer) in fields {
            let field = self.symbols.len();
            let name = self.token(token).to_owned();
            self.flow
                .python_classes
                .get_mut(&owner)
                .unwrap()
                .fields
                .insert(name.clone(), field);
            self.flow.python_fields.insert(field, owner);
            // A dotted assignment is an instance member, never an ordinary
            // lexical binding. Resolve even its declaration via the receiver,
            // so a local python.u shadow cannot manufacture a field.
            self.symbols.push(Symbol {
                name: name.clone(),
                kind: Kind::Field,
                selection: self.tokens[token].span.clone(),
                range,
                scope: self.symbols[init].range.clone(),
                element_scope: None,
                parent: Some(init),
                owner: Some(self.symbols[owner].name.clone()),
                public: false,
                signature: name,
                params: vec![],
                documentation: String::new(),
                ty: None,
                initializer: Some(initializer),
            });
        }
    }
}

impl Server {
    pub fn python_class(&self, id: &Id) -> Option<&Subclass> {
        let class = self
            .documents
            .get(&id.0)?
            .index()
            .flow
            .python_classes
            .get(&id.1)?;
        // A local python.u or interface takes precedence over the bridge.
        let binding = self.binding(&Id(id.0.clone(), class.bridge))?;
        let target = self.import_target(&id.0, binding)?;
        (target.uri == "u://stdlib/python/python.ui").then_some(class)
    }

    pub fn python_base(&self, id: &Id) -> Option<Id> {
        let (binding, member) = self.python_class(id)?.base.as_ref()?;
        let root = self.target(Id(id.0.clone(), *binding));
        let parent = if let Some(name) = member {
            self.export(&self.module_of(&root)?, name)?
        } else {
            root
        };
        (self.symbol(&parent).kind == Kind::Class).then_some(parent)
    }

    pub fn python_method(&self, owner: &Id, name: &str) -> Option<Id> {
        let method = self.python_class(owner)?.methods.get(name)?;
        Some(Id(owner.0.clone(), *method))
    }

    /// An inspected Python base may transparently forward __call__ to an
    /// override. Prefer the actual U callback for signature and result hints.
    /// It has no foreign signature contract for Python call diagnostics.
    pub fn python_call(&self, owner: &Id) -> Option<Id> {
        let call = self.member(owner, "__call__")?;
        if let Some(class) = self.python_class(owner) {
            if !class.complete {
                return None;
            }
            if let Some(delegate) = self.documents[&call.0]
                .index()
                .flow
                .python_delegates
                .get(&call.1)
                && let Some(&method) = class.methods.get(delegate)
            {
                return Some(Id(owner.0.clone(), method));
            }
        }
        Some(call)
    }

    pub fn active_field(&self, uri: &str, index: &Index, field: usize) -> bool {
        index
            .flow
            .python_fields
            .get(&field)
            .is_none_or(|&owner| self.python_class(&Id(uri.into(), owner)).is_some())
    }

    pub fn binds_receiver(&self, owner: &Id, method: &Id) -> bool {
        owner.0 == method.0
            && self
                .python_class(owner)
                .is_some_and(|class| class.methods.values().any(|&i| i == method.1))
    }
}
