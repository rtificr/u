//! Canonical source declarations shared by tooling, checking and execution.
//! The only inputs to the cache are this build's bundled library files.
mod names;
use crate::{CallArg, Program, Span, Stmt};
pub use names::{CORE_ALIASES, canonical_name, legacy_operator, renamed_member};
use std::collections::HashSet;
use std::sync::LazyLock;

macro_rules! sources {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../../../stdlib/core/", $name)))),*]
    };
}

pub const CORE_SOURCES: &[(&str, &str)] = sources![
    "prelude.u",
    "primitives.u",
    "interfaces.u",
    "option.u",
    "result.u",
    "array.u",
    "dict.u",
    "str.u",
];

pub fn core_programs() -> &'static [(&'static str, Program)] {
    static PROGRAMS: LazyLock<Vec<(&str, Program)>> = LazyLock::new(|| {
        CORE_SOURCES
            .iter()
            .map(|&(name, text)| {
                let program = crate::parse(name, text).unwrap_or_else(|error| {
                    panic!("invalid bundled core declaration in {name}: {error}")
                });
                (name, program)
            })
            .collect()
    });
    &PROGRAMS
}

/// A link must name an actual declaration, in its declared owner, with the
/// declared signature. Bodies, renames and stacked decorators cannot be
/// silently dropped during intrinsic installation.
pub fn validate_lang_link(statement: &Stmt, owner: Option<&str>) -> Result<(), String> {
    let (link, decorators) = match statement {
        Stmt::Def {
            lang: Some(link),
            decorators,
            ..
        }
        | Stmt::Class {
            lang: Some(link),
            decorators,
            ..
        }
        | Stmt::Let {
            lang: Some(link),
            decorators,
            ..
        } => (link, decorators),
        _ => return Ok(()),
    };
    if decorators.len() != 1 || decorators[0].name != "lang" {
        return Err("`@lang` must appear alone".into());
    }
    let matches = |expected: &Stmt| match (statement, expected) {
        (
            Stmt::Def {
                name,
                params,
                type_params,
                return_type,
                body,
                ..
            },
            Stmt::Def {
                name: expected_name,
                params: expected_params,
                type_params: generics,
                return_type: result,
                lang: Some(expected_link),
                ..
            },
        ) => {
            expected_link == link
                && name == expected_name
                && params.len() == expected_params.len()
                && type_params == generics
                && return_type == result
                && body.span.is_empty()
                && params.iter().zip(expected_params).all(|(a, b)| {
                    a.name == b.name && a.annotation == b.annotation && a.default.is_none()
                })
        }
        (
            Stmt::Class {
                name,
                type_params,
                superclass: None,
                body,
                ..
            },
            Stmt::Class {
                name: expected_name,
                type_params: generics,
                lang: Some(expected_link),
                ..
            },
        ) => {
            expected_link == link
                && name == expected_name
                && type_params == generics
                && body.iter().all(|member| {
                    matches!(member, Stmt::Def { lang: Some(_), .. })
                        && validate_lang_link(member, Some(name)).is_ok()
                })
        }
        _ => false,
    };
    let valid = core_programs().iter().flat_map(|(_,p)| &p.items).any(|item| match owner {
        None => matches(item),
        Some(owner) => matches!(item, Stmt::Class { name, body, .. } if name == owner && body.iter().any(matches)),
    });
    if valid {
        Ok(())
    } else {
        Err(format!(
            "unknown or incompatible `@lang(\"{link}\")` declaration for this owner"
        ))
    }
}

/// A call always evaluates arguments in source order. Positional values
/// bind the first N formals before any labels are resolved.
pub fn validate_argument_labels(args: &[CallArg]) -> Result<(), (Span, String)> {
    if args.len() < 2 {
        return Ok(());
    }
    // A small call's labels fit in a few direct comparisons. Bound that
    // scan independently of the input size, then index larger signatures.
    let mut labels = None;
    let mut keyword_section = false;
    for (index, arg) in args.iter().enumerate() {
        if arg.spread == Some(crate::Spread::Keyword) {
            keyword_section = true;
        } else if let Some(name) = &arg.name {
            keyword_section = true;
            let duplicate = if args.len() <= 8 {
                args[..index].iter().any(|earlier| {
                    earlier.spread != Some(crate::Spread::Keyword)
                        && earlier.name.as_ref() == Some(name)
                })
            } else {
                !labels.get_or_insert_with(HashSet::new).insert(name)
            };
            if duplicate {
                return Err((
                    arg.span.clone(),
                    format!("duplicate named argument `{name}`"),
                ));
            }
        } else if keyword_section {
            return Err((
                arg.span.clone(),
                "positional arguments must precede named arguments".into(),
            ));
        }
    }
    Ok(())
}
