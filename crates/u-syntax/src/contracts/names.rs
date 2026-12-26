//! Spelling compatibility is scoped to a particular bundled declaration.
//! Never rewrite a user's identifier, a Python attribute or a foreign symbol.
macro_rules! aliases {
    ($($owner:literal { $($old:literal => $new:literal,)* })*) => {
        /// (Standard library owner, historical spelling, public name).
        pub const CORE_ALIASES: &[(&str, &str, &str)] = &[
            $($(($owner, $old, $new),)*)*
        ];

        /// A migration is only valid for this standard type or module.
        pub fn renamed_member(owner: &str, name: &str) -> Option<&'static str> {
            match owner {
                $($owner => match name {
                    $($old => Some($new),)*
                    _ => None,
                },)*
                _ => None,
            }
        }
        pub fn canonical_name<'a>(owner: &str, name: &'a str) -> &'a str {
            renamed_member(owner, name).unwrap_or(name)
        }
    };
}

aliases! {
    "prelude" {
        "any_of" => "anyOf",
        "all_of" => "allOf",
        "is_some" => "isSome",
        "is_none" => "isNone",
        "option_or" => "optionOr",
        "is_ok" => "isOk",
        "is_err" => "isErr",
        "result_or" => "resultOr",
    }
    "Array" {
        "is_empty" => "isEmpty",
        "index_of" => "indexOf",
        "find_index" => "findIndex",
        "get_option" => "getOption",
        "pop_option" => "popOption",
        "remove_at" => "removeAt",
        "remove_at_option" => "removeAtOption",
        "as_sorted" => "asSorted",
        "to_sorted" => "toSorted",
        "is_sorted" => "isSorted",
        "as_reversed" => "asReversed",
        "to_reversed" => "toReversed",
        "shallow_copy" => "shallowCopy",
        "deep_copy" => "deepCopy",
        "index" => "indexOf",
        "remove" => "removeAt",
        "removeOption" => "removeAtOption",
    }
    "Dict" {
        "is_empty" => "isEmpty",
        "contains_key" => "containsKey",
        "get_option" => "getOption",
        "get_or" => "getOr",
        "get_or_insert" => "getOrInsert",
        "remove_option" => "removeOption",
        "to_keys" => "toKeys",
        "as_values" => "asValues",
        "to_values" => "toValues",
        "as_items" => "asItems",
        "to_items" => "toItems",
        "shallow_copy" => "shallowCopy",
        "deep_copy" => "deepCopy",
        "keys" => "toKeys",
        "setdefault" => "getOrInsert",
    }
    "Option" {
        "is_some" => "isSome",
        "is_none" => "isNone",
        "or_else" => "orElse",
        "unwrap_or" => "unwrapOr",
        "and_then" => "andThen",
        "unwrap_or_else" => "unwrapOrElse",
    }
    "Result" {
        "is_ok" => "isOk",
        "is_err" => "isErr",
        "map_err" => "mapErr",
        "and_then" => "andThen",
        "or_else" => "orElse",
        "unwrap_or" => "unwrapOr",
        "unwrap_or_else" => "unwrapOrElse",
    }
    "str" {
        "is_empty" => "isEmpty",
        "starts_with" => "startsWith",
        "ends_with" => "endsWith",
        "to_trimmed" => "toTrimmed",
        "to_lowercase" => "toLowercase",
        "to_uppercase" => "toUppercase",
        "to_replaced" => "toReplaced",
        "split_lines" => "splitLines",
        "splitlines" => "splitLines",
        "strip" => "toTrimmed",
        "lower" => "toLowercase",
        "upper" => "toUppercase",
        "startswith" => "startsWith",
        "endswith" => "endsWith",
        "replace" => "toReplaced",
    }
    "int" {
        "floordiv" => "floorDiv",
        "bitand" => "bitAnd",
        "bitor" => "bitOr",
        "bitxor" => "bitXor",
    }
    "float" {
        "floordiv" => "floorDiv",
    }
    "bool" {
        "bitand" => "bitAnd",
        "bitor" => "bitOr",
        "bitxor" => "bitXor",
    }
    "FloorDiv" {
        "floordiv" => "floorDiv",
    }
    "BitAnd" {
        "bitand" => "bitAnd",
    }
    "BitOr" {
        "bitor" => "bitOr",
    }
    "BitXor" {
        "bitxor" => "bitXor",
    }
    "MatMul" {
        "matmul" => "matMul",
    }
    "python" {
        "Ellipsis" => "ellipsis",
        "import_module" => "importModule",
        "run_async" => "runAsync",
        "with_context" => "withContext",
        "try_call" => "tryCall",
        "as_function" => "asFunction",
        "get_raw" => "getRaw",
        "item_raw" => "itemRaw",
        "call_raw" => "callRaw",
        "invoke_raw" => "invokeRaw",
        "try_call_raw" => "tryCallRaw",
        "callback_raw" => "callbackRaw",
        "iter_raw" => "iterRaw",
        "context_raw" => "contextRaw",
        "get_or" => "getOr",
        "set_item" => "setItem",
        "set_attr" => "setAttr",
        "try_next" => "tryNext",
        "isinstance" => "isInstance",
        "matmul" => "matMul",
        "slice_range" => "sliceRange",
    }
}

/// Old user implementations of the built-in operator interfaces are valid.
pub fn legacy_operator(name: &str) -> Option<&'static str> {
    match name {
        "floorDiv" => Some("floordiv"),
        "bitAnd" => Some("bitand"),
        "bitOr" => Some("bitor"),
        "bitXor" => Some("bitxor"),
        "matMul" => Some("matmul"),
        _ => None,
    }
}
