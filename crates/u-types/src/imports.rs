//! Graph and interface boundaries. Only explicitly imported names become
//! visible. An unknown foreign path remains dynamic, a known U path is closed.
use super::*;
use std::collections::BTreeSet;
use u_syntax::{InterfaceItem, InterfaceMethod, UseTree};

pub(super) fn interface_analysis(
    interface: &InterfaceProgram,
    name: String,
    text: String,
) -> Analysis {
    let mut checker = Checker::new(name, text, &interface.annotations, false);
    // Host declarations have no initialization order. A function can refer to
    // a class declared later in the same interface.
    for item in &interface.items {
        if let InterfaceItem::Class {
            name,
            type_params,
            span,
            ..
        } = item
            && let Some(id) = checker.shape_id(name, Kind::Class, type_params, span, false)
        {
            checker.shape_mut(&id).foreign = true;
        }
    }
    for item in &interface.items {
        match item {
            InterfaceItem::Value {
                name,
                type_name,
                span,
                constant,
            } => {
                let ty = checker.annotation(type_name, span);
                checker.bind(name, Binding::new(ty).with_const(*constant), span);
            }
            InterfaceItem::Function {
                name,
                type_params,
                params,
                param_specs,
                return_type,
                span,
            } => {
                let signature = checker.interface_signature(&InterfaceMethod {
                    name: name.clone(),
                    type_params: type_params.clone(),
                    params: params.clone(),
                    param_specs: param_specs.clone(),
                    return_type: return_type.clone(),
                    span: span.clone(),
                });
                checker.bind(name, signature, span);
            }
            InterfaceItem::Class {
                name,
                type_params,
                methods,
                fields,
                field_spans,
                span,
            } => {
                let Some(id) = checker.local().types.get(name).cloned() else {
                    continue;
                };
                checker.scoped(|this| {
                    this.add_generics(type_params, span);
                    for (index, (field, ty, constant)) in fields.iter().enumerate() {
                        let ty = this.annotation(ty, field_spans.get(index).unwrap_or(span));
                        this.shape_mut(&id)
                            .fields
                            .insert(field.clone(), Binding::new(ty).with_const(*constant));
                    }
                    for method in methods {
                        let signature = this.interface_signature(method);
                        this.shape_mut(&id)
                            .methods
                            .insert(method.name.clone(), signature);
                    }
                });
            }
        }
    }
    if interface.module == ["python"] {
        checker.install_module_aliases("python");
    }
    checker.finish(true)
}

impl ModuleExports {
    /// Locate a checked U superclass by its defining source and declaration
    /// offset, even when imported under another name. Keep nominal IDs
    /// internal and omit host classes and unresolved parent edges.
    pub fn class_parent_location(
        &self,
        source: &str,
        name: &str,
        start: usize,
    ) -> Option<(&str, usize)> {
        let id = format!("{name}#{source}:{start}");
        let parent = self.0.shapes.get(&id)?.parent.as_deref()?;
        let shape = self.0.shapes.get(parent)?;
        if shape.kind != Kind::Class || shape.foreign || shape.intrinsic {
            return None;
        }
        let (source, offset) = parent.split_once('#')?.1.rsplit_once(':')?;
        Some((source, offset.parse().ok()?))
    }

    /// An interface can document a subset of a U module. Every declared
    /// value, type and member must agree with the actual public declaration.
    pub fn validate_interface(&self, interface: &InterfaceProgram) -> Result<(), String> {
        self.validate_interface_spanned(interface)
            .map_err(|(_, message)| message)
    }

