//! Show the user-facing call form. The intrinsic declarations give the
//! primary contract, while the checker also accepts optional arguments,
//! variadic inputs and special overloads.
use u_syntax::TokenKind;

/// The lexer skips comments but preserves literal '#' characters. Rebuild
/// signatures with comments removed from the gaps between adjacent tokens.
pub(super) fn without_comments(raw: &str) -> String {
    if !raw.contains('#') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut end = 0;
    for token in u_syntax::lex_recovering(raw) {
        let gap = &raw[end..token.span.start];
        if gap.contains('#') {
            out.push(' ');
        } else {
            out.push_str(gap);
        }
        end = token.span.end;
        out.push_str(&raw[token.span]);
    }
    out.trim_end().to_owned()
}

pub(super) fn declaration(
    raw: &str,
    returns: &str,
    receiver: bool,
    intrinsic: Option<&str>,
) -> String {
    let returns = returns.replace(',', ", ").replace(",  ", ", ");
    if let Some(name) = intrinsic
        && let Some(sig) = overload(name, &returns)
    {
        return sig;
    }
    // Token boundaries preserve literal defaults, nested function types,
    // named-only parameters and generator stars in the user's declaration.
    let mut depth = 0;
    let mut open = None;
    let mut skip = None;
    for token in u_syntax::lex_recovering(raw) {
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
                    let mut args = raw[start_args..token.span.start].trim();
                    // A positional-only separator immediately after a bound
                    // receiver has no remaining parameters to its left.
                    if receiver && let Some(tail) = args.strip_prefix('/') {
                        args = tail.trim_start().trim_start_matches(',').trim_start();
                    }
                    let end = if intrinsic.is_some() && !args.is_empty() {
                        ", /"
                    } else {
                        ""
                    };
                    return format!("{}{args}{end}) -> {returns}", &raw[..start]);
                }
            }
            TokenKind::Comma if depth == 1 && skip.is_none() => {
                skip = Some(token.span.end);
            }
            // A comma in Result<T, E> belongs to the type. Only the receiver
            // can be omitted here, so track its generic arguments as well.
            TokenKind::Less if receiver && open.is_some() && skip.is_none() => depth += 1,
            TokenKind::Greater if receiver && open.is_some() && skip.is_none() => depth -= 1,
            _ => {}
        }
    }
    raw.trim().to_owned()
}

fn overload(intrinsic: &str, returns: &str) -> Option<String> {
    let sorting = "*, key: fn(T) -> any = ..., reverse: bool = false";
    let head = match intrinsic {
        "array.sort" | "array.as_sorted" | "array.to_sorted" | "array.is_sorted" => {
            let name = intrinsic.strip_prefix("array.")?;
            return Some(format!("fn {name}({sorting}) -> {returns}"));
        }
        "sorted" => {
            return Some(format!(
                "fn sorted<T>(items: Iterable<T>, /, {sorting}) -> [T]"
            ));
        }
        "print" => r#"print(*values: any, sep: str = " ", end: str = "\n", flush: bool = false)"#,
        "convert.int" => "int(value: any = 0, /, base: int = 10)",
        "convert.float" => "float(value: any = 0.0, /)",
        "convert.bool" => "bool(value: any = false, /)",
        "convert.str" => r#"str(value: any = "", /)"#,
        "assert" => "assert(condition: bool, message: str = ..., /)",
        "range" => {
            "range(end: int, *, step: int = 1) -> Iterator<int>\nfn range(start: int, end: int, step: int = 1)"
        }
        "iter" => {
            "iter<T>(items: Iterable<T>, /) -> Iterator<T>\nfn iter<T>(read: fn() -> T, sentinel: any, /)"
        }
        "next" => return Some("fn next<T>(iterator: Iterator<T>, /) -> T\nfn next<T, F>(iterator: Iterator<T>, fallback: F, /) -> T | F".into()),
        "map" => "map<T, U>(function: fn(T) -> U, items: Iterable<T>, /, *, strict: bool = false) -> Iterator<U>\nfn map<A, B, U>(function: fn(A, B) -> U, left: Iterable<A>, right: Iterable<B>, /, *, strict: bool = false)",
        "filter" => "filter<T>(predicate: fn(T) -> any, items: Iterable<T>, /) -> Iterator<T>\nfn filter<T>(predicate: (), items: Iterable<T>, /)",
        "enumerate" => "enumerate<T>(items: Iterable<T>, /, start: int = 0)",
        "batched" => "batched<T>(items: Iterable<T>, n: int, *, strict: bool = false)",
        "zip" => "zip<A, B>(left: Iterable<A>, right: Iterable<B>, /, *, strict: bool = false)",
        "sum" => "sum<T>(items: Iterable<T>, /, start: any = 0)",
        "min" | "max" => {
            return Some(format!(
                "fn {intrinsic}<T>(items: Iterable<T>, /, *, key: fn(T) -> any = ...) -> T\nfn {intrinsic}<T, D>(items: Iterable<T>, /, *, default: D, key: fn(T) -> any = ...) -> T | D\nfn {intrinsic}<T>(first: T, second: T, /, *rest: T, key: fn(T) -> any = ...) -> T"
            ));
        }
        "str.split" => "split(sep: str | () = (), maxsplit: int = -1)",
        "dict.get" => {
            return Some("fn get(key: K, /) -> any\nfn get<F>(key: K, fallback: F, /) -> V | F".into());
        }
        _ => return None,
    };
    Some(format!("fn {head} -> {returns}"))
}
