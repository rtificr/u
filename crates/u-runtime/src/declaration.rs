//! Lexical definitions. A function captures the cells visible at its own
//! declaration, including a private recursive binding. Later shadowing never
//! changes the cells already captured.
use super::*;
use u_syntax::{EnumDiscriminant, EnumVariantKind};

fn discriminator(value: &EnumDiscriminant) -> Value {
    match value {
        EnumDiscriminant::Int(i) => Value::Int(*i),
        EnumDiscriminant::Float(f) => Value::Float(*f),
        EnumDiscriminant::Bool(b) => Value::Bool(*b),
        EnumDiscriminant::Str(s) => Value::Str(s.clone()),
    }
}

impl Frame {
    pub(super) fn public(&self, public: bool, span: &Span) -> Outcome<()> {
        if public && !self.top_level {
            return Err(self
                .source
                .error(span, "public declarations must be at module scope"));
        }
        Ok(())
    }
    pub(super) fn ensure_new(&self, name: &str, span: &Span) -> Outcome<()> {
        if self.env.0.borrow().bindings.contains_key(name) {
            return Err(self
                .source
                .error(span, format!("duplicate binding `{name}`")));
        }
        Ok(())
    }
    fn publish(&self, name: &str, value: Value, span: &Span, public: bool) -> Outcome<()> {
        self.source
            .at(span, self.env.define(name, value, true, None))?;
        self.export(public, name);
        Ok(())
    }
    fn undecorated(&self, decorators: &[Decorator]) -> Outcome<()> {
        if let Some(first) = decorators.first() {
            return Err(self
                .source
                .error(&first.span, "decorator is not supported here"));
        }
        Ok(())
    }
}

impl Function {
    pub(super) fn accepts_enum_receiver(&self, owner: &EnumType) -> bool {
        self.specs.first().is_some_and(|spec| {
            matches!(
                spec.kind,
                u_syntax::ParameterKind::PositionalOnly
                    | u_syntax::ParameterKind::PositionalOrNamed
            )
        }) && matches!(
            self.params.first(),
            Some((_, Type::Named(name) | Type::Applied(name, _))) if *name == owner.name
        )
    }

    fn define(
        name: &str,
        params: &[Param],
        result: Option<&str>,
        body: &Expr,
        generics: &[String],
        frame: &Frame,
        method: bool,
    ) -> Outcome<Self> {
        let mut names = HashSet::new();
        let mut typed = Vec::with_capacity(params.len());
        for param in params {
            if !names.insert(&param.name) {
                return Err(frame
                    .source
                    .error(&param.span, format!("duplicate parameter `{}`", param.name)));
            }
            if method && matches!(param.name.as_str(), "self" | "super") {
                return Err(frame.source.error(
                    &param.span,
                    "method parameters cannot replace self or super",
                ));
            }
            typed.push((
                param.name.clone(),
                annotation(param.annotation_or_any(), generics),
            ));
        }
        let result = result.map(|t| annotation(t, generics));
        let body = generator::Body::prepare(
            body,
            result.as_ref(),
            method && name == "init",
            &frame.source,
        )?;
        Ok(Self {
            name: name.into(),
            params: typed,
            leaf: Default::default(),
            specs: params.iter().map(Param::spec).collect(),
            defaults: params.iter().map(|p| p.default.clone()).collect(),
            parameters: generics.to_vec(),
            result,
            body,
            source: frame.source.clone(),
            env: frame.env.clone(),
        })
    }
    fn method(
        item: &Stmt,
        generics: &[String],
        frame: &Frame,
        instance: bool,
    ) -> Outcome<Rc<Self>> {
        let Stmt::Def {
            name,
            params,
            type_params,
            return_type,
            body,
            decorators,
            public,
            span,
            ..
        } = item
        else {
            return Err(frame.source.error(&(0..0), "expected a method definition"));
        };
        frame.undecorated(decorators)?;
        frame.public(*public, span)?;
        let all = generics
            .iter()
            .chain(type_params)
            .cloned()
            .collect::<Vec<_>>();
        Self::define(name, params, Some(return_type), body, &all, frame, instance).map(Rc::new)
    }
}

