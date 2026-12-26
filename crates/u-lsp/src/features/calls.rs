//! One call description drives signatures, completion and inlay hints. Parameter
//! order is the order visible to the caller, including an explicit unbound self.
use super::*;
use crate::{
    index::Argument,
    resolve::{Intrinsic, Receiver},
};

pub(super) struct ActiveCall<T = Id> {
    pub callee: usize,
    pub id: T,
    /// Source argument index before expanding literal spreads.
    argument: usize,
    positional: Option<usize>,
    supplied: HashSet<String>,
    label: Option<String>,
    at_argument: bool,
}

pub(super) struct Form<'a> {
    pub label: String,
    pub params: Cow<'a, [Parameter]>,
    optional: &'a [bool],
    docs: &'a [String],
    unbound: bool,
}

/// Some core declarations link to intrinsics with additional calling
/// conventions. Every visible parameter occupies exactly one signature slot.
impl Intrinsic {
    fn count(self) -> usize {
        match self {
            Self::Zip => 5,
            Self::Map => 4,
            Self::Abs | Self::Extremum | Self::Range => 3,
            Self::Batched
            | Self::Convert
            | Self::Join
            | Self::Print
            | Self::Sorted
            | Self::Split => 1,
            Self::Assert
            | Self::ConvertInt
            | Self::DictGet
            | Self::Enumerate
            | Self::Filter
            | Self::Iter
            | Self::Next
            | Self::Sum => 2,
        }
    }

