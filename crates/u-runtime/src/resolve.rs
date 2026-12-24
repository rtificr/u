//! Resolution and initialization of U and foreign modules. A checked graph
//! supplied by the project loader is authoritative. Standalone embedders may
//! instead resolve .u files relative to the declaration's defining source.
use super::*;
use module::Module;

impl Session {
    fn module_path(&self, path: &[String], source: &Source) -> Option<PathBuf> {
        let config = self.config.borrow();
        if let Some(paths) = &config.paths {
            return paths.get(&(source.path.clone(), path.to_vec())).cloned();
        }
        let parent = source.path.parent().unwrap_or_else(|| Path::new("."));
        let subdir = source
            .path
            .file_stem()
            .filter(|name| *name != "main")
            .map(|name| parent.join(name));
        let mut bases = subdir
            .into_iter()
            .chain(std::iter::once(parent.to_owned()))
            .chain(config.roots.iter().cloned());
        bases.find_map(|mut base| {
            for part in path {
                base.push(part);
            }
            base.set_extension("u");
            base.is_file().then(|| base.canonicalize().unwrap_or(base))
        })
    }

    pub(super) fn load(
        &self,
        path: &[String],
        source: &Source,
        span: &Span,
    ) -> Outcome<Option<Rc<RefCell<Module>>>> {
        let Some(file) = self.module_path(path, source) else {
            return Ok(None);
        };
        if let Some(module) = self.modules.borrow().get(&file) {
            return Ok(Some(module));
        }
        let _depth = source.at(span, self.reserve_depth(4))?;
        {
            let mut loading = self.loading.borrow_mut();
            if let Some(i) = loading.iter().position(|p| p == &file) {
                let cycle = loading[i..]
                    .iter()
                    .chain([&file])
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Err(source.error(span, format!("module import cycle: {cycle}")));
            }
            loading.push(file.clone());
        }
        let result = self.initialize(&file, source, span);
        self.loading.borrow_mut().pop();
        let module = result.map_err(|e| {
            e.via(
                source,
                span,
                format!("while importing `{}`", path.join(".")),
            )
        })?;
        self.modules.borrow_mut().insert(file, module.clone());
        Ok(Some(module))
    }
    fn initialize(
        &self,
        file: &Path,
        caller: &Source,
        span: &Span,
    ) -> Outcome<Rc<RefCell<Module>>> {
        let snapshot = self.config.borrow().sources.get(file).cloned();
        let (source, program) = if let Some(snapshot) = snapshot {
            snapshot
        } else {
            let name = file.display().to_string();
            let text = std::fs::read_to_string(file)
                .map_err(|e| caller.error(span, format!("cannot read {name}: {e}")))?;
            let program = u_syntax::parse(&name, &text).map_err(|e| {
                Signal::Error(Box::new(RuntimeError {
                    message: e.message,
                    stdout_error: None,
                    src: Arc::new(e.src),
                    span: e.span,
                    trace: vec![],
                }))
            })?;
            (Source::new(name, text), Rc::new(program))
        };
        self.execute_module(&program, source)
    }