impl Session {
    pub(super) fn lambda(&self, params: &[Param], body: &Expr, frame: &Frame) -> Outcome<Value> {
        let capture = frame.capture();
        self.heap.track(&capture.env.0);
        let mut function = Function::define("<lambda>", params, None, body, &[], &capture, false)?;
        for (param, (_, ty)) in params.iter().zip(&mut function.params) {
            if param.annotation.is_empty()
                && let Some(inferred) = self.inferred_parameter(&capture.source, &param.span)
            {
                *ty = inferred;
            }
        }
        Ok(Value::Function(Rc::new(function)))
    }

    pub(super) fn items(&self, items: &[Stmt], frame: &Frame) -> Outcome<Value> {
        let mut value = Value::Unit;
        for item in items {
            value = self.statement(item, frame)?;
        }
        Ok(value)
    }
    fn decorators(&self, decorators: &[Decorator], frame: &Frame) -> Outcome<Vec<(Value, Span)>> {
        let mut values = Vec::new();
        for decorator in decorators {
            if decorator.name == "lang" {
                return Err(frame
                    .source
                    .error(&decorator.span, "reserved @lang declaration"));
            }
            let mut callable = self.eval(&decorator_marker(decorator), frame)?;
            if decorator.factory {
                let passing = Passing::for_call(&callable);
                let values = decorator
                    .arguments
                    .iter()
                    .map(|expr| {
                        passing.capture(self, self.raw(expr, frame)?, &frame.source, &expr.span)
                    })
                    .collect::<Outcome<Vec<_>>>()?;
                callable = self.call_for(
                    callable,
                    CallArgs::positional(values),
                    &frame.source,
                    &decorator.span,
                    None,
                    call::ResultUse::Value,
                )?;
            }
            values.push((callable, decorator.span.clone()));
        }
        Ok(values)
    }
    fn decorate(
        &self,
        decorators: Vec<(Value, Span)>,
        mut value: Value,
        frame: &Frame,
    ) -> Outcome<Value> {
        for (callable, span) in decorators.into_iter().rev() {
            value = self.call(
                callable,
                CallArgs::positional([value]),
                &frame.source,
                &span,
                None,
            )?;
        }
        Ok(value)
    }
    pub(super) fn store(&self, stmt: &Stmt, frame: &Frame, value: Value) -> Outcome<()> {
        let Stmt::Let {
            name,
            annotation,
            constant,
            public,
            span,
            value: expr,
            decorators,
            ..
        } = stmt
        else {
            unreachable!("store requires a binding")
        };
        frame.public(*public, span)?;
        let ty = annotation
            .as_deref()
            .map(|t| Hint::resolve(u_types::parse_type(t), &frame.env))
            .or_else(|| {
                if decorators.is_empty() {
                    self.initializer_type(&frame.source, expr, &value)
                } else {
                    None
                }
            });
        let value = frame
            .source
            .at(&expr.span, self.narrow(ty.as_ref(), value))?;
        frame
            .source
            .at(span, frame.env.define(name, value, *constant, ty))?;
        frame.export(*public, name);
        Ok(())
    }
    pub(super) fn statement(&self, item: &Stmt, frame: &Frame) -> Outcome<Value> {
        let source = &frame.source;
        match item {
            Stmt::Expr(expr) => return self.eval(expr, frame),
            Stmt::Yield { span, .. } => {
                return Err(source.error(span, "yield outside a generator body"));
            }
            Stmt::UnpackAssign { pattern, value, .. } => {
                let input = self.eval(value, frame)?;
                self.assign_pattern(pattern, input, frame)?;
            }
            Stmt::Unpack {
                pattern,
                value,
                constant,
                ..
            } => {
                let input = self.eval(value, frame)?;
                self.bind_pattern(pattern, input, *constant, frame)?;
            }
            Stmt::Return { value, span } => {
                let value = match value {
                    Some(expr) => self.eval(expr, frame)?,
                    None => Value::Unit,
                };
                return Err(Signal::Return(value, span.clone()));
            }
            Stmt::Let {
                name,
                value,
                decorators,
                lang,
                public,
                span,
                ..
            } => {
                frame.public(*public, span)?;
                frame.ensure_new(name, span)?;
                if lang.is_some() {
                    source.at(span, u_syntax::validate_lang_link(item, None))?;
                }
                let decorators = self.decorators(decorators, frame)?;
                let value = self.eval(value, frame)?;
                self.store(item, frame, self.decorate(decorators, value, frame)?)?;
            }

            Stmt::Use {
                tree,
                decorators,
                span,
            } => {
                frame.undecorated(decorators)?;
                self.import(tree, frame, span)?;
            }
            Stmt::Mod { .. } => self.module_declaration(item, frame)?,
            Stmt::Def { .. }
            | Stmt::Class { .. }
            | Stmt::Enum { .. }
            | Stmt::Interface { .. }
            | Stmt::Impl { .. }
            | Stmt::ExternC { .. } => self.declare(item, frame)?,
        }
        Ok(Value::Unit)
    }
    fn module_declaration(&self, item: &Stmt, frame: &Frame) -> Outcome<()> {
        let source = &frame.source;
        match item {
            Stmt::Mod {
                paths,
                decorators,
                span,
                public,
            } => {
                frame.public(*public, span)?;
                frame.undecorated(decorators)?;
                for path in paths {
                    let name = path
                        .last()
                        .ok_or_else(|| source.error(span, "empty module path"))?;
                    frame.ensure_new(name, span)?;
                    let module = self.load(path, source, span)?.ok_or_else(|| {
                        source.error(span, format!("module `{}` not found", path.join(".")))
                    })?;
                    frame.publish(name, Value::Module(module), span, *public)?;
                }
            }

            _ => unreachable!("module declaration"),
        }
        Ok(())
    }
    fn declare(&self, item: &Stmt, frame: &Frame) -> Outcome<()> {
        let source = &frame.source;
        match item {
            Stmt::Def {
                name,
                type_params,
                params,
                return_type,
                body,
                lang,
                decorators,
                span,
                public,
            } => {
                frame.public(*public, span)?;
                frame.ensure_new(name, span)?;
                let value = if let Some(link) = lang {
                    source.at(span, u_syntax::validate_lang_link(item, None))?;
                    source.at(span, contract::intrinsic(link))?
                } else {
                    let decorators = self.decorators(decorators, frame)?;
                    let scope = frame.capture();
                    self.heap.track(&scope.env.0);
                    let function = Function::define(
                        name,
                        params,
                        Some(return_type),
                        body,
                        type_params,
                        &scope,
                        false,
                    )?;
                    let value = Value::Function(Rc::new(function));
                    scope.env.recursive(name, &value);
                    self.decorate(decorators, value, frame)?
                };
                frame.publish(name, value, span, *public)?;
            }
            Stmt::Class {
                lang: Some(_),
                span,
                ..
            } => source.at(span, u_syntax::validate_lang_link(item, None))?,
            Stmt::Class { .. } => self.class(item, frame)?,
            Stmt::Enum { .. } => self.enumeration(item, frame)?,
            Stmt::Interface {
                name,
                type_params,
                methods,
                decorators,
                span,
                public,
            } => {
                frame.public(*public, span)?;
                frame.undecorated(decorators)?;
                let mut names = HashSet::new();
                for method in methods {
                    if !names.insert(&method.name) {
                        return Err(source.error(&method.span, "duplicate interface method"));
                    }
                }
                let interface = Interface {
                    name: name.clone(),
                    type_params: type_params.clone(),
                    methods: methods.clone(),
                };
                frame.publish(name, Value::Interface(Rc::new(interface)), span, *public)?;
            }
            Stmt::Impl { .. } => self.implementation(item, frame)?,
            Stmt::ExternC {
                library,
                functions,
                decorators,
                span,
            } => {
                frame.undecorated(decorators)?;
                let loader = self
                    .config
                    .borrow()
                    .c
                    .clone()
                    .ok_or_else(|| source.error(span, "native C calls are disabled"))?;
                for function in functions {
                    let span = &function.span;
                    frame.ensure_new(&function.name, span)?;
                    source.at(
                        span,
                        u_syntax::validate_c_signature(&function.params, &function.return_type),
                    )?;
                    let value = source.at(
                        span,
                        loader(
                            library,
                            &function.symbol,
                            &function.params,
                            &function.return_type,
                        ),
                    )?;
                    frame.publish(&function.name, value, span, false)?;
                }
            }

            _ => unreachable!("declaration"),
        }
        Ok(())
    }

