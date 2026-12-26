//! Resolve each spanned annotation against its lexical binders and imports.
use super::*;
use u_syntax::{InterfaceMethod, Param};

fn builtin_arity(name: &str) -> Option<usize> {
    match name {
        "int" | "float" | "str" | "bool" | "any" => Some(0),
        "Array" | "Iterator" => Some(1),
        "Dict" | "dict" => Some(2),
        _ => None,
    }
}

/// Whether a class in user source or a generated host interface would
/// collide with a built-in annotation. Ordinary prelude names can be shadowed.
pub fn reserved_class_name(name: &str) -> bool {
    builtin_arity(name).is_some()
}

impl Checker<'_> {
    pub(super) fn type_id(&self, name: &str) -> Option<String> {
        if let Some((prefix, last)) = name.rsplit_once('.') {
            return self.module_at(prefix)?.0.scope.types.get(last).cloned();
        }
        for scope in self.scopes.iter().rev() {
            if let Some(id) = scope.types.get(name) {
                return Some(id.clone());
            }
            if let Some(id) = scope.foreign_types.get(name) {
                return id.clone();
            }
        }
        None
    }

    /// Dynamic imports are value bindings, so a nearer ordinary binding
    /// shadows the import. Never infer an import from an arbitrary 'any' or
    /// from the mere presence of a matching name in the module graph.
    fn annotation_id(&mut self, name: &str) -> Option<String> {
        let root = name.split('.').next()?;
        let scope = self.scopes.iter().rev().find(|scope| {
            scope.values.contains_key(root)
                || scope.types.contains_key(root)
                || scope.generics.contains(root)
                || (root == name && scope.foreign_types.contains_key(root))
        });
        let Some(path) = scope.and_then(|s| s.dynamic_imports.get(root)) else {
            return self.type_id(name);
        };
        // A bare import of a package alone is not a type. Explicit members
        // (including grouped imports) already have a qualified source path.
        let path = format!("{path}{}", &name[root.len()..]);
        let (parent, member) = path.rsplit_once('.')?;
        if let Some(module) = self.modules.get(parent) {
            return module.0.scope.types.get(member).cloned();
        }
        // A dynamic root can lead to a known submodule. Never invent a type
        // for that module or bypass its closed exports through a deeper path.
        if self.modules.contains_key(&path)
            || path
                .match_indices('.')
                .any(|(i, _)| self.modules.contains_key(&path[..i]))
        {
            return None;
        }
        self.shapes.entry(path.clone()).or_insert_with(|| {
            let mut shape = Shape::new(Kind::OpaqueHost, &[]);
            shape.foreign = true;
            Arc::new(shape)
        });
        Some(path)
    }

    pub(super) fn annotation(&mut self, text: &str, site: &Span) -> Type {
        if text == "()" {
            return Type::Unit;
        }
        // A repeated annotation in a single declaration has a distinct site
        // for every occurrence. Consume its source tree exactly once.
        let tree = self.annotations.get_mut(text).and_then(|trees| {
            let start = *trees.range(site.start..).next()?.0;
            trees.remove(&start)
        });
        if let Some(tree) = tree {
            return model::from_tree(tree, &mut |expr, name, args| {
                self.resolve_name(name, args, &expr.span)
            });
        }
        // Hosts may construct ASTs directly. Parsed source uses the stored
        // tree above, including its nested spans, without reparsing strings.
        match u_syntax::parse_type_expr(text) {
            Ok(tree) => model::from_tree(&tree, &mut |_, name, args| {
                self.resolve_name(name, args, site)
            }),
            Err(_) => {
                self.error(site, format!("invalid type annotation `{text}`"));
                Type::Any
            }
        }
    }

    fn resolve_name(&mut self, name: &str, args: Vec<Type>, span: &Span) -> Type {
        if self.scopes.iter().rev().any(|s| s.generics.contains(name)) {
            if !args.is_empty() {
                self.error(
                    span,
                    format!("type parameter `{name}` does not take type arguments"),
                );
            }
            return Type::Generic(name.into());
        }
        let (id, arity, erase) = match builtin_arity(name) {
            Some(count) => (name.to_owned(), count, false),
            None => {
                if let Some(id) = self.annotation_id(name)
                    && let Some(shape) = self.shapes.get(&id)
                {
                    if shape.kind == Kind::OpaqueHost && !args.is_empty() {
                        self.error(
                            span,
                            format!(
                                "type arguments for host type `{name}` require a `.ui` declaration"
                            ),
                        );
                        return Type::Any;
                    }
                    let erase = matches!(shape.kind, Kind::Enum | Kind::Class);
                    (id, shape.generics.len(), erase)
                } else if self.bootstrap && matches!(name, "Option" | "Result") {
                    (name.to_owned(), if name == "Result" { 2 } else { 1 }, true)
                } else {
                    if self
                        .scopes
                        .iter()
                        .any(|s| s.foreign_types.get(name) == Some(&None))
                    {
                        self.error(
                            span,
                            format!("ambiguous foreign type `{name}`, qualify it with its module"),
                        );
                    } else {
                        self.error(span,format!("unknown type `{name}`, types and generic parameters must be declared before use"));
                    }
                    return Type::Any;
                }
            }
        };
        if args.len() != arity && !(args.is_empty() && erase) {
            self.error(
                span,
                format!(
                    "type `{name}` expects {arity} type arguments, found {}",
                    args.len()
                ),
            );
            return Type::Any;
        }
        if matches!(name, "dict" | "Dict") && !args[0].is_key() {
            self.error(span, "dictionary keys must be int, bool, or str");
        }
        Type::named(&id, args)
    }

    pub(super) fn add_generics(&mut self, parameters: &[String], span: &Span) {
        for name in parameters {
            if reserved_class_name(name) || self.scopes.iter().any(|s| s.generics.contains(name)) {
                self.error(
                    span,
                    format!("duplicate or reserved type parameter `{name}`"),
                );
            } else {
                self.local().generics.insert(name.clone());
            }
        }
    }
    pub(super) fn shape_id(
        &mut self,
        name: &str,
        kind: Kind,
        params: &[String],
        span: &Span,
        intrinsic: bool,
    ) -> Option<String> {
        let builtin = reserved_class_name(name);
        // The core prelude installs conversion functions in the value
        // namespace before the corresponding primitive type declarations.
        // Neither a second type nor a user declaration gets this exception.
        let paired = self.bootstrap
            && intrinsic
            && builtin
            && !self.local().types.contains_key(name)
            && self
                .local()
                .values
                .get(name)
                .is_some_and(|value| matches!(value.policy, Policy::Scalar(_)));
        if !paired && !self.available(name, span) {
            return None;
        }
        if builtin && !intrinsic && !(name == "Iterator" && kind == Kind::Interface) {
            self.error(span, format!("`{name}` is a reserved type name"));
            return None;
        }
        let id = if self.bootstrap || builtin {
            name.into()
        } else {
            format!("{name}#{}:{}", self.name, span.start)
        };
        let mut shape = Shape::new(kind, params);
        shape.intrinsic = intrinsic;
        self.shapes.insert(id.clone(), Arc::new(shape));
        let scope = self.local();
        scope.types.insert(name.into(), id.clone());
        scope.declared_types.insert(id.clone());
        if kind != Kind::Interface && !intrinsic {
            scope
                .values
                .insert(name.into(), Binding::new(Type::Object(id.clone())));
        }
        Some(id)
    }
    pub(super) fn shape_mut(&mut self, id: &str) -> &mut Shape {
        Arc::make_mut(self.shapes.get_mut(id).expect("registered nominal type"))
    }
    pub(super) fn instance(&self, id: &str) -> Type {
        Type::named(
            id,
            self.shapes[id]
                .generics
                .iter()
                .cloned()
                .map(Type::Generic)
                .collect(),
        )
    }

    pub(super) fn signature(
        &mut self,
        params: &[Param],
        result: &str,
        parameters: &[String],
        span: &Span,
        policy: Policy,
    ) -> Binding {
        self.scoped(|this| {
            this.add_generics(parameters, span);
            let inputs = params
                .iter()
                .map(|p| (p.name.clone(), this.annotation(&p.annotation, &p.span)))
                .collect();
            let mut binding =
                Binding::function(inputs, this.annotation(result, span), parameters, policy);
            if policy == Policy::Print
                && let Type::Function { params, .. } = &mut binding.ty
            {
                // The linked parameter supplies the element type. Ordinary
                // variadic matching also handles positional fn projections.
                params[0].0 = "values".into();
                params.extend([
                    ("sep".into(), Type::Str),
                    ("end".into(), Type::Str),
                    ("flush".into(), Type::Bool),
                ]);
                let keyword = ParameterSpec {
                    kind: ParameterKind::KeywordOnly,
                    optional: true,
                };
                binding.param_specs = vec![
                    ParameterSpec {
                        kind: ParameterKind::VarPositional,
                        optional: false,
                    },
                    keyword,
                    keyword,
                    keyword,
                ];
            } else if policy == Policy::StrSplit
                && let Type::Function { params, .. } = &mut binding.ty
            {
                params[0].1 = Type::Str.join(Type::Unit);
                params.push(("maxsplit".into(), Type::Int));
                binding.param_specs = vec![
                    ParameterSpec {
                        optional: true,
                        ..ParameterSpec::default()
                    };
                    2
                ];
            } else if policy.stream() {
                binding = Binding::stream_signature(policy);
            } else if policy == Policy::Zip {
                binding = Binding::zip_signature();
            } else if policy == Policy::Batched
                && let Type::Function { params, .. } = &mut binding.ty
            {
                params.push(("strict".into(), Type::Bool));
                binding.param_specs = vec![
                    ParameterSpec::default(),
                    ParameterSpec::default(),
                    ParameterSpec {
                        kind: ParameterKind::KeywordOnly,
                        optional: true,
                    },
                ];
            } else if policy == Policy::Sorted {
                binding.sort_keywords(Type::Generic(parameters[0].clone()));
            } else if matches!(policy, Policy::Enumerate | Policy::Sum)
                && let Type::Function { params, .. } = &mut binding.ty
            {
                params.truncate(1);
                let start = if policy == Policy::Sum {
                    Type::Any
                } else {
                    Type::Int
                };
                params.push(("start".into(), start));
                binding.param_specs = vec![
                    ParameterSpec {
                        kind: ParameterKind::PositionalOnly,
                        optional: false,
                    },
                    ParameterSpec {
                        optional: true,
                        ..ParameterSpec::default()
                    },
                ];
            } else if params.iter().any(|p| p.spec() != ParameterSpec::default()) {
                // Use the same canonical representation as a paired .ui
                // signature. An all-ordinary parameter list needs no specs.
                binding.param_specs = params.iter().map(Param::spec).collect();
            }
            binding
        })
    }
    pub(super) fn interface_signature(&mut self, method: &InterfaceMethod) -> Binding {
        self.scoped(|this| {
            this.add_generics(&method.type_params, &method.span);
            let params = method
                .params
                .iter()
                .map(|(n, t)| (n.clone(), this.annotation(t, &method.span)))
                .collect();
            let mut binding = Binding::function(
                params,
                this.annotation(&method.return_type, &method.span),
                &method.type_params,
                Policy::Ordinary,
            );
            if method
                .param_specs
                .iter()
                .any(|s| *s != ParameterSpec::default())
            {
                binding.param_specs = method.param_specs.clone();
            }
            binding
        })
    }
}