    fn form(self, symbol: &Symbol, variant: usize) -> Form<'static> {
        use ParameterKind::{KeywordOnly, PositionalOnly, PositionalOrNamed, VarPositional};
        let mut params = match (self, variant) {
            (
                Self::Abs
                | Self::Convert
                | Self::ConvertInt
                | Self::Join
                | Self::Print
                | Self::Split
                | Self::Zip,
                _,
            )
            | (Self::Extremum, 2)
            | (Self::Filter | Self::Iter, 1)
            | (Self::Map, 1..) => vec![],
            _ => symbol.params.clone(),
        };
        let mut head = symbol
            .signature
            .split_once('(')
            .map_or(symbol.name.as_str(), |(head, _)| head)
            .to_owned();
        let mut result = symbol.ty.as_deref().unwrap_or("()");
        let mut extra = |name: &str, ty: &str, kind| {
            let prefix = if kind == VarPositional { "*" } else { "" };
            params.push(Parameter {
                name: name.into(),
                label: format!("{prefix}{name}: {ty}"),
                kind,
            });
        };
        match (self, variant) {
            (Self::Abs, n) => {
                result = match n {
                    1 => "int",
                    2 => "float",
                    _ => "any",
                };
                extra("value", result, PositionalOnly);
            }
            (Self::ConvertInt, 1) => {
                extra("value", "any", PositionalOnly);
                extra("base", "int = 10", PositionalOrNamed);
            }
            (Self::Convert | Self::ConvertInt, _) => {
                let value = match symbol.name.as_str() {
                    "str" => r#"any = """#,
                    "bool" => "any = false",
                    "float" => "any = 0.0",
                    _ => "any = 0",
                };
                extra("value", value, PositionalOnly);
            }
            (Self::DictGet, 1) => {
                head = "fn get<F>".into();
                extra("fallback", "F", PositionalOnly);
                result = "V | F";
            }
            (Self::Print, _) => {
                extra("values", "any", VarPositional);
                extra("sep", r#"str = " ""#, KeywordOnly);
                extra("end", r#"str = "\n""#, KeywordOnly);
                extra("flush", "bool = false", KeywordOnly);
            }
            (Self::Join, _) => extra("parts", "Iterable<str>", PositionalOnly),
            (Self::Batched, _) => extra("strict", "bool = false", KeywordOnly),
            (Self::Split, _) => {
                extra("sep", "str | () = ()", PositionalOrNamed);
                extra("maxSplit", "int = -1", PositionalOrNamed);
            }
            (Self::Iter, 1) => {
                extra("function", "fn() -> T", PositionalOnly);
                extra("sentinel", "any", PositionalOnly);
            }
            (Self::Next, 1) => {
                head = "fn next<T, F>".into();
                extra("fallback", "F", PositionalOnly);
                result = "T | F";
            }
            (Self::Filter, 1) => {
                extra("predicate", "()", PositionalOnly);
                extra("items", "Iterable<T>", PositionalOnly);
            }
            (Self::Map, n) => {
                match n {
                    0 => (), // The prelude declares the single-input form.
                    1 => {
                        head = "fn map<A, B, U>".into();
                        extra("function", "fn(A, B) -> U", PositionalOnly);
                        extra("left", "Iterable<A>", PositionalOnly);
                        extra("right", "Iterable<B>", PositionalOnly);
                    }
                    2 => {
                        head = "fn map<A, B, C, U>".into();
                        extra("function", "fn(A, B, C) -> U", PositionalOnly);
                        extra("first", "Iterable<A>", PositionalOnly);
                        extra("second", "Iterable<B>", PositionalOnly);
                        extra("third", "Iterable<C>", PositionalOnly);
                    }
                    _ => {
                        head = "fn map".into();
                        extra("function", "any", PositionalOnly);
                        extra("items", "Iterable<any>", PositionalOnly);
                        extra("iterables", "Iterable<any>", VarPositional);
                        result = "Iterator<any>";
                    }
                }
                extra("strict", "bool = false", KeywordOnly);
            }
            (Self::Zip, n) => {
                let (generic, returns) = match n {
                    1 => ("", "Iterator<()>"),
                    2 => {
                        extra("items", "Iterable<T>", PositionalOnly);
                        ("<T>", "Iterator<(T,)>")
                    }
                    3 => {
                        extra("left", "Iterable<A>", PositionalOnly);
                        extra("right", "Iterable<B>", PositionalOnly);
                        ("<A, B>", "Iterator<(A, B)>")
                    }
                    4 => {
                        extra("first", "Iterable<A>", PositionalOnly);
                        extra("second", "Iterable<B>", PositionalOnly);
                        extra("third", "Iterable<C>", PositionalOnly);
                        ("<A, B, C>", "Iterator<(A, B, C)>")
                    }
                    _ => {
                        extra("iterables", "Iterable<any>", VarPositional);
                        ("", "Iterator<any>")
                    }
                };
                head = format!("fn zip{generic}");
                result = returns;
                extra("strict", "bool = false", KeywordOnly);
            }
            (Self::Extremum, n) => {
                if n == 2 {
                    extra("first", "T", PositionalOnly);
                    extra("second", "T", PositionalOnly);
                    extra("rest", "T", VarPositional);
                } else if n == 1 {
                    head = format!("fn {}<T, D>", symbol.name);
                    result = "T | D";
                    extra("default", "D", KeywordOnly);
                }
                extra("key", "fn(T) -> any = ...", KeywordOnly);
            }
            (Self::Sorted, _) => params.extend(Parameter::sort_options()),
            (Self::Sum, 1) => extra("start", "any = 0", PositionalOrNamed),
            (Self::Enumerate, 1) => extra("start", "int = 0", PositionalOrNamed),
            (Self::Assert, 1) => extra("message", "str", PositionalOnly),
            (Self::Range, 0) => {
                extra("step", "int = 1", KeywordOnly);
                params.remove(0);
            }
            (Self::Range, 2) => extra("step", "int", PositionalOrNamed),
            _ => {}
        }
        Form {
            label: format!("{head}({}) -> {result}", Parameter::list(&params)),
            params: Cow::Owned(params),
            optional: &[],
            docs: &[],
            unbound: false,
        }
    }

    fn zip_variant(count: usize) -> usize {
        if count <= 3 { count + 1 } else { 0 }
    }

    fn map_variant(positional: usize) -> usize {
        // One callback plus at least one iterable.
        positional.saturating_sub(2).min(3)
    }

    fn preferred(self, args: &[Argument], chained: bool) -> usize {
        if self.count() == 1 {
            return 0;
        }
        let mut count = usize::from(chained);
        let mut positional = count;
        let mut start = false;
        let mut step = false;
        let mut default = false;
        for arg in args {
            let items = match arg {
                Argument::Single(item) => std::slice::from_ref(item),
                Argument::Expanded(items) => items.as_slice(),
                Argument::Dynamic(u_syntax::Spread::Keyword, _) => continue,
                Argument::Dynamic(u_syntax::Spread::Positional, _) => {
                    return if self == Self::Map { 3 } else { 0 };
                }
            };
            for (name, _) in items {
                match name.as_deref() {
                    None => positional += 1,
                    Some("start") => start = true,
                    Some("step") => step = true,
                    Some("default") => default = true,
                    _ => (),
                }
                count += 1;
            }
        }
        match self {
            Self::Zip => Self::zip_variant(positional),
            Self::Map => Self::map_variant(positional),
            Self::Extremum if positional >= 2 => 2,
            Self::Extremum => usize::from(default),
            Self::Range if count >= 3 || step && start => 2,
            Self::Range => usize::from(start || count >= 2 && !step),
            _ => usize::from(count >= 2),
        }
    }
}

impl Form<'_> {
    fn specialized(mut self, server: &Server, recv: Option<&Receiver>, id: &Id) -> Self {
        let Some(receiver) = recv else {
            return self;
        };
        let symbol = server.symbol(id);
        let chain = server.chain_form(receiver, id, &self.params);
        if let Some((position, context)) = &chain {
            let mut head = self
                .label
                .split_once('(')
                .map_or(self.label.as_str(), |(head, _)| head)
                .to_owned();
            let original = format!("({})", Parameter::list(&self.params));
            let result = self
                .label
                .split_once(&original)
                .map(|(_, suffix)| suffix.to_owned())
                .unwrap_or_else(|| format!(" -> {}", symbol.ty.as_deref().unwrap_or("()")));
            if self.params[*position].kind != ParameterKind::VarPositional {
                self.params.to_mut().remove(*position);
            }
            if *position == 1
                && let Some(callback) = self.params.to_mut().first_mut()
            {
                callback.kind = ParameterKind::PositionalOrNamed;
            }
            if let Some((name, generics)) = head.split_once('<') {
                let free = generics
                    .trim_end_matches('>')
                    .split(',')
                    .map(str::trim)
                    .filter(|word| !context.bound_type(word))
                    .collect::<Vec<_>>();
                head = if free.is_empty() {
                    name.into()
                } else {
                    format!("{name}<{}>", free.join(", "))
                };
            }
            self.label = format!("{head}({}){result}", Parameter::list(&self.params));
        } else if !self.unbound
            && receiver.class
            && server.qualified_method(Some(&receiver.symbol), id)
            && let Some(open) = self.label.find('(')
        {
            let label = server.owner_parameter(receiver);
            let slash = if self
                .params
                .first()
                .is_some_and(|p| p.kind == ParameterKind::PositionalOnly)
            {
                ""
            } else {
                ", /"
            };
            let separator = if self.params.is_empty() { "" } else { ", " };
            self.label
                .insert_str(open + 1, &format!("{label}{slash}{separator}"));
            self.params.to_mut().insert(
                0,
                Parameter {
                    name: "self".into(),
                    label,
                    kind: ParameterKind::PositionalOnly,
                },
            );
            self.unbound = true;
        }
        if symbol.owner.is_some() || chain.is_some() {
            let receiver = chain.as_ref().map_or(receiver, |(_, ctx)| ctx);
            let specialized = server.specialize(receiver, id, &self.label);
            if self.label != specialized {
                for p in self.params.to_mut() {
                    p.label = server.specialize(receiver, id, &p.label);
                }
                self.label = specialized;
            }
        }
        self
    }