    fn class(&self, item: &Stmt, frame: &Frame) -> Outcome<()> {
        let Stmt::Class {
            name,
            superclass,
            type_params,
            body,
            decorators,
            span,
            public,
            ..
        } = item
        else {
            unreachable!()
        };
        let source = &frame.source;
        frame.public(*public, span)?;
        frame.ensure_new(name, span)?;
        let decorators = self.decorators(decorators, frame)?;
        let parent = if let Some(parent) = superclass {
            let Some(Value::Class(class)) = frame.env.get(parent) else {
                return Err(source.error(span, format!("unknown superclass `{parent}`")));
            };
            if class.conforms(name) {
                return Err(source.error(span, "inheritance cycle"));
            }
            Some(class)
        } else {
            None
        };
        let scope = frame.capture();
        self.heap.track(&scope.env.0);
        let mut fields = Vec::new();
        let mut methods = HashMap::new();
        let mut names = HashSet::new();
        for member in body {
            let (member_name, member_span) = match member {
                Stmt::Let { name, span, .. } | Stmt::Def { name, span, .. } => (name, span),
                _ => return Err(source.error(span, "class bodies contain fields and methods only")),
            };
            if !names.insert(member_name)
                || parent
                    .as_ref()
                    .is_some_and(|class| class.has_field(member_name))
            {
                return Err(source.error(
                    member_span,
                    format!("duplicate class member `{member_name}`"),
                ));
            }
            match member {
                Stmt::Let {
                    name,
                    value,
                    annotation: ty,
                    constant,
                    decorators,
                    public,
                    ..
                } => {
                    scope.undecorated(decorators)?;
                    scope.public(*public, member_span)?;
                    if parent
                        .as_ref()
                        .is_some_and(|class| class.lookup(name).is_some())
                    {
                        return Err(
                            source.error(member_span, "field conflicts with inherited method")
                        );
                    }
                    fields.push(Field {
                        name: name.clone(),
                        value: value.clone(),
                        constant: *constant,
                        annotation: ty.as_ref().map(|t| annotation(t, type_params)),
                    });
                }
                _ => {
                    let method = Function::method(member, type_params, &scope, true)?;
                    methods.insert(member_name.clone(), method);
                }
            }
        }
        let class = Rc::new(Class {
            host_id: Default::default(),
            name: name.clone(),
            parent,
            fields,
            methods: RefCell::new(methods),
            contracts: RefCell::default(),
            callable: Cell::new(false),
            source: source.clone(),
            env: scope.env.clone(),
            parameters: type_params.clone(),
            defining_scope: Rc::downgrade(&frame.env.0),
        });
        let value = Value::Class(class);
        scope.env.recursive(name, &value);
        frame.publish(
            name,
            self.decorate(decorators, value, frame)?,
            span,
            *public,
        )
    }

