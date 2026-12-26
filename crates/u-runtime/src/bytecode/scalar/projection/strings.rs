//! Single-input string transformations and predicates. Keep only literal
//! arguments. The ordinary text methods own Unicode and replacement semantics.
use super::*;

struct Call {
    name: String,
    args: Vec<Value>,
}

struct Chain(Vec<Call>);

fn is_predicate(name: &str) -> bool {
    matches!(name, "startsWith" | "endsWith" | "contains")
}

impl Chain {
    fn compile(mut expr: &Expr, row: &str, budget: &mut usize) -> Option<Self> {
        let mut calls = Vec::new();
        while let ExprKind::Call { callee, args } = &expr.kind {
            *budget = budget.checked_sub(1)?;
            let ExprKind::Member {
                target,
                name,
                qualified: false,
            } = &callee.kind
            else {
                return None;
            };
            let name = u_syntax::contracts::canonical_name("str", name);
            match name {
                "toTrimmed" | "toLowercase" | "toUppercase" | "toReplaced" => (),
                name if calls.is_empty() && is_predicate(name) => (),
                _ => return None,
            }
            let signature = contract::method(&Value::Str(String::new()), name)?;
            if args.len() != signature.len() {
                return None;
            }
            let mut literals = Vec::with_capacity(args.len());
            for arg in args {
                if arg.name.is_some() || arg.spread.is_some() {
                    return None;
                }
                let ExprKind::Str(s) = &arg.value.kind else {
                    return None;
                };
                literals.push(Value::Str(s.clone()));
            }
            calls.push(Call {
                name: name.into(),
                args: literals,
            });
            expr = target;
        }
        if !matches!(&expr.kind, ExprKind::Name(name) if name == row) {
            return None;
        }
        calls.reverse();
        Some(Self(calls))
    }

    fn predicate(&self) -> bool {
        self.0.last().is_some_and(|call| is_predicate(&call.name))
    }

    fn run(&self, item: &Value) -> Option<Value> {
        let mut output = None;
        for call in &self.0 {
            let Value::Str(s) = output.as_ref().unwrap_or(item) else {
                return None;
            };
            output = Some(collection::string_method(s, &call.name, &call.args).ok()?);
        }
        Some(output.unwrap_or_else(|| item.clone()))
    }
}

pub(super) struct Strings {
    revision: Rc<()>,
    filters: Vec<Chain>,
    element: Chain,
    depth: usize,
}

impl Strings {
    pub(super) fn compile(
        session: &Session,
        frame: &Frame,
        clause: &ComprehensionClause,
        element: &Expr,
    ) -> Option<Self> {
        let BindingPattern::Name(name, span) = &clause.binding else {
            return None;
        };
        if name == "_"
            || !matches!(
                session.inferred(&frame.source, span),
                None | Some(Type::Any | Type::Str)
            )
        {
            return None;
        }
        let mut budget = expression::MAX_BRANCHES;
        let mut filters = Vec::new();
        let mut longest = 0;
        for filter in &clause.filters {
            let chain = Chain::compile(filter, name, &mut budget)?;
            if !chain.predicate() {
                return None;
            }
            longest = longest.max(chain.0.len());
            filters.push(chain);
        }
        let element = Chain::compile(element, name, &mut budget)?;
        longest = longest.max(element.0.len());
        if longest == 0 {
            return None;
        }
        // Each call evaluates its member receiver two levels deeper.
        // Leave room for argument checks and the native call itself.
        Some(Self {
            revision: session.config.borrow().inferred_revision.clone(),
            filters,
            element,
            depth: 2 * longest + 4,
        })
    }

    pub(super) fn evaluate(&self, session: &Session, item: &Value) -> Option<Option<Value>> {
        if !matches!(item, Value::Str(_))
            || !active(session, &self.revision)
            || session.depth.get() + self.depth > NESTING_LIMIT
        {
            return None;
        }
        for filter in &self.filters {
            match filter.run(item)? {
                Value::Bool(true) => (),
                Value::Bool(false) => return Some(None),
                _ => return None,
            }
        }
        Some(Some(self.element.run(item)?))
    }
}