    pub(super) fn doc(&self, i: usize) -> Option<&str> {
        self.docs
            .get(i.checked_sub(usize::from(self.unbound))?)
            .filter(|text| !text.is_empty())
            .map(String::as_str)
    }

    /// Even a field variant uses positional bindings in a match arm.
    /// Tuple fields need distinct names so accepting the snippet is valid.
    pub(super) fn pattern_snippet(mut self, name: &str) -> String {
        let multiple = self.params.len() > 1;
        for (i, field) in self.params.to_mut().iter_mut().enumerate() {
            field.kind = ParameterKind::PositionalOnly;
            if multiple && field.name.is_empty() {
                field.name = format!("value{}", i + 1);
            }
        }
        self.snippet(name)
    }

    pub fn snippet(&self, name: &str) -> String {
        let mut args = Vec::new();
        let mut rest = self.label.contains("(...)");
        for (i, param) in self.params.iter().enumerate() {
            let optional = i
                .checked_sub(usize::from(self.unbound))
                .and_then(|n| self.optional.get(n))
                .copied()
                .unwrap_or_else(|| param.label.contains(" = "));
            if optional
                || matches!(
                    param.kind,
                    ParameterKind::VarPositional | ParameterKind::VarKeyword
                )
            {
                rest = true;
                continue;
            }
            let named = param.kind == ParameterKind::KeywordOnly;
            let ident = analysis::is_label(&param.name);
            if named && !ident {
                // An unspellable Python keyword cannot be inserted as U syntax.
                rest = true;
                continue;
            }
            let placeholder = if ident { &param.name } else { "value" };
            let slot = args.len() + 1;
            let prefix = if named {
                format!("{placeholder}: ")
            } else {
                String::new()
            };
            args.push(format!("{prefix}${{{slot}:{placeholder}}}"));
        }
        if args.is_empty() && rest {
            format!("{name}($0)")
        } else {
            format!("{name}({})$0", args.join(", "))
        }
    }
}

impl ActiveCall {
    pub(super) fn offer_keywords(
        &self,
        server: &Server,
        doc: &Document,
        receiver: Option<&Receiver>,
    ) -> bool {
        if self.label.is_some() || !self.at_argument {
            return false;
        }
        match Intrinsic::of(server, &self.id) {
            Some(Intrinsic::Map) => {
                return doc.index().is_member(self.callee)
                    || self.positional.is_none_or(|n| n >= 2);
            }
            Some(Intrinsic::ConvertInt) => {
                if let Some(allowed) = server.chained_int_base(receiver) {
                    return allowed;
                }
            }
            _ => return true,
        }
        // An explicit base needs a preceding string or foreign input.
        // Unknown inputs and dynamic spreads may still satisfy that rule.
        if self.positional == Some(0) {
            return false;
        }
        let Some(Argument::Single((None, first))) = doc
            .index()
            .flow
            .call_arguments(self.callee)
            .and_then(|args| args.first())
        else {
            return true;
        };
        !matches!(
            doc.types.get(&(first.start, first.end)),
            Some(Type::Int | Type::Float | Type::Bool)
        )
    }