    fn enumeration(&self, item: &Stmt, frame: &Frame) -> Outcome<()> {
        let Stmt::Enum {
            name,
            type_params,
            discriminator_type,
            variants,
            methods,
            decorators,
            span,
            public,
        } = item
        else {
            unreachable!()
        };
        let s = &frame.source;
        frame.public(*public, span)?;
        frame.ensure_new(name, span)?;
        let decorators = self.decorators(decorators, frame)?;
        let scope = frame.capture();
        self.heap.track(&scope.env.0);
        let mut entries = IndexMap::new();
        let mut discriminators = Vec::new();
        for variant in variants {
            let tag = &variant.name;
            frame.ensure_new(tag, &variant.span)?;
            if tag == name || entries.contains_key(tag) {
                return Err(s.error(&variant.span, format!("duplicate variant `{tag}`")));
            }
            let disc = variant.discriminator.as_ref().map(discriminator);
            if disc.as_ref().map(Value::kind) != *discriminator_type {
                return Err(s.error(
                    &variant.span,
                    "enum discriminator does not match its declared type",
                ));
            }
            if let Some(value) = &variant.discriminator {
                if discriminators.contains(&value) {
                    return Err(s.error(&variant.span, "duplicate enum discriminator"));
                }
                discriminators.push(value);
            }
            let shape = match &variant.kind {
                EnumVariantKind::Unit => VariantConstructor::Unit,
                EnumVariantKind::Tuple(fields) => VariantConstructor::Tuple(
                    fields
                        .iter()
                        .map(|ty| annotation(ty, type_params))
                        .collect(),
                ),
                EnumVariantKind::Fields(fields) => {
                    let mut names = HashSet::new();
                    if fields.iter().any(|(n, _)| !names.insert(n)) {
                        return Err(s.error(&variant.span, "duplicate variant field"));
                    }
                    VariantConstructor::Fields(
                        fields
                            .iter()
                            .map(|(n, t)| (n.clone(), annotation(t, type_params)))
                            .collect(),
                    )
                }
            };
            entries.insert(tag.clone(), (shape, disc));
        }
        let mut functions = HashMap::new();
        for method in methods {
            let function = Function::method(method, type_params, &scope, false)?;
            if entries.contains_key(&function.name)
                || functions.insert(function.name.clone(), function).is_some()
            {
                return Err(s.error(span, "duplicate enum member"));
            }
        }
        let owner = Rc::new(EnumType {
            host_id: Default::default(),
            env: scope.env.clone(),
            name: name.clone(),
            type_params: type_params.clone(),
            variants: entries,
            methods: functions,
        });
        scope.env.recursive(name, &Value::Enum(owner.clone()));
        for tag in owner.variants.keys() {
            scope
                .env
                .recursive(tag, &owner.constructor(tag).expect("declared constructor"));
        }
        let value = self.decorate(decorators, Value::Enum(owner.clone()), frame)?;
        frame.publish(name, value, span, *public)?;
        for tag in owner.variants.keys() {
            let binding = scope.env.binding(tag).expect("declared constructor");
            s.at(span, frame.env.alias(tag, binding))?;
            frame.export(*public, tag);
        }
        Ok(())
    }