    /// Report the offending `.ui` declaration, field, method or annotation
    /// rather than the importing module or an unrelated source location.
    pub fn validate_interface_spanned(
        &self,
        interface: &InterfaceProgram,
    ) -> Result<(), (Span, String)> {
        let analysis = interface_analysis(interface, interface.module.join("."), String::new());
        if let Some(error) = analysis.errors.into_iter().next() {
            let start = error.span.offset();
            return Err((start..start + error.span.len(), error.message));
        }
        let promised = &analysis.exports.0;
        // Align local interface identities to the actual public declarations.
        // Stripping every owner would let a different module's same-named
        // class satisfy the contract.
        let identities = promised
            .scope
            .types
            .iter()
            .filter_map(|(name, id)| {
                self.0
                    .scope
                    .types
                    .get(name)
                    .map(|actual| (id.clone(), actual.clone()))
            })
            .collect::<HashMap<_, _>>();
        for item in &interface.items {
            let (name, span) = match item {
                InterfaceItem::Value { name, span, .. }
                | InterfaceItem::Function { name, span, .. }
                | InterfaceItem::Class { name, span, .. } => (name, span),
            };
            let actual = self
                .0
                .scope
                .values
                .get(name)
                .ok_or_else(|| (span.clone(), format!("module does not export `{name}`")))?;
            compare(name, &promised.scope.values[name], actual, &identities)
                .map_err(|message| (span.clone(), message))?;
            if let InterfaceItem::Class {
                fields,
                field_spans,
                methods,
                ..
            } = item
            {
                let id = &promised.scope.types[name];
                let expected = &promised.shapes[id];
                let Some((owner, shape)) = self
                    .0
                    .scope
                    .types
                    .get(name)
                    .and_then(|id| self.0.shapes.get(id).map(|shape| (id, shape)))
                else {
                    return Err((span.clone(), format!("`{name}` is not an exported type")));
                };
                if shape.kind != expected.kind || shape.generics != expected.generics {
                    return Err((
                        span.clone(),
                        format!("incompatible class declaration for `{name}`"),
                    ));
                }
                let mut members = fields
                    .iter()
                    .enumerate()
                    .map(|(index, (field, ..))| {
                        (
                            field_spans.get(index).unwrap_or(span),
                            field,
                            &expected.fields[field],
                        )
                    })
                    .chain(methods.iter().map(|method| {
                        (&method.span, &method.name, &expected.methods[&method.name])
                    }))
                    .collect::<Vec<_>>();
                members.sort_by_key(|(span, ..)| span.start);
                for (site, member, declared) in members {
                    let field = expected.fields.contains_key(member);
                    let actual = relations::lineage(&self.0.shapes, Some(owner))
                        .find_map(|(id, source)| {
                            let members = if field {
                                &source.fields
                            } else {
                                &source.methods
                            };
                            let actual = members.get(member)?;
                            Some(if id == owner {
                                actual.clone()
                            } else {
                                actual.instantiate(&source.subst(&Type::Any))
                            })
                        })
                        .ok_or_else(|| {
                            (
                                site.clone(),
                                format!("class `{name}` has no member `{member}`"),
                            )
                        })?;
                    compare(&format!("{name}.{member}"), declared, &actual, &identities)
                        .map_err(|message| (site.clone(), message))?;
                }
            }
        }
        Ok(())
    }
}

fn compare(
    name: &str,
    expected: &Binding,
    actual: &Binding,
    identities: &HashMap<String, String>,
) -> Result<(), String> {
    let declared = expected
        .ty
        .map_owners(&|id| identities.get(id).cloned().unwrap_or_else(|| id.into()));
    if expected.param_specs != actual.param_specs {
        return Err(format!(
            "interface for `{name}` has different parameter kinds or defaults from source"
        ));
    }
    if declared != actual.ty
        || expected.parameters != actual.parameters
        || expected.constant != actual.constant
    {
        let (declared, exported) = declared.distinguish(&actual.ty);
        return Err(format!(
            "interface for `{name}` declares {declared}, source exports {exported} (including mutability and parameter labels)"
        ));
    }
    Ok(())
}