    pub(super) fn execute_module(
        &self,
        program: &Program,
        source: Rc<Source>,
    ) -> Outcome<Rc<RefCell<Module>>> {
        let module = Rc::new(RefCell::new(Module::default()));
        self.heap.track(&module);
        let frame = Frame {
            env: Env::new(Some(self.prelude.clone())),
            source: source.clone(),
            exports: Some(module.clone()),
            top_level: true,
            caught: None,
        };
        self.execute(program, &frame)
            .map_err(|err| Signal::Error(Box::new(err.diagnose(&source))))?;
        Ok(module)
    }
    fn foreign_module(&self, name: &str, source: &Source) -> Result<Value, String> {
        if let Some(value) = self.foreign_modules.borrow().get(name) {
            return Ok(value.clone());
        }
        let loader = self
            .config
            .borrow()
            .foreign
            .clone()
            .ok_or_else(|| format!("module `{name}` not found"))?;
        let value = loader(name, &source.path)?;
        self.foreign_modules
            .borrow_mut()
            .insert(name.into(), value.clone());
        Ok(value)
    }
    pub(super) fn import(&self, tree: &UseTree, frame: &Frame, span: &Span) -> Outcome<()> {
        // Publish groups atomically to permit retry after a failed member.
        let imported = Env::new(None);
        let mut pending = vec![tree];
        while let Some(item) = pending.pop() {
            if let UseTree::Group { items, .. } = item {
                pending.extend(items.iter().rev());
            } else {
                self.import_into(item, &imported, &frame.source, span)?;
            }
        }
        let mut bindings = imported.0.borrow_mut();
        let mut target = frame.env.0.borrow_mut();
        let validate = |dest: &Scope, incoming: &Scope| {
            for (name, value) in &incoming.bindings {
                if let Some(existing) = dest.bindings.get(name)
                    && !Rc::ptr_eq(existing, value)
                {
                    return Err(frame
                        .source
                        .error(span, format!("duplicate binding `{name}`")));
                }
            }
            Ok(())
        };
        validate(&target, &bindings)?;
        if let Some(imports) = bindings.wildcard.take() {
            if let Some(table) = &target.wildcard {
                let mut dest = table.0.borrow_mut();
                let mut incoming = imports.0.borrow_mut();
                validate(&dest, &incoming)?;
                dest.bindings.extend(incoming.bindings.drain());
            } else {
                target.wildcard = Some(imports);
            }
        }
        // This bulk update bypasses Env::alias. A later capture must see
        // all imports, and previously captured declarations must not.
        target.forget_prefix();
        target.bindings.extend(bindings.bindings.drain());
        Ok(())
    }
    fn import_into(&self, tree: &UseTree, env: &Env, s: &Source, span: &Span) -> Outcome<()> {
        match tree {
            UseTree::Path { path, alias } => {
                let (last, prefix) = path
                    .split_last()
                    .ok_or_else(|| s.error(span, "empty import path"))?;
                let name = alias.as_ref().unwrap_or(last);
                if !prefix.is_empty()
                    && let Some(module) = self.load(prefix, s, span)?
                {
                    let binding = module
                        .borrow()
                        .get_export(last)
                        .ok_or_else(|| s.error(span, format!("module does not export `{last}`")))?;
                    return s.at(span, env.alias(name, binding));
                }
                let value = match self.load(path, s, span)? {
                    Some(module) => Value::Module(module),
                    None => s.at(span, self.foreign_module(&path.join("."), s))?,
                };
                let dynamic_import = !matches!(&value, Value::Module(_)) && {
                    let config = self.config.borrow();
                    let declared = |parts: &[String]| {
                        !parts.is_empty()
                            && config
                                .interfaces
                                .contains(&(s.path.clone(), parts.to_vec()))
                    };
                    !declared(path) && !declared(prefix)
                };
                let binding = Binding {
                    value,
                    constant: true,
                    dynamic_import,
                    annotation: None,
                };
                s.at(span, env.alias(name, Rc::new(RefCell::new(binding))))?;
            }
            UseTree::Group { .. } => unreachable!("expanded import group"),
            UseTree::Wildcard { path } => {
                let value = match self.load(path, s, span)? {
                    Some(module) => Value::Module(module),
                    None => s.at(span, self.foreign_module(&path.join("."), s))?,
                };
                match value {
                    Value::Module(module) => {
                        for (name, binding) in &module.borrow().exports {
                            s.at(span, env.alias(name, binding.clone()))?;
                        }
                    }
                    Value::Foreign(module) => {
                        // A declared interface contributes real local bindings.
                        // An untyped wildcard only fills holes in name lookup.
                        let key = (s.path.clone(), path.clone());
                        let (declared, names) = {
                            let config = self.config.borrow();
                            let names = config.wildcard_exports.get(&key).cloned();
                            (names.is_some() || config.interfaces.contains(&key), names)
                        };
                        let names = match names {
                            Some(names) => names,
                            None => s.at(span, module.export_names())?,
                        };
                        let table = if declared {
                            env.clone()
                        } else {
                            env.0
                                .borrow_mut()
                                .wildcard
                                .get_or_insert_with(|| Env::new(None))
                                .clone()
                        };
                        for name in names {
                            if !declared && self.prelude.binding(&name).is_some() {
                                continue;
                            }
                            let value = s.at(span, module.get_member(&name))?;
                            s.at(span, table.define(&name, value, true, None))?;
                        }
                    }
                    _ => return Err(s.error(span, "wildcard import requires a module")),
                }
            }
        }
        Ok(())
    }
}