    fn implementation(&self, item: &Stmt, frame: &Frame) -> Outcome<()> {
        let Stmt::Impl {
            interface,
            interface_args,
            target,
            target_args,
            body,
            callable,
            decorators,
            span,
        } = item
        else {
            unreachable!()
        };
        let s = &frame.source;
        frame.undecorated(decorators)?;
        if !body.is_empty()
            && body
                .iter()
                .all(|m| matches!(m, Stmt::Def { lang: Some(_), .. }))
        {
            for member in body {
                s.at(span, u_syntax::validate_lang_link(member, Some(target)))?;
                if let Stmt::Def { name, .. } = member {
                    s.at(span, contract::operator(target, interface, name))?;
                }
            }
            return Ok(());
        }
        let Some(Value::Class(class)) = frame.env.get(target) else {
            return Err(s.error(span, format!("unknown implementation target `{target}`")));
        };
        if !class.defining_scope.ptr_eq(&Rc::downgrade(&frame.env.0)) {
            return Err(s.error(
                span,
                "implementations must be in the class's defining scope",
            ));
        }
        let declaration = if callable.is_some() {
            if class.is_callable() {
                return Err(s.error(span, "duplicate callable implementation"));
            }
            None
        } else {
            let Some(Value::Interface(required)) = frame.env.get(interface) else {
                return Err(s.error(span, format!("unknown interface `{interface}`")));
            };
            if class.implements_declaration(Rc::as_ptr(&required)) {
                return Err(s.error(span, format!("duplicate implementation of `{interface}`")));
            }
            Some(required)
        };
        if !target_args.is_empty() && target_args != &class.parameters {
            return Err(s.error(
                span,
                "implementation must cover the declared target type parameters",
            ));
        }
        let scope = frame.capture();
        self.heap.track(&scope.env.0);
        let mut methods = HashMap::new();
        if let Some(callable) = callable {
            let method = Function::define(
                "call",
                &callable.params,
                Some(&callable.return_type),
                &callable.body,
                &class.parameters,
                &scope,
                true,
            )?;
            methods.insert("call".into(), Rc::new(method));
        } else if let Some(required) = &declaration {
            if !interface_args.is_empty() && interface_args.len() != required.type_params.len() {
                return Err(s.error(span, "wrong number of interface type arguments"));
            }
            let mut bindings = required
                .type_params
                .iter()
                .cloned()
                .zip(
                    interface_args
                        .iter()
                        .map(|t| annotation(t, &class.parameters)),
                )
                .collect::<HashMap<_, _>>();
            for item in body {
                let method = Function::method(item, &class.parameters, &scope, true)?;
                let name = if matches!(self.prelude.get(interface), Some(Value::Interface(core)) if Rc::ptr_eq(&core, required))
                {
                    u_syntax::contracts::canonical_name(interface, &method.name)
                } else {
                    &method.name
                };
                let Some(expected) = required.methods.iter().find(|m| m.name == name) else {
                    return Err(s.error(
                        span,
                        format!("method `{}` is not declared by `{interface}`", method.name),
                    ));
                };
                let names = required
                    .type_params
                    .iter()
                    .chain(&expected.type_params)
                    .cloned()
                    .collect::<Vec<_>>();
                let valid = expected.params.len() == method.params.len()
                    && expected.params.iter().zip(&method.params).enumerate().all(
                        |(i, ((label, ty), (actual_name, actual)))| {
                            let required = expected.param_specs.get(i).copied().unwrap_or_default();
                            let provided = method.specs[i];
                            label == actual_name
                                && required.kind == provided.kind
                                && (!required.optional || provided.optional)
                                && compatible(&annotation(ty, &names), actual, &mut bindings)
                        },
                    )
                    && method.result.as_ref().is_some_and(|actual| {
                        compatible(
                            &annotation(&expected.return_type, &names),
                            actual,
                            &mut bindings,
                        )
                    });
                if !valid {
                    return Err(s.error(
                        method.body.span(),
                        format!("incompatible signature for `{interface}.{}`", method.name),
                    ));
                }
                if methods.insert(expected.name.clone(), method).is_some() {
                    return Err(s.error(span, "duplicate method implementation"));
                }
            }
            if methods.len() != required.methods.len() {
                return Err(s.error(span, format!("incomplete implementation of `{interface}`")));
            }
        }
        for name in methods.keys() {
            if class.lookup(name).is_some() || class.has_field(name) {
                return Err(s.error(
                    span,
                    format!("implementation conflicts with existing member `{name}`"),
                ));
            }
        }
        if let Some(required) = &declaration
            && matches!(self.prelude.get(interface), Some(Value::Interface(core)) if Rc::ptr_eq(&core, required))
        {
            for spec in &required.methods {
                if let Some(old) = u_syntax::contracts::legacy_operator(&spec.name)
                    && class.lookup(old).is_none()
                    && !class.has_field(old)
                    && let Some(method) = methods.get(&spec.name).cloned()
                {
                    methods.insert(old.into(), method);
                }
            }
        }
        class.methods.borrow_mut().extend(methods);
        if let Some(required) = declaration {
            class.contracts.borrow_mut().push(required);
        } else {
            class.callable.set(true);
        }
        Ok(())
    }
}

