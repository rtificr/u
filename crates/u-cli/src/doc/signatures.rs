//! Display the call surface while keeping the declaration in the source
//! panel. Some linked declarations describe just one of the accepted forms.
//! Union results use the checker's display syntax, including for defaults
//! whose absence can change the result type.
use u_syntax::{Param, ParameterKind, TokenKind, TypeExpr, TypeExprKind};

/// Keep literals (including their whitespace and '#' characters) intact.
/// Comments belong to source panels, not signatures or --no-source output.
pub(super) fn compact(raw: &str) -> String {
    if !raw.contains(['#', '\n', '\r', '\t']) {
        return raw.trim().to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut end = 0;
    for token in u_syntax::lex_recovering(raw) {
        if matches!(token.kind, TokenKind::Newline | TokenKind::Eof) {
            continue;
        }
        if end < token.span.start
            && !out.is_empty()
            && !out.ends_with(['(', '[', '<'])
            && !matches!(
                token.kind,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::Comma
            )
        {
            out.push(' ');
        }
        end = token.span.end;
        out.push_str(&raw[token.span]);
    }
    out
}

pub(super) fn ty(raw: &str) -> String {
    raw.replace(',', ", ")
        .replace(",  ", ", ")
        .replace(", )", ",)")
}

/// Inferred types use the public collection spelling. Leave an explicit
/// project annotation (including a legacy spelling) exactly as declared.
pub(super) fn inferred(ty: &u_types::Type) -> String {
    let mut text = ty.to_string();
    if text.contains("dict<") {
        for token in u_syntax::lex_recovering(&text) {
            if &text[token.span.clone()] == "dict" && text[token.span.end..].starts_with('<') {
                text.replace_range(token.span, "Dict");
            }
        }
    }
    text
}

pub(super) fn applied(name: &str, arguments: &[String]) -> String {
    if arguments.is_empty() {
        name.to_owned()
    } else {
        format!("{name}<{}>", ty(&arguments.join(", ")))
    }
}

/// Inheritance names an unspecialized base class. As in class_member(), only
/// the base class's own type parameters become any. Use the parser's type
/// spans so a parameter name, default expression or qualified type stays intact.
pub(super) fn inherited_initializer(
    header: &str,
    start: usize,
    annotations: &[TypeExpr],
    params: &[Param],
    base: &[String],
    local: &[String],
) -> String {
    let mut out = header.to_owned();
    let mut pending = Vec::new();
    for param in params {
        let next = annotations.partition_point(|ty| ty.span.start < param.span.end);
        if let Some(ty) = annotations.get(next)
            && ty.span.end <= start + header.len()
        {
            pending.push(ty);
        }
    }
    // Visit right to left to preserve every earlier byte offset.
    while let Some(ty) = pending.pop() {
        match &ty.kind {
            TypeExprKind::Named(name, args)
                if args.is_empty() && base.contains(name) && !local.contains(name) =>
            {
                out.replace_range(ty.span.start - start..ty.span.end - start, "any");
            }
            TypeExprKind::Named(_, args) | TypeExprKind::Tuple(args) => pending.extend(args),
            TypeExprKind::Array(item) | TypeExprKind::Ref(item) => pending.push(item),
            TypeExprKind::Function(args, result) => {
                pending.extend(args);
                pending.push(result);
            }
        }
    }
    out
}

/// Enum-associated functions bind a receiver only when the first positional
/// slot accepts that enum. A factory's first argument belongs to its caller.
pub(super) fn binds_enum(name: &str, params: &[Param]) -> bool {
    params.first().is_some_and(|p| {
        matches!(
            p.kind,
            ParameterKind::PositionalOnly | ParameterKind::PositionalOrNamed
        ) && matches!(u_types::parse_type(&p.annotation),
                u_types::Type::Named(owner) | u_types::Type::Applied(owner, _) if owner == name)
    })
}

pub(super) fn declaration(raw: &str, returns: &str, receiver: bool, positional: bool) -> String {
    let raw = compact(raw);
    let returns = ty(returns);
    // Preserve literal defaults, named-only parameters and generator stars.
    // Only the implicit receiver can be omitted. A comma in Result<T, E>
    // or a nested function type does not end the receiver.
    let mut depth = 0;
    let mut open = None;
    let mut skip = None;
    for token in u_syntax::lex_recovering(&raw) {
        match token.kind {
            TokenKind::LParen => {
                depth += 1;
                open.get_or_insert(token.span.end);
            }
            TokenKind::RParen => {
                depth -= 1;
                if depth == 0
                    && let Some(start) = open
                {
                    let start_args = if receiver {
                        skip.unwrap_or(token.span.start)
                    } else {
                        start
                    };
                    let mut args = raw[start_args..token.span.start]
                        .trim()
                        .trim_end_matches(',')
                        .trim_end();
                    if receiver && let Some(tail) = args.strip_prefix('/') {
                        args = tail.trim_start().trim_start_matches(',').trim_start();
                    }
                    let end = if positional && !args.is_empty() {
                        ", /"
                    } else {
                        ""
                    };
                    return format!("{}{args}{end}) -> {returns}", &raw[..start]);
                }
            }
            TokenKind::Comma if depth == 1 && skip.is_none() => skip = Some(token.span.end),
            TokenKind::Less if receiver && open.is_some() && skip.is_none() => depth += 1,
            TokenKind::Greater if receiver && open.is_some() && skip.is_none() => depth -= 1,
            _ => {}
        }
    }
    raw
}

/// A bound signature describes value.method(...). The qualified form
/// exposes its explicit first argument, including the owner's generics.
pub(super) fn qualified(signature: &str, owner: &str, receiver: Option<&str>) -> String {
    let head = signature
        .trim_start_matches("fn* ")
        .trim_start_matches("fn ");
    let Some((name, tail)) = head.split_once('(') else {
        return signature.to_owned();
    };
    let Some(receiver) = receiver else {
        return format!("{owner}::{head}");
    };
    // A callback may have a nested `) ->` before the separator, and
    // arbitrary default strings may contain a literal comma and slash.
    let positional = u_syntax::lex_recovering(tail).windows(2).any(|pair| {
        matches!(pair[0].kind, TokenKind::Comma) && matches!(pair[1].kind, TokenKind::Slash)
    });
    let first = if tail.starts_with(')') {
        format!("self: {receiver}, /")
    } else if positional {
        format!("self: {receiver}, ")
    } else {
        format!("self: {receiver}, /, ")
    };
    format!("{owner}::{}({first}{tail}", name.trim())
}

/// Return the complete, independently searchable forms in display order.
/// The declarations of ordinary functions and fixed-arity intrinsics are
/// already authoritative and go through declaration() instead.
pub(super) fn intrinsic(link: &str, name: &str, returns: &str) -> Vec<String> {
    let sorting = "*, key: fn(T) -> any = ..., reverse: bool = false";
    let single = |args: &str| vec![format!("fn {name}{args} -> {}", ty(returns))];
    let forms = |items: &[&str]| items.iter().map(|s| format!("fn {name}{s}")).collect();
    match link {
        "array.sort" | "array.as_sorted" | "array.to_sorted" | "array.is_sorted"
        | "array.asSorted" | "array.toSorted" | "array.isSorted" => single(&format!("({sorting})")),
        "sorted" => single(&format!("<T>(items: Iterable<T>, /, {sorting})")),
        "print" => {
            single(r#"(*values: any, sep: str = " ", end: str = "\n", flush: bool = false)"#)
        }
        "convert.int" => forms(&[
            "(value: any = 0, /) -> int",
            "(value: str, /, base: int = 10) -> int",
        ]),
        "convert.float" => single("(value: any = 0.0, /)"),
        "convert.bool" => single("(value: any = false, /)"),
        "convert.str" => single(r#"(value: any = "", /)"#),
        "abs" => forms(&[
            "(value: int, /) -> int",
            "(value: float, /) -> float",
            "(value: any, /) -> any",
        ]),
        "assert" => single(r#"(condition: bool, message: str = "assertion failed", /)"#),
        "range" => forms(&[
            "(end: int, *, step: int = 1) -> Iterator<int>",
            "(start: int, end: int, step: int = 1) -> Iterator<int>",
        ]),
        "iter" => forms(&[
            "<T>(items: Iterable<T>, /) -> Iterator<T>",
            "<T>(read: fn() -> T, sentinel: any, /) -> Iterator<T>",
        ]),
        "next" => forms(&[
            "<T>(iterator: Iterator<T>, /) -> T",
            "<T, F>(iterator: Iterator<T>, fallback: F, /) -> T | F",
        ]),
        "map" => forms(&[
            "<T, U>(function: fn(T) -> U, items: Iterable<T>, /, *, strict: bool = false) -> Iterator<U>",
            "<A, B, U>(function: fn(A, B) -> U, left: Iterable<A>, right: Iterable<B>, /, *, strict: bool = false) -> Iterator<U>",
            "(function: any, items: Iterable<any>, /, *others: Iterable<any>, strict: bool = false) -> Iterator<any>",
        ]),
        "filter" => forms(&[
            "<T>(predicate: fn(T) -> any, items: Iterable<T>, /) -> Iterator<T>",
            "<T>(predicate: (), items: Iterable<T>, /) -> Iterator<T>",
        ]),
        "enumerate" => single("<T>(items: Iterable<T>, /, start: int = 0)"),
        "batched" => single("<T>(items: Iterable<T>, n: int, *, strict: bool = false)"),
        "zip" => forms(&[
            "<A, B>(left: Iterable<A>, right: Iterable<B>, /, *, strict: bool = false) -> Iterator<(A, B)>",
            "<T>(items: Iterable<T>, /, *, strict: bool = false) -> Iterator<(T,)>",
            "(*iterables: Iterable<any>, strict: bool = false) -> Iterator<any>",
        ]),
        "reversed" => forms(&[
            "<T>(items: [T], /) -> Iterator<T>",
            "(text: str, /) -> Iterator<str>",
            "<A, B>(items: (A, B), /) -> Iterator<A | B>",
        ]),
        "sum" => forms(&[
            "(items: Iterable<int>, /, start: int = 0) -> int",
            "(items: Iterable<float>, /, start: int = 0) -> int | float",
            "(items: Iterable<int>, /, start: float) -> float",
            "(items: Iterable<float>, /, start: float) -> float",
        ]),
        "any_of" | "all_of" | "anyOf" | "allOf" => single("(items: Iterable<bool>, /)"),
        "min" | "max" => forms(&[
            "<T>(items: Iterable<T>, /, *, key: fn(T) -> any = ...) -> T",
            "<T, D>(items: Iterable<T>, /, *, default: D, key: fn(T) -> any = ...) -> T | D",
            "<T>(first: T, second: T, /, *rest: T, key: fn(T) -> any = ...) -> T",
        ]),
        "str.split" => forms(&[
            "(sep: () = (), maxSplit: int = -1) -> [str]",
            "(sep: str, maxSplit: int = -1) -> [str]",
        ]),
        "dict.get" => forms(&[
            "(key: K, /) -> V | ()",
            "<F>(key: K, fallback: F, /) -> V | F",
        ]),
        "dict.remove" => forms(&["(key: K, /) -> V | ()"]),
        "array.pop" => forms(&["() -> T | ()"]),
        _ => Vec::new(),
    }
}