impl Checker<'_> {
    pub(super) fn install_modules(
        &mut self,
        interfaces: &[InterfaceProgram],
        modules: &HashMap<String, ModuleExports>,
        report_interface_errors: bool,
    ) {
        for (path, module) in modules {
            self.modules.insert(path.clone(), module.clone());
            self.shapes.extend(module.0.shapes.clone());
        }
        let mut pending: Vec<_> = modules.values().cloned().collect();
        while let Some(module) = pending.pop() {
            for (id, child) in &module.0.children {
                if !self.modules.contains_key(id) {
                    self.modules.insert(id.clone(), child.clone());
                    pending.push(child.clone());
                }
            }
        }
        for interface in interfaces {
            let path = interface.module.join(".");
            if self.modules.contains_key(&path) {
                continue;
            }
            let analysis = interface_analysis(interface, format!("{path}.ui"), String::new());
            if report_interface_errors && let Some(error) = analysis.errors.first() {
                self.error(
                    &(0..0),
                    format!("invalid interface for `{path}`: {}", error.message),
                );
            }
            self.shapes.extend(analysis.exports.0.shapes.clone());
            self.modules.insert(path, analysis.exports);
        }
    }

    pub(super) fn module_at(&self, path: &str) -> Option<&ModuleExports> {
        let mut segments = path.split('.');
        let mut binding = self.value(segments.next()?)?;
        for segment in segments {
            let Type::Module(id) = &binding.ty else {
                return None;
            };
            binding = self.modules.get(id)?.0.scope.values.get(segment)?;
        }
        let Type::Module(id) = &binding.ty else {
            return None;
        };
        self.modules.get(id)
    }

    pub(super) fn module_member(&mut self, id: &str, member: &str, span: &Span) -> Binding {
        if let Some(binding) = self
            .modules
            .get(id)
            .and_then(|m| m.0.scope.values.get(member))
        {
            return binding.clone();
        }
        self.error(
            span,
            format!("module `{}` does not export `{member}`", source_name(id)),
        );
        Binding::new(Type::Any)
    }

    fn import_member(&mut self, module: &Module, name: &str, alias: &str, span: &Span) {
        self.foreign_type_aliases(module);
        let value = module.scope.values.get(name);
        let ty = module.scope.types.get(name);
        if value.is_none() && ty.is_none() {
            self.error(span, format!("module does not export `{name}`"));
            return;
        }
        if !self.available(alias, span) {
            return;
        }
        if let Some(binding) = value {
            self.local().values.insert(alias.into(), binding.clone());
        }
        if let Some(id) = ty {
            self.local().types.insert(alias.into(), id.clone());
        }
    }

    fn foreign_type_aliases(&mut self, module: &Module) {
        // Support unqualified names from one imported host interface. Two
        // different owners require qualification, never first-import wins.
        if module.foreign {
            for (name, owner) in &module.scope.types {
                self.local()
                    .foreign_types
                    .entry(name.clone())
                    .and_modify(|id| {
                        if id.as_ref() != Some(owner) {
                            *id = None;
                        }
                    })
                    .or_insert_with(|| Some(owner.clone()));
            }
        }
    }
    fn bind_module(&mut self, name: &str, path: &str, module: ModuleExports, span: &Span) {
        let id = format!("{path}#{}", self.name);
        self.bind(name, Binding::new(Type::Module(id.clone())), span);
        self.foreign_type_aliases(&module.0);
        self.modules.insert(id, module);
    }

    pub(super) fn module_declaration(&mut self, paths: &[Vec<String>], public: bool, span: &Span) {
        for path in paths {
            let Some(name) = path.last() else { continue };
            let path = path.join(".");
            if let Some(module) = self.modules.get(&path).filter(|m| !m.0.foreign).cloned() {
                self.bind_module(name, &path, module, span);
                self.publish(name, public, span);
            } else {
                self.error(span, format!("U module `{path}` was not found"));
            }
        }
    }

    pub(super) fn import_tree(&mut self, tree: &UseTree, span: &Span) {
        match tree {
            UseTree::Group { items, .. } => {
                for item in items {
                    self.import_tree(item, span);
                }
            }
            UseTree::Wildcard { path } => {
                let path = path.join(".");
                let Some(module) = self.modules.get(&path).cloned() else {
                    self.local().foreign_wildcard = true;
                    return;
                };
                for name in module
                    .0
                    .scope
                    .values
                    .keys()
                    .chain(module.0.scope.types.keys())
                    .collect::<BTreeSet<_>>()
                {
                    self.import_member(&module.0, name, name, span);
                }
            }
            UseTree::Path { path, alias } => {
                let Some((name, prefix)) = path.split_last() else {
                    return;
                };
                let local = alias.as_deref().unwrap_or(name);
                let exact = path.join(".");
                let parent = self.modules.get(&prefix.join(".")).cloned();
                if let Some(module) = parent.as_ref().filter(|m| !m.0.foreign) {
                    self.import_member(&module.0, name, local, span);
                } else if let Some(module) = self.modules.get(&exact).cloned() {
                    self.bind_module(local, &exact, module, span);
                } else if let Some(module) = parent {
                    self.import_member(&module.0, name, local, span);
                } else if self.available(local, span) {
                    let scope = self.local();
                    scope.values.insert(local.into(), Binding::new(Type::Any));
                    scope.dynamic_imports.insert(local.into(), exact);
                }
            }
        }
    }
}