    pub fn keywords(
        &self,
        server: &Server,
        form: &Form,
        prefix: &str,
        colon: bool,
        items: &mut BTreeMap<String, Value>,
    ) {
        if let Some(keys) = server.typed_dict(&self.id) {
            // These keys are useful suggestions. They do not constrain
            // the underlying Python dict constructor's calling convention.
            for (name, key) in keys {
                if !self.supplied.contains(name)
                    && name.starts_with(prefix)
                    && analysis::is_label(name)
                {
                    let label = format!("{name}:");
                    let text = if colon {
                        name.clone()
                    } else {
                        format!("{name}: ")
                    };
                    let mut detail = format!("{name}: {}", key.annotation);
                    if !key.qualifiers().is_empty() {
                        detail.push_str(&format!(" ({})", key.qualifiers()));
                    }
                    items.insert(
                        label.clone(),
                        json!({"label":label, "filterText":name, "kind":5,
                        "detail":detail, "sortText":format!("0{name}"), "insertText":text}),
                    );
                }
            }
            return;
        }
        self.parameter_keywords(form, prefix, colon, items);
    }
}

impl<T> ActiveCall<T> {
    fn active_parameter(&self, params: &[Parameter]) -> Option<usize> {
        if let Some(label) = &self.label
            && let Some(i) = params
                .iter()
                .position(|p| p.accepts_name() && p.name == *label)
                .or_else(|| {
                    params
                        .iter()
                        .position(|p| p.kind == ParameterKind::VarKeyword)
                })
        {
            return Some(i);
        }
        let positional = self.positional?;
        params
            .iter()
            .enumerate()
            .position(|(i, p)| match p.kind {
                ParameterKind::VarPositional => self.supplied.is_empty(),
                ParameterKind::VarKeyword => true,
                ParameterKind::KeywordOnly => !self.supplied.contains(&p.name),
                ParameterKind::PositionalOnly => i >= positional && self.supplied.is_empty(),
                ParameterKind::PositionalOrNamed => {
                    i >= positional && !self.supplied.contains(&p.name)
                }
            })
            .or_else(|| params.len().checked_sub(1))
    }

    pub(super) fn parameter_keywords(
        &self,
        form: &Form,
        prefix: &str,
        colon: bool,
        items: &mut BTreeMap<String, Value>,
    ) {
        if self.label.is_some() || !self.at_argument {
            return;
        }
        // A form with fewer positional slots than the caller has already
        // supplied cannot contribute keywords (e.g. max(a, b, default: ...)).
        if let Some(n) = self.positional
            && n > 0
            && !form
                .params
                .iter()
                .any(|p| p.kind == ParameterKind::VarPositional)
            && n > form
                .params
                .iter()
                .take_while(|p| {
                    matches!(
                        p.kind,
                        ParameterKind::PositionalOnly | ParameterKind::PositionalOrNamed
                    )
                })
                .count()
        {
            return;
        }
        for (i, param) in form.params.iter().enumerate() {
            let name = &param.name;
            if !param.accepts_name()
                || self.positional.is_some_and(|n| i < n)
                    && param.kind != ParameterKind::KeywordOnly
                || self.supplied.contains(name)
                || !name.starts_with(prefix)
                || !analysis::is_label(name)
            {
                continue;
            }
            let label = format!("{name}:");
            let insertion = if colon {
                name.to_owned()
            } else {
                format!("{name}: ")
            };
            items.entry(label.clone()).or_insert_with(|| {
                let mut item = json!({"label":label, "filterText":name, "kind":5,
                    "detail":param.label,"sortText":format!("0{i:04}{name}"),"insertText":insertion});
                if let Some(doc) = form.doc(i) {
                    item["documentation"] = json!({"kind":"plaintext","value":doc});
                }
                item
            });
        }
    }
}

impl Server {
    /// A saved callable has no call site to select a preferred intrinsic
    /// overload. Keep every supported form, including keyword-only slots.
    pub(crate) fn value_signature(&self, receiver: Option<&Receiver>, id: &Id) -> String {
        let label = if let Some(native) = Intrinsic::of(self, id) {
            (0..native.count())
                .map(|n| self.form(receiver, id, Some(n)).label)
                .collect::<Vec<_>>()
                .join(" | ")
        } else {
            self.form(receiver, id, None).label
        };
        // Nested stored methods can repeat their receiver's type in several
        // slots. Apply the same size bound as other stored call signatures.
        if label.len() > 4096 {
            return format!("{}…", &label[..label.floor_char_boundary(4096)]);
        }
        label
    }

