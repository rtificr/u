//! Statements, lexical scopes and per-function exit checking.
use super::*;
use u_syntax::{Decorator, Expr, ExprKind, Param, Stmt};

impl Checker<'_> {
    pub(super) fn items(&mut self, items: &[Stmt]) -> Binding {
        self.items_expected(items, None)
    }

    pub(super) fn items_expected(&mut self, items: &[Stmt], expected: Option<&Type>) -> Binding {
        let mut result = Binding::new(Type::Unit);
        for (index, item) in items.iter().enumerate() {
            if result.ty == Type::Never
                && !matches!(self.returns.last(), None | Some(Returns::Generator(_)))
            {
                // Keep checking unreachable declarations and expressions for
                // the editor without adding dead exits to a lambda's result.
                // Generators still check every yield against their declaration.
                self.returns.push(Returns::Lambda {
                    hint: None,
                    inferred: Type::Never,
                });
                self.statement(item);
                self.returns.pop();
            } else {
                let next = match item {
                    Stmt::Expr(expr) if index + 1 == items.len() => {
                        self.expression_expected(expr, expected)
                    }
                    _ => self.statement(item),
                };
                if result.ty != Type::Never {
                    result = next;
                }
            }
        }
        result.with_const(true)
    }

    fn statement(&mut self, stmt: &Stmt) -> Binding {
        match stmt {
            Stmt::Expr(expr) => return self.expression(expr),
            Stmt::Return { value, span } => {
                let binding = value.as_ref().map_or_else(
                    || Binding::new(Type::Unit),
                    |v| {
                        let expected = self
                            .returns
                            .last()
                            .and_then(Returns::hint)
                            .filter(|ty| {
                                matches!(
                                    ty,
                                    Type::Function { .. }
                                        | Type::Tuple(_)
                                        | Type::Array(_)
                                        | Type::Iterator(_)
                                        | Type::Dict(..)
                                )
                            })
                            .cloned();
                        self.expression_expected(v, expected.as_ref())
                    },
                );
                let Some(frame) = self.returns.last_mut() else {
                    if !self.generator_error_sites.contains(span) {
                        self.error(span, "return used outside a function or lambda");
                    }
                    return Binding::new(Type::Never);
                };
                match frame {
                    Returns::Declared(expected) => {
                        let expected = expected.clone();
                        self.ascribe(expected, binding, value.as_ref().map_or(span, |v| &v.span));
                    }
                    Returns::Lambda { inferred, .. } => {
                        *inferred =
                            std::mem::replace(inferred, Type::Never).join(binding.into_storage());
                    }
                    // The structural validator rejects non-bare returns.
                    Returns::Generator(_) => {}
                }
                return Binding::new(Type::Never);
            }
            Stmt::Yield {
                value,
                delegated,
                span,
            } => {
                return Binding::new(self.check_yield(value.as_ref(), *delegated, span));
            }
            Stmt::UnpackAssign { pattern, value, .. } => {
                if self.assign_pattern(pattern, value) == Type::Never {
                    return Binding::new(Type::Never);
                }
            }
            Stmt::Unpack {
                pattern,
                value,
                constant,
                ..
            } => {
                let part = self.pattern_value(value, None);
                let escapes = part.value.ty == Type::Never;
                self.bind_pattern(pattern, part.value, *constant, part.nested);
                if escapes {
                    return Binding::new(Type::Never);
                }
            }
            Stmt::Let {
                name,
                value,
                annotation,
                constant,
                lang,
                decorators,
                public,
                span,
            } => {
                self.publish(name, *public, span);
                if lang.is_some() {
                    self.error(span, "`@lang` is not available on bindings");
                }
                let ty = annotation.as_ref().map(|text| self.annotation(text, span));
                let expected = if decorators.is_empty() {
                    ty.as_ref()
                } else {
                    None
                };
                let value_binding = self.expression_expected(value, expected);
                let decorated = self.decorate(value_binding, decorators);
                let escapes = decorated.ty == Type::Never;
                let binding = if let Some(ty) = ty {
                    self.ascribe(ty, decorated, &value.span)
                } else {
                    decorated
                };
                self.bind(name, binding.with_const(*constant), span);
                if escapes {
                    return Binding::new(Type::Never);
                }
            }
            Stmt::Def {
                name,
                type_params,
                params,
                return_type,
                lang,
                decorators,
                public,
                body,
                span,
            } => {
                self.publish(name, *public, span);
                let policy = self.link_policy(stmt, None);
                let signature = self.signature(params, return_type, type_params, span, policy);
                if !self.available(name, span) {
                    return Binding::new(Type::Unit);
                }
                // Exactly the original signature is visible to a recursive body.
                self.local().values.insert(name.clone(), signature.clone());
                if lang.is_none() && !self.bootstrap {
                    self.function_body(&signature, params, body, None);
                    let decorated = self.decorate(signature, decorators);
                    self.local().values.insert(name.clone(), decorated);
                }
            }
            Stmt::Class { .. } => self.class(stmt),
            Stmt::Enum { .. } => self.enumeration(stmt),
            Stmt::Interface {
                name,
                type_params,
                methods,
                decorators,
                span,
                public,
            } => {
                self.reject_decorators(decorators);
                self.publish(name, *public, span);
                if let Some(id) = self.shape_id(name, Kind::Interface, type_params, span, false) {
                    self.scoped(|this| {
                        this.add_generics(type_params, span);
                        for method in methods {
                            let signature = this.interface_signature(method);
                            if this
                                .shape_mut(&id)
                                .methods
                                .insert(method.name.clone(), signature)
                                .is_some()
                            {
                                this.error(
                                    &method.span,
                                    format!("duplicate interface method `{}`", method.name),
                                );
                            }
                        }
                    });
                }
            }
            Stmt::Impl { .. } => self.implementation_block(stmt),
            Stmt::Use {
                tree,
                decorators,
                span,
            } => {
                self.reject_decorators(decorators);
                self.import_tree(tree, span);
            }
            Stmt::Mod {
                paths,
                decorators,
                span,
                public,
            } => {
                self.reject_decorators(decorators);
                self.module_declaration(paths, *public, span);
            }
            Stmt::ExternC {
                functions,
                decorators,
                ..
            } => {
                self.reject_decorators(decorators);
                for f in functions {
                    if let Err(message) = u_syntax::validate_c_signature(&f.params, &f.return_type)
                    {
                        self.error(&f.span, message);
                    }
                    let params = f
                        .param_names
                        .iter()
                        .zip(&f.params)
                        .map(|(name, ty)| (name.clone(), self.annotation(ty, &f.span)))
                        .collect();
                    let signature = Binding::function(
                        params,
                        self.annotation(&f.return_type, &f.span),
                        &[],
                        Policy::NativeC,
                    );
                    self.bind(&f.name, signature, &f.span);
                }
            }
        }
        Binding::new(Type::Unit)
    }

    fn check_yield(&mut self, value: Option<&Expr>, delegated: bool, span: &Span) -> Type {
        let expected = match self.returns.last() {
            Some(Returns::Generator(ty)) => ty.clone(),
            _ => {
                if !self.generator_error_sites.contains(span) {
                    self.error(span, "yield used outside a generator function");
                }
                Type::Any
            }
        };
        let Some(value) = value else {
            // The structural validator diagnoses a missing delegation source.
            if !delegated {
                self.require(&expected, &Type::Unit, span);
            }
            return Type::Unit;
        };
        if !delegated {
            let binding = self.expression_expected(value, Some(&expected));
            if binding.ty == Type::Never {
                return Type::Never;
            }
            self.ascribe(expected, binding, &value.span);
            return Type::Unit;
        }
        // Pass item context through branches, matches and blocks before
        // the shape of a delegated source is known. This is only a hint.
        // The actual source still uses the ordinary iteration protocol.
        let hint = Type::Iterator(Box::new(expected.clone()));
        if let ExprKind::Array(items) | ExprKind::Tuple(items) = &value.kind
            && !items.is_empty()
        {
            // Point to the failing slot before iteration joins element
            // types. Collection checking already projected callbacks.
            let mut slots = Vec::new();
            let literal = self.expression_parts(value, Some(&mut slots), Some(&hint));
            if literal.ty == Type::Never {
                return Type::Never;
            }
            for (item, slot) in items.iter().zip(slots) {
                self.require(&expected, &slot.value.ty, &item.span);
            }
        } else {
            let source = self.expression_expected(value, Some(&hint)).ty;
            if source == Type::Never {
                return Type::Never;
            }
            let item = self.iter_element(&source, &value.span);
            self.require(&expected, &item, &value.span);
        }
        Type::Unit
    }

    pub(super) fn reject_decorators(&mut self, decorators: &[Decorator]) {
        for d in decorators {
            self.error(&d.span, "decorators are not supported on this declaration");
            for arg in &d.arguments {
                self.expr(arg);
            }
        }
    }
    pub(super) fn link_policy(&mut self, stmt: &Stmt, owner: Option<&str>) -> Policy {
        let (lang, span) = match stmt {
            Stmt::Def {
                lang: Some(link),
                span,
                ..
            }
            | Stmt::Class {
                lang: Some(link),
                span,
                ..
            } => (link, span),
            _ => return Policy::Ordinary,
        };
        if let Err(message) = u_syntax::validate_lang_link(stmt, owner) {
            self.error(span, message);
            return Policy::Ordinary;
        }
        match lang.as_str() {
            "assert" => Policy::Assert,
            "print" => Policy::Print,
            "len" => Policy::Len,
            "convert.int" => Policy::Scalar(ScalarBuiltin::Int),
            "convert.float" => Policy::Scalar(ScalarBuiltin::Float),
            "convert.bool" => Policy::Scalar(ScalarBuiltin::Bool),
            "convert.str" => Policy::Scalar(ScalarBuiltin::Str),
            "abs" => Policy::Scalar(ScalarBuiltin::Abs),
            "range" => Policy::Range,
            "array.insert"
            | "array.remove"
            | "array.removeOption"
            | "array.remove_at"
            | "array.remove_at_option"
            | "array.get_option" => Policy::ArrayIndex,
            "array.sort" | "array.as_sorted" | "array.to_sorted" | "array.is_sorted" => {
                Policy::ArraySort
            }
            "dict.get" => Policy::DictGet,
            "dict.setdefault" | "dict.get_or_insert" | "dict.get_or" => Policy::DictFallback,
            "dict.update" => Policy::DictUpdate,
            "str.split" => Policy::StrSplit,
            "array.extend" | "str.join" => Policy::IterableMethod,
            "collect" => Policy::Iteration,
            "iter" => Policy::Iter,
            "next" => Policy::Next,
            "map" => Policy::Map,
            "filter" => Policy::Filter,
            "batched" => Policy::Batched,
            "zip" => Policy::Zip,
            "sorted" => Policy::Sorted,
            "reversed" => Policy::Reversed,
            "sum" => Policy::Sum,
            "min" | "max" => Policy::Extremum,
            "any_of" | "all_of" => Policy::Predicate,
            "enumerate" => Policy::Enumerate,
            _ => Policy::Positional,
        }
    }

    pub(super) fn function_body(
        &mut self,
        signature: &Binding,
        formals: &[Param],
        body: &Expr,
        receiver: Option<&str>,
    ) {
        let Type::Function { params, result } = &signature.ty else {
            return;
        };
        self.invocation_scope(|this| {
            this.add_generics(&signature.parameters, &body.span);
            if let Some(id) = receiver {
                this.add_receiver(id, &body.span);
            }
            for ((name, ty), param) in params.iter().zip(formals) {
                if receiver.is_some() && matches!(name.as_str(), "self" | "super") {
                    this.error(
                        &param.span,
                        "method parameters cannot replace self or super",
                    );
                    continue;
                }
                // Defaults execute per call, in declaration order, before
                // the corresponding formal is bound in this frame.
                if let Some(default) = &param.default {
                    let actual = this.expression_expected(default, Some(ty));
                    this.ascribe(ty.clone(), actual, &default.span);
                }
                // At the call site a variadic annotation describes each
                // argument. Subsequent defaults and the body see a collection.
                let local = match param.kind {
                    ParameterKind::VarPositional => Type::Array(Box::new(ty.clone())),
                    ParameterKind::VarKeyword => {
                        Type::Dict(Box::new(Type::Str), Box::new(ty.clone()))
                    }
                    _ => ty.clone(),
                };
                this.bind(name, Binding::new(local).with_const(false), &param.span);
            }
            if matches!(body.kind, ExprKind::GeneratorBody(_)) {
                // The ordinary expression walk still checks all operands.
                // Suppress its fallback diagnostics only at transfer sites
                // already explained by the structural validator.
                let enclosing = std::mem::take(&mut this.generator_error_sites);
                for (span, message) in u_syntax::generator_body_errors(body)
                    .take(MAX_ERRORS.saturating_sub(this.errors.len()))
                {
                    this.error(&span, message);
                    this.generator_error_sites.push(span);
                }
                let element = match result.as_ref() {
                    Type::Iterator(element) => *element.clone(),
                    _ => {
                        this.error(
                            &body.span,
                            "generator functions must declare an Iterator<T> result",
                        );
                        Type::Any
                    }
                };
                this.returns.push(Returns::Generator(element));
                this.expr(body);
                this.generator_error_sites = enclosing;
                this.returns.pop();
                return;
            }
            this.returns.push(Returns::Declared(*result.clone()));
            let tail = this.expression_expected(body, Some(result));
            this.returns.pop();
            // A unit declaration discards its final expression. Explicit
            // returns still have to satisfy the declared return type.
            if **result != Type::Unit {
                this.ascribe(*result.clone(), tail, &body.span);
            }
        });
    }

    pub(super) fn lambda(
        &mut self,
        params: &[Param],
        body: &Expr,
        expected: Option<&Type>,
    ) -> Type {
        let (inputs, hint) = match expected.and_then(Type::function_shape) {
            Some(Type::Function {
                params: inputs,
                result,
            }) if inputs.len() == params.len() => (inputs.as_slice(), Some(result.as_ref())),
            _ => (&[][..], None),
        };
        self.invocation_scope(|this| {
            let params = params
                .iter()
                .enumerate()
                .map(|(index, param)| {
                    let ty = if param.annotation.is_empty() {
                        let ty = inputs.get(index).map_or(Type::Any, |(_, ty)| ty.clone());
                        if !this.bootstrap {
                            this.expr_types.push((param.span.clone(), ty.public()));
                        }
                        ty
                    } else {
                        this.annotation(&param.annotation, &param.span)
                    };
                    this.bind(
                        &param.name,
                        Binding::new(ty.clone()).with_const(false),
                        &param.span,
                    );
                    (param.name.clone(), ty)
                })
                .collect();
            this.returns.push(Returns::Lambda {
                hint: hint.cloned(),
                inferred: Type::Never,
            });
            let tail = this.expression_expected(body, hint).into_storage();
            let Some(Returns::Lambda { inferred, .. }) = this.returns.pop() else {
                unreachable!("lambda return frame");
            };
            Type::Function {
                params,
                result: Box::new(inferred.join(tail)),
            }
        })
    }
}