fn compatible(expected: &Type, actual: &Type, bindings: &mut HashMap<String, Type>) -> bool {
    match (expected, actual) {
        (Type::Generic(name), actual) => {
            bindings
                .entry(name.clone())
                .or_insert_with(|| actual.clone())
                == actual
        }
        (Type::Iterator(a), Type::Iterator(b))
        | (Type::Array(a), Type::Array(b))
        | (Type::Ref(a), Type::Ref(b)) => compatible(a, b, bindings),
        (Type::Dict(ak, av), Type::Dict(bk, bv)) => {
            compatible(ak, bk, bindings) && compatible(av, bv, bindings)
        }
        (Type::Applied(a, _), Type::Applied(b, _)) if a != b => false,
        (Type::Applied(_, a), Type::Applied(_, b)) | (Type::Tuple(a), Type::Tuple(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| compatible(a, b, bindings))
        }
        (
            Type::Function {
                params: a,
                result: ar,
            },
            Type::Function {
                params: b,
                result: br,
            },
        ) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((_, a), (_, b))| compatible(a, b, bindings))
                && compatible(ar, br, bindings)
        }
        _ => expected == actual,
    }
}
fn decorator_marker(decorator: &Decorator) -> Expr {
    let mut parts = decorator.name.split('.');
    let mut expression = Expr {
        kind: ExprKind::Name(parts.next().unwrap_or_default().into()),
        span: decorator.span.clone(),
    };
    for name in parts {
        expression = Expr {
            kind: ExprKind::Member {
                qualified: false,
                target: Box::new(expression),
                name: name.into(),
            },
            span: decorator.span.clone(),
        };
    }
    expression
}
