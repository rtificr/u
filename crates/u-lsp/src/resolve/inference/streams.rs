//! The lazy prelude adapters are identified by the resolved declaration.
//! Source collections provide the callback inputs. No iterator is consumed
//! and no dynamic import is evaluated by inference.
use super::*;

impl Query<'_> {
    /// An open spread may hide several sources. On a successful invocation,
    /// a fixed callback arity tells us the missing width. Match the checker
    /// for multiple spreads by keeping only the unambiguous ends.
    pub(super) fn stream_slots(
        &mut self,
        uri: &str,
        kind: Intrinsic,
        args: &[Argument],
        callback: Option<(usize, usize)>,
    ) -> Option<Arguments> {
        let skip = callback.map(|(index, _)| index);
        if let Some((expanded, slot)) = self.argument_slots(uri, args, skip) {
            return (slot == 0).then_some(expanded);
        }
        if args.len() > 64 || skip.is_some_and(|n| n != 0) {
            return None;
        }
        let mut supplied = Arguments::new();
        let mut spreads = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            // A valid options dict can only affect strictness, never slots.
            if let Argument::Dynamic(Spread::Keyword, _) = arg {
                continue;
            }
            if let Some((fixed, _)) = self.argument_slots(
                uri,
                std::slice::from_ref(arg),
                (skip == Some(i)).then_some(0),
            ) {
                if supplied.len() + fixed.len() > 64 {
                    return None;
                }
                supplied.extend(fixed);
            } else if let Argument::Dynamic(Spread::Positional, span) = arg {
                if supplied.is_empty() || supplied.iter().any(|(name, _)| name.is_some()) {
                    return None; // Ambiguous callback or positional spread after a keyword.
                }
                let source = if let Some(ty) = self.expr(uri, span) {
                    let ty = self.tuple_projection(&ty).unwrap_or(ty);
                    if ty.fixed_tuple() || ty.arity == Arity::TuplePrefix {
                        // A fixed expansion beyond the argument budget cannot
                        // be treated as a shorter, dynamically sized spread.
                        return None;
                    }
                    self.element(&ty, None)
                } else {
                    None
                };
                spreads.push((supplied.len(), source));
            } else {
                return None;
            }
        }
        let Some((first, shared)) = spreads.first() else {
            return Some(supplied);
        };
        if matches!(supplied.last(), Some((Some(name), _)) if kind == Intrinsic::Map && name == "strict")
        {
            supplied.pop();
        }
        let width = if kind == Intrinsic::Filter {
            1
        } else if let Some((_, width)) = callback {
            width
        } else {
            let function = supplied.first()?.1.as_ref()?;
            self.stream_width(function, supplied.len() - 1)?
        };
        if width >= 64 || supplied.len() > width + 1 {
            return None;
        }
        if supplied.len() < width + 1 {
            let last = spreads.last()?.0;
            let suffix = supplied.split_off(last);
            supplied.truncate(*first);
            let repeated = if spreads.len() == 1 {
                shared.clone()
            } else {
                None
            };
            supplied.resize(width + 1 - suffix.len(), (None, repeated));
            supplied.extend(suffix);
        }
        Some(supplied)
    }

    fn stream_width(&self, function: &Ty, fixed: usize) -> Option<usize> {
        if let Some(closure) = &function.closure {
            return Some(closure.parameters.len());
        }
        let params = if let Some(form) = &function.stored {
            &form.params[..]
        } else if let Some(inputs) = function.callback_inputs() {
            return Some(inputs.len());
        } else {
            let id = self.callable_id(function)?;
            let recv = if function.callable.is_none() {
                Some(function)
            } else {
                function.receiver.as_ref()
            };
            let skip = self.skip_receiver(&id, recv);
            self.server.symbol(&id).params.get(skip..)?
        };
        let required = params
            .iter()
            .filter(|p| {
                matches!(
                    p.kind,
                    ParameterKind::PositionalOnly | ParameterKind::PositionalOrNamed
                ) && !p.label.contains(" = ")
            })
            .count();
        Some(fixed.max(1).max(required))
    }

    /// A map column is one callback argument even when the element itself
    /// is a tuple. The strict option is never a column.
    pub(super) fn stream_inputs(
        &mut self,
        kind: Intrinsic,
        args: &[(Option<String>, Option<Ty>)],
    ) -> Option<Arguments> {
        let [(None, _), sources @ ..] = args else {
            return None;
        };
        let sources = match sources {
            [columns @ .., (Some(name), _)] if kind == Intrinsic::Map && name == "strict" => {
                columns
            }
            _ => sources,
        };
        if sources.is_empty() || (kind == Intrinsic::Filter && sources.len() != 1) {
            return None;
        }
        sources
            .iter()
            .map(|(name, source)| {
                if name.is_some() {
                    return None;
                }
                let item = source.as_ref().and_then(|ty| self.element(ty, None));
                Some((None, item))
            })
            .collect()
    }

    fn stream_iterator(&self, item: Option<Ty>) -> Ty {
        Value::new(
            "Iterator",
            self.server.builtin_type("Iterator"),
            vec![item.unwrap_or_else(|| self.plain("any"))],
        )
    }

    /// Use the same callable inference as a direct invocation, including
    /// constructors, bound methods, generic returns and inspected protocols.
    fn stream_call(
        &mut self,
        function: &Ty,
        inputs: &[(Option<String>, Option<Ty>)],
    ) -> Option<Ty> {
        if function
            .closure
            .as_ref()
            .is_some_and(|c| c.parameters.len() != inputs.len())
            || function.stored.is_none()
                && function
                    .callback_inputs()
                    .is_some_and(|p| p.len() != inputs.len())
        {
            return None;
        }
        self.invoke(function, inputs)
    }

    /// U iterators and Python typing aliases are intrinsic cursors. A
    /// same-named user class must actually implement the cursor protocol.
    pub(super) fn stream_cursor(server: &Server, value: &Ty) -> bool {
        matches!(value.name.as_str(), "Iterator" | "Generator")
            && value.symbol == server.builtin_type(&value.name)
    }

    /// next consumes a cursor. A container that implements only Iterable
    /// cannot supply an element directly. The cursor method still returns
    /// Option<T>, while the prelude function unwraps the successful value.
    fn cursor_item(&mut self, cursor: &Ty) -> Option<Ty> {
        if cursor.is_class() || cursor.references != 0 {
            return None;
        }
        if cursor
            .symbol
            .as_ref()
            .is_some_and(|id| id.0.starts_with("python://"))
        {
            return self.protocol(cursor, "__next__", &[]);
        }
        if Self::stream_cursor(self.server, cursor) {
            return cursor.args.first().cloned();
        }
        let result = self.u_operator(cursor, "Iterator", "next", &[])?;
        (result.name == "Option").then(|| result.args.first().cloned())?
    }

    pub(super) fn stream_result(
        &mut self,
        kind: Intrinsic,
        args: &[(Option<String>, Option<Ty>)],
        known: bool,
    ) -> Option<Ty> {
        if !known {
            return (kind != Intrinsic::Next).then(|| self.stream_iterator(None));
        }
        let item = match kind {
            Intrinsic::Map | Intrinsic::Filter => {
                let inputs = self.stream_inputs(kind, args)?;
                if kind == Intrinsic::Filter {
                    inputs.first()?.1.clone()
                } else {
                    args.first()?
                        .1
                        .as_ref()
                        .and_then(|function| self.stream_call(function, &inputs))
                }
            }
            Intrinsic::Iter => match args {
                [(None, source)] => source.as_ref().and_then(|ty| self.element(ty, None)),
                [(None, Some(function)), (None, _)] => self.stream_call(function, &[]),
                _ => return None,
            },
            Intrinsic::Next => {
                let [(None, Some(cursor)), rest @ ..] = args else {
                    return None;
                };
                let item = self.cursor_item(cursor)?;
                // A distinct fallback requires the checker's union, never
                // the methods of one arbitrarily selected branch.
                return match rest {
                    [] => Some(item),
                    [(None, Some(fallback))] if Value::same_type(&item, fallback) => Some(item),
                    _ => None,
                };
            }
            _ => return None,
        };
        Some(self.stream_iterator(item))
    }
}