    pub(super) fn member_context_at(&self, uri: &str, token: usize) -> Option<Receiver> {
        let dot = token.checked_sub(1)?;
        if !self.documents[uri].index().is_member(token) {
            return None;
        }
        self.member_context(uri, dot)
    }

    pub(super) fn call_context(&self, uri: &str, token: usize, id: &Id) -> Option<Receiver> {
        let member = self.member_context_at(uri, token);
        if member
            .as_ref()
            .is_some_and(|recv| self.symbol(&recv.symbol).kind != Kind::Module)
        {
            return member;
        }
        self.call_receiver(uri, token, id).or(member)
    }

    pub(super) fn form<'a>(
        &'a self,
        recv: Option<&Receiver>,
        id: &Id,
        overload: Option<usize>,
    ) -> Form<'a> {
        let s = self.symbol(id);
        if let Some((label, params)) = recv.and_then(|r| self.chain_callback(r, id)) {
            return Form {
                label,
                params: Cow::Owned(params),
                optional: &[],
                docs: &[],
                unbound: false,
            };
        }
        if let Some((label, params)) = recv.and_then(|r| r.projected.as_ref()) {
            return Form {
                label: label.clone(),
                params: Cow::Owned(params.clone()),
                optional: &[],
                docs: &[],
                unbound: false,
            }
            .specialized(self, recv, id);
        }
        if let Some(class) = self.python_class(id) {
            let init = class
                .methods
                .get("__init__")
                .map(|&i| &self.documents[&id.0].index().symbols[i]);
            let params = init.and_then(|s| s.params.get(1..)).unwrap_or_default();
            let args = if init.is_some() {
                Parameter::list(params)
            } else {
                "...".to_owned()
            };
            return Form {
                label: format!("class {}({args})", s.name),
                params: Cow::Borrowed(params),
                optional: &[],
                docs: &[],
                unbound: false,
            };
        }
        if let Some(n) = overload
            && let Some(native) = Intrinsic::of(self, id)
        {
            return native.form(s, n).specialized(self, recv, id);
        }
        let doc = &self.documents[&id.0];
        let foreign = doc.foreign.get(&id.1);
        let variant = overload.and_then(|n| foreign?.overloads.get(n));
        let params = variant.map_or(s.params.as_slice(), |alt| &alt.params);
        let optional = variant
            .map(|v| v.optional.as_slice())
            .or_else(|| foreign.map(|d| d.optional.as_slice()))
            .unwrap_or_default();
        let docs = variant
            .map(|v| v.param_docs.as_slice())
            .or_else(|| foreign.map(|d| d.param_docs.as_slice()))
            .unwrap_or_default();
        let mut label = if let Some(alt) = variant {
            let head = s
                .signature
                .split_once('(')
                .map_or(s.name.as_str(), |(head, _)| head);
            let head = head.strip_prefix("async ").unwrap_or(head);
            let prefix = if alt.coroutine { "async " } else { "" };
            format!("{prefix}{head}{}", alt.signature)
        } else {
            s.signature.clone()
        };
        // Runtime signatures can omit the result supplied by a sidecar or
        // a separate Returns section. Preserve any more precise original text.
        if foreign.is_some()
            && s.kind.is_function()
            && !label.contains(" -> ")
            && !label.starts_with("async def ")
            && let Some(ty) = variant
                .and_then(|alt| alt.returns.as_deref())
                .or(s.ty.as_deref())
            && !matches!(ty, "any" | "Any" | "typing.Any" | "")
        {
            label.push_str(" -> ");
            label.push_str(ty);
        }
        let mut params = Cow::Borrowed(params);
        // The lexical index survives dependency edits. Read inferred inputs
        // from the current analysis instead of caching them in the symbol.
        let flow = &doc.index().flow;
        if let Some(span) = &s.initializer
            && let Some((ids, _)) = flow.lambdas.get(span)
            && ids.iter().any(|pid| flow.lambda_inputs.contains_key(pid))
        {
            for (formal, &pid) in params.to_mut().iter_mut().zip(ids) {
                if flow.lambda_inputs.contains_key(&pid)
                    && let Some(ty) = self.type_label_at(
                        &Id(id.0.clone(), pid),
                        doc.index().symbols[pid].selection.start,
                    )
                {
                    formal.label = format!("{}: {ty}", formal.name);
                }
            }
            label = format!("{}({})", s.name, Parameter::list(&params));
            if let Some(Type::Function { result, .. }) =
                doc.types.get(&(span.start, span.end)).map(|ty| match ty {
                    Type::Callable(c) => c.signature(),
                    other => other,
                })
                && !matches!(result.as_ref(), Type::Any | Type::Never)
            {
                label.push_str(&format!(" -> {result}"));
            }
        }
        let init = self.interface_init(id);
        if init && recv.is_some() {
            label = label.replacen("fn init", "fn __init__", 1);
        }
        let unbound =
            (init || foreign.is_some_and(|d| d.instance_method)) && recv.is_some_and(|r| r.class);
        if unbound && let Some(start) = label.find('(') {
            let receiver = if foreign.is_some() {
                "self".to_owned()
            } else {
                format!("self: {}", s.owner.as_deref().unwrap_or("any"))
            };
            let mut prefix = receiver.clone();
            if params
                .first()
                .is_none_or(|p| p.kind != ParameterKind::PositionalOnly)
            {
                prefix.push_str(", /");
            }
            if !label[start + 1..].starts_with(')') {
                prefix.push_str(", ");
            }
            label.insert_str(start + 1, &prefix);
            params.to_mut().insert(
                0,
                Parameter {
                    name: "self".into(),
                    label: receiver,
                    kind: ParameterKind::PositionalOnly,
                },
            );
        } else if !params.is_empty()
            && recv.is_some_and(|r| !r.class && self.supplies_parameter(&r.symbol, id))
        {
            params = Cow::Borrowed(&s.params[1..]);
            if let Some((head, _)) = label.split_once('(') {
                let args = Parameter::list(params.as_ref());
                label = format!("{head}({args}) -> {}", s.ty.as_deref().unwrap_or("()"));
            }
        }
        Form {
            label,
            params,
            optional,
            docs,
            unbound,
        }
        .specialized(self, recv, id)
    }

    pub(super) fn interface_init(&self, id: &Id) -> bool {
        let s = self.symbol(id);
        s.kind == Kind::Method
            && self.documents[&id.0].index().is_interface
            && (s.name == "__init__" || s.name == "init" && !id.0.starts_with("python://"))
    }

    pub(super) fn variants(&self, id: &Id, receiver: Option<&Receiver>) -> usize {
        if let Some(native) = Intrinsic::of(self, id) {
            if native == Intrinsic::ConvertInt && self.chained_int_base(receiver) == Some(false) {
                return 1;
            }
            return native.count();
        }
        self.documents[&id.0]
            .foreign
            .get(&id.1)
            .map_or(0, |d| d.overloads.len())
    }

    pub(super) fn preferred(&self, uri: &str, callee: usize, id: &Id) -> Option<usize> {
        if let Some(native) = Intrinsic::of(self, id) {
            let doc = &self.documents[uri];
            let flow = &doc.index().flow;
            if native == Intrinsic::Abs {
                return Some(
                    match flow
                        .calls
                        .get(&callee)
                        .and_then(|span| doc.types.get(&(span.start, span.end)))
                    {
                        Some(Type::Int) => 1,
                        Some(Type::Float) => 2,
                        _ => 0,
                    },
                );
            }
            let args = flow.call_arguments(callee);
            if native == Intrinsic::Filter {
                let first = args
                    .and_then(|args| args.first())
                    .and_then(|arg| match arg {
                        Argument::Single((None, span)) => Some(span),
                        Argument::Expanded(items) => items.first().map(|(_, span)| span),
                        _ => None,
                    });
                return Some(usize::from(first.is_some_and(|span| {
                    matches!(doc.types.get(&(span.start, span.end)), Some(Type::Unit))
                        || matches!(flow.steps.get(span), Some(crate::index::Step::Tuple(items)) if items.is_empty())
                })));
            }
            let chained = self.symbol(id).kind == Kind::Function && doc.index().is_member(callee);
            return Some(args.map_or(0, |args| native.preferred(args, chained)));
        }
        let n = self.variants(id, None);
        (n > 0).then(|| self.overload_at(uri, callee, id).unwrap_or(0).min(n - 1))
    }

    pub(super) fn active_call(&self, uri: &str, offset: usize) -> Option<ActiveCall> {
        let mut call = self.active_call_for(uri, offset, |token| self.callable_at(uri, token))?;
        if Intrinsic::of(self, &call.id) == Some(Intrinsic::Split) {
            if call.label.as_deref() == Some("maxsplit") {
                call.label = Some("maxSplit".into());
            }
            if call.supplied.remove("maxsplit") {
                call.supplied.insert("maxSplit".into());
            }
        }
        Some(call)
    }

    pub(super) fn keyword_name<'a>(&self, uri: &str, callee: usize, name: &'a str) -> &'a str {
        if name == "maxsplit"
            && let Some(id) = self.callable_at(uri, callee)
            && Intrinsic::of(self, &id) == Some(Intrinsic::Split)
        {
            return "maxSplit";
        }
        name
    }

    /// A balanced backwards walk works while the call is still being typed.
    /// Count only outer commas and argument names, skipping nested expressions.
    fn active_call_for<T>(
        &self,
        uri: &str,
        offset: usize,
        resolve: impl FnOnce(usize) -> Option<T>,
    ) -> Option<ActiveCall<T>> {
        let index = self.documents[uri].index();
        let mut i = index.before(offset)?;
        let mut commas = 0usize;
        let mut supplied = HashSet::new();
        let mut label = None;
        let mut at_argument = true;
        loop {
            let t = &index.tokens[i];
            if index.type_tokens.contains(&i) {
                i = i.checked_sub(1)?;
                continue;
            }
            match t.kind {
                TokenKind::Punct(')' | ']' | '}') | TokenKind::Field('}') => {
                    if commas == 0 {
                        at_argument = false;
                    }
                    i = *index.pairs.get(&i)?;
                }
                TokenKind::Punct('(') => {
                    let callee = (0..i)
                        .rev()
                        .find(|&n| index.tokens[n].kind != TokenKind::Comment)?;
                    if index.declarations.contains_key(&callee)
                        || index.declaration_parameters(i)
                        || !matches!(
                            index.tokens[callee].kind,
                            TokenKind::Ident | TokenKind::Punct(')' | ']')
                        )
                    {
                        return None;
                    }
                    let id = resolve(callee)?;
                    let args = index.flow.call_arguments(callee);
                    // A lambda parameter list or an implicit generator's tuple
                    // pattern can contain commas at the call's token depth.
                    // Prefer the parsed argument if the cursor is inside it.
                    let first = index.first(offset);
                    let key =
                        (index.named_args.get(&first) == Some(&callee)).then(|| index.token(first));
                    if let Some((slot, name)) = args.and_then(|items| {
                        items.iter().enumerate().find_map(|(slot, arg)| {
                            let Argument::Single((name, span)) = arg else {
                                return None;
                            };
                            if span.start <= offset && offset <= span.end {
                                return Some((slot, name.clone()));
                            }
                            // At a keyword's start the expression span is still
                            // ahead. Its label must remain available to complete.
                            (offset < span.start && key.is_some() && key == name.as_deref())
                                .then_some((slot, None))
                        })
                    }) {
                        commas = slot;
                        label = name;
                        supplied.clear();
                    } else if let Some(items) = args
                        && commas > items.len()
                    {
                        // Just after a trailing comma there is no next span.
                        // Do not count a lambda's own parameter separators.
                        commas = items.len();
                        supplied.clear();
                    }
                    let mut positional = Some(commas.saturating_sub(supplied.len()));
                    if let Some(args) = args
                        && args.len() >= commas
                    {
                        // Count positions after expansion. A dynamic positional
                        // spread means that only explicit labels are certain.
                        positional = Some(0);
                        for argument in &args[..commas] {
                            match argument {
                                Argument::Single((None, _)) => {
                                    positional = positional.map(|n| n + 1)
                                }
                                Argument::Single((Some(name), _)) => {
                                    supplied.insert(name.clone());
                                }
                                Argument::Dynamic(u_syntax::Spread::Keyword, _) => (),
                                Argument::Dynamic(u_syntax::Spread::Positional, _) => {
                                    positional = None
                                }
                                Argument::Expanded(items) => {
                                    for (name, _) in items {
                                        if let Some(name) = name {
                                            supplied.insert(name.clone());
                                        } else {
                                            positional = positional.map(|n| n + 1);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    return Some(ActiveCall {
                        callee,
                        id,
                        at_argument,
                        argument: commas,
                        positional,
                        label,
                        supplied,
                    });
                }
                TokenKind::Punct(',') => commas += 1,
                TokenKind::Punct(':')
                    if i > 0
                        && matches!(
                            index.tokens[i - 1].kind,
                            TokenKind::Ident | TokenKind::Keyword
                        ) =>
                {
                    if commas == 0 {
                        label = Some(index.token(i - 1).to_owned());
                    } else {
                        supplied.insert(index.token(i - 1).to_owned());
                    }
                }
                TokenKind::Punct('{' | '[' | ';') | TokenKind::Field('{') => return None,
                TokenKind::Comment => (),
                _ if commas == 0 => at_argument = false,
                _ => {}
            }
            i = i.checked_sub(1)?;
        }
    }

    pub(super) fn call_form(&self, uri: &str, callee: usize) -> Option<Form<'_>> {
        if let Some(id) = self.callable_at(uri, callee) {
            return Some(self.form(
                self.call_context(uri, callee, &id).as_ref(),
                &id,
                self.preferred(uri, callee, &id),
            ));
        }
        self.callback_form(uri, callee)
    }

    fn callback_form(&self, uri: &str, callee: usize) -> Option<Form<'static>> {
        let (label, params) = self.callback_signature(uri, callee)?;
        Some(Form {
            label,
            params: Cow::Owned(params),
            optional: &[],
            docs: &[],
            unbound: false,
        })
    }

    pub(super) fn active_callback(
        &self,
        uri: &str,
        offset: usize,
    ) -> Option<ActiveCall<Form<'static>>> {
        self.active_call_for(uri, offset, |i| self.callback_form(uri, i))
    }

    pub fn signature_help(&self, uri: &str, offset: usize) -> Value {
        // While the cursor is on a keyword, show the same parameter as
        // inside its value. Completion still needs the unconsumed label.
        let index = self.documents[uri].index();
        let offset = index
            .identifier(offset)
            .filter(|i| index.named_args.contains_key(i) && index.token(i + 1) == ":")
            .map_or(offset, |i| index.tokens[i + 1].span.end);
        let Some(call) = self.active_call(uri, offset) else {
            let Some(call) = self.active_callback(uri, offset) else {
                return Value::Null;
            };
            let form = &call.id;
            let parameters = form
                .params
                .iter()
                .map(|p| json!({"label":p.label}))
                .collect::<Vec<_>>();
            let mut help = json!({"activeSignature":0,"signatures":[{"label":form.label,"parameters":parameters}]});
            // Anonymous fn and Callable annotations have no binding labels.
            // A stored U callback can also have defaults and variadic slots.
            let slot = if form.params.iter().any(|p| !p.name.is_empty()) {
                call.active_parameter(&form.params)
            } else {
                call.positional.filter(|&n| {
                    n < form.params.len() && call.label.is_none() && call.supplied.is_empty()
                })
            };
            if let Some(n) = slot {
                help["activeParameter"] = json!(n);
                help["signatures"][0]["activeParameter"] = json!(n);
            }
            return help;
        };
        let id = &call.id;
        if self.typed_dict(id).is_some() {
            return Value::Null;
        }
        let s = self.symbol(id);
        let recv = self.call_context(uri, call.callee, id);
        let mut active = self.preferred(uri, call.callee, id);
        if let Some(native) = Intrinsic::of(self, id)
            && let Some(n) = call.positional
        {
            // The parser may not yet have a value after the last comma.
            let waiting = self.documents[uri]
                .index()
                .flow
                .call_arguments(call.callee)
                .is_none_or(|args| call.argument > 0 && args.len() <= call.argument);
            match native {
                Intrinsic::Map if waiting || call.label.as_deref() == Some("strict") => {
                    let current = usize::from(call.label.is_none() && call.supplied.is_empty());
                    active = Some(Intrinsic::map_variant(
                        n + current + usize::from(index.is_member(call.callee)),
                    ));
                }
                Intrinsic::Zip if waiting => {
                    let current = usize::from(call.label.is_none() && call.supplied.is_empty());
                    active = Some(Intrinsic::zip_variant(
                        n + current + usize::from(index.is_member(call.callee)),
                    ));
                }
                Intrinsic::Extremum if call.label.as_deref() == Some("default") => active = Some(1),
                Intrinsic::Extremum
                    if waiting && n >= 1 && call.label.is_none() && call.supplied.is_empty() =>
                {
                    active = Some(2)
                }
                Intrinsic::ConvertInt if n > 0 || call.label.as_deref() == Some("base") => {
                    active = Some(1)
                }
                Intrinsic::Abs
                | Intrinsic::Extremum
                | Intrinsic::Zip
                | Intrinsic::Filter
                | Intrinsic::Map => (),
                _ if call.label.is_none() && call.supplied.is_empty() => {
                    active = Some(active.unwrap_or(0).max(n).min(native.count() - 1));
                }
                _ => (),
            }
        }
        let mut signatures = Vec::new();
        let mut slot = None;
        let count = self.variants(id, recv.as_ref()).max(1);
        active = active.map(|i| i.min(count - 1));
        for n in 0..count {
            let form = self.form(recv.as_ref(), id, active.map(|_| n));
            let parameters = form
                .params
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let mut info = json!({"label":p.label});
                    if let Some(doc) = form.doc(i) {
                        info["documentation"] = json!({"kind":"plaintext","value":doc});
                    }
                    info
                })
                .collect::<Vec<_>>();
            let kind = if bundled_docs(&id.0) {
                "markdown"
            } else {
                "plaintext"
            };
            let mut info = json!({"label":form.label,"parameters":parameters,
                "documentation":{"kind":kind,"value":s.documentation}});
            if let Some(i) = call.active_parameter(&form.params) {
                info["activeParameter"] = json!(i);
                if n == active.unwrap_or(0) {
                    slot = Some(i);
                }
            }
            signatures.push(info);
        }
        let mut result = json!({"signatures":signatures, "activeSignature":active.unwrap_or(0)});
        if let Some(i) = slot {
            result["activeParameter"] = json!(i);
        }
        result
    }
}
