//! A small CLI shorthand. All other inputs go to uv's own PEP 508 parser.
use std::{ffi::OsString, path::Path};

fn distribution(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
}

pub(super) fn requirement(spec: &str) -> Option<String> {
    let (name, version) = spec.split_once('@')?;
    let base = if let Some((base, extras)) = name.split_once('[') {
        let extras = extras.strip_suffix(']')?;
        if !extras.split(',').all(|extra| distribution(extra.trim())) {
            return None;
        }
        base
    } else {
        name
    };
    if !distribution(base) {
        return None;
    }
    let compatible = version.starts_with('^');
    let tilde = version.starts_with('~');
    let version = version.strip_prefix(['^', '~']).unwrap_or(version);
    let version = version.strip_prefix('v').unwrap_or(version);
    let mut numbers = [0_u64; 3];
    let mut count = 0;
    for part in version.split('.') {
        if part.is_empty() || !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *numbers.get_mut(count)? = part.parse().ok()?;
        count += 1;
    }
    if Path::new(spec).exists() {
        return None;
    }
    if !compatible && !tilde {
        let wildcard = if count < 3 { ".*" } else { "" };
        return Some(format!("{name}=={version}{wildcard}"));
    }
    // The leftmost non-zero component determines the incompatible release.
    // All-zero prefixes advance their last specified component (^0.0 < 0.1).
    let bump = if tilde {
        // ~1 permits 1.x, while ~1.2 and ~1.2.3 both stay within 1.2.x.
        (count - 1).min(1)
    } else {
        numbers[..count]
            .iter()
            .position(|&n| n != 0)
            .unwrap_or(count - 1)
    };
    numbers[bump] = numbers[bump].checked_add(1)?;
    let upper = numbers[..=bump]
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".");
    Some(format!("{name}>={version},<{upper}"))
}

// uv 0.13 writes a named local index with its trailing slash on add and
// without it on lock. Pass the stable spelling so the first --locked sync
// succeeds. Preserve network URLs, filesystem roots and non-index values.
fn local_index(s: &str) -> Option<&str> {
    let (name, raw) = s.split_once('=')?;
    if name.is_empty() || !raw.starts_with("file://") || !raw.ends_with('/') {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    let path = url.path().trim_end_matches('/');
    if url.query().is_some()
        || url.fragment().is_some()
        || path.is_empty()
        || path.len() == 3 && path.ends_with(':')
    {
        return None;
    }
    Some(s.trim_end_matches('/'))
}

pub(super) fn add_args(args: &[OsString]) -> Vec<OsString> {
    let mut value = false;
    let mut index = false;
    let mut positional = false;
    args.iter()
        .map(|arg| {
            let Some(text) = arg.to_str() else {
                value = false;
                index = false;
                return arg.clone();
            };
            if index {
                index = false;
                return local_index(text).unwrap_or(text).into();
            } else if value {
                value = false;
            } else if text == "--" {
                positional = true;
            } else if !positional && matches!(text, "--index" | "--default-index") {
                index = true;
            } else if !positional
                && let Some((flag @ ("--index" | "--default-index"), raw)) = text.split_once('=')
                && let Some(local) = local_index(raw)
            {
                return format!("{flag}={local}").into();
            } else if !positional && text.starts_with('-') {
                // Protect paths and other verbatim option values. Never transform
                // text embedded in a flag (--index=...), a URL, or a requirement.
                value = matches!(
                    text,
                    "-r" | "--requirements"
                        | "--constraints"
                        | "--group"
                        | "--optional"
                        | "--extra"
                        | "--index-url"
                        | "--extra-index-url"
                        | "-i"
                        | "-f"
                        | "--find-links"
                        | "--config-file"
                        | "--cache-dir"
                        | "--branch"
                        | "--tag"
                        | "--rev"
                        | "--marker"
                        | "--keyring-provider"
                        | "--upgrade-package"
                        | "-P"
                        | "--upgrade-group"
                        | "--reinstall-package"
                );
            } else if let Some(spec) = requirement(text) {
                return spec.into();
            }
            arg.clone()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_local_indexes_have_a_stable_lock_spelling() {
        let args = [
            "--index",
            "lab=file:///tmp/with%20space//",
            "--default-index=lab=file:///wheels/",
            "torch@1.0.0",
        ]
        .map(OsString::from);
        assert_eq!(
            add_args(&args),
            [
                "--index",
                "lab=file:///tmp/with%20space",
                "--default-index=lab=file:///wheels",
                "torch==1.0.0"
            ]
        );
        for s in [
            "lab=file:///",
            "lab=file:///D:/",
            "lab=https://example.org/",
            "file:///a/",
            "lab=file:///tmp/?q=/",
        ] {
            assert!(local_index(s).is_none());
        }
    }

    #[test]
    fn exact_prefix_and_compatible_ranges() {
        for (input, expected) in [
            ("NumPy@2.3.1", "NumPy==2.3.1"),
            ("a.b-c_D@2.3", "a.b-c_D==2.3.*"),
            ("torch@2", "torch==2.*"),
            ("numpy@^2.0", "numpy>=2.0,<3"),
            ("requests[socks]@^2.32", "requests[socks]>=2.32,<3"),
            ("x[one, two]@v1.3.5", "x[one, two]==1.3.5"),
            ("x@~1", "x>=1,<2"),
            ("x@~1.2", "x>=1.2,<1.3"),
            ("x@~0.2.9", "x>=0.2.9,<0.3"),
            ("x@^0", "x>=0,<1"),
            ("x@^0.0", "x>=0.0,<0.1"),
            ("x@^0.3.4", "x>=0.3.4,<0.4"),
            ("x@^0.0.4", "x>=0.0.4,<0.0.5"),
        ] {
            assert_eq!(requirement(input).as_deref(), Some(expected), "{input}");
        }
    }

    #[test]
    fn preserve_urls_pep508_and_option_values() {
        for value in [
            "a@domain.com",
            "a@1.2rc1",
            "-x@1.2.3",
            "a@1.2.3.4",
            "a@^",
            "a@~",
            "a[]@^2",
            "a[--index]@^2",
            "a[extra,]@^1",
            "git+ssh://git@host/repo@1.2.3",
            "a @ https://host/file@1.2.3",
            "./data@1.2.3",
            "a[extra]>=1.2; sys_platform != 'win32'",
            "numpy==1.2.3",
        ] {
            assert!(requirement(value).is_none(), "{value}");
        }
        let input = ["-r", "data@1.2", "--dev", "a@1.2.3", "--index=foo@1.2"].map(OsString::from);
        assert_eq!(
            add_args(&input),
            ["-r", "data@1.2", "--dev", "a==1.2.3", "--index=foo@1.2"]
        );
    }
}
