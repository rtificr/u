//! Normalize only trivia. Never manufacture whitespace within a token.
//! A string may contain physical line breaks, including CRLF.
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use u_syntax::{Token, TokenKind, lex};

/// Treat a complete f-string as one protected literal. Changing whitespace
/// inside debug fields would change output even if expression tokens matched.
fn format_tokens(source: &str) -> Result<Vec<Token>, String> {
    let tokens = lex("<format>", source).map_err(|error| error.to_string())?;
    if !tokens
        .iter()
        .any(|t| matches!(t.kind, TokenKind::FStringStart))
    {
        return Ok(tokens);
    }
    let mut result = Vec::with_capacity(tokens.len());
    let mut input = tokens.into_iter();
    while let Some(mut token) = input.next() {
        if matches!(token.kind, TokenKind::FStringStart) {
            let mut depth = 1;
            for inner in input.by_ref() {
                match inner.kind {
                    TokenKind::FStringStart => depth += 1,
                    TokenKind::FStringEnd => {
                        depth -= 1;
                        if depth == 0 {
                            token.span.end = inner.span.end;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if depth != 0 {
                return Err("unterminated formatted string".into());
            }
            token.kind = TokenKind::Str(String::new());
        }
        result.push(token);
    }
    Ok(result)
}

pub fn format_source(source: &str, indent: &str) -> Result<String, String> {
    if !indent.bytes().all(|b| b == b' ' || b == b'\t') || indent.len() > 32 {
        return Err("unsupported indentation".into());
    }
    let tokens = format_tokens(source)?;
    let mut result = String::with_capacity(source.len());
    let mut cursor = 0;
    // A leading member dot is a continuation. Remember the column of
    // each opener so multi-line calls in a chain also align when closed.
    let mut depth: Vec<(&TokenKind, usize)> = Vec::new();
    let mut index = 0;
    for raw in source.split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let end = cursor + line.len();
        let mut at_start = true;
        let starts_inside = tokens.get(index).is_some_and(|t| t.span.start < cursor);
        let mut ends_inside = false;
        let mut column = depth.last().map_or(0, |(_, n)| n + 1);
        let mut indent_level = column;
        let mut last_token_end = cursor;
        while let Some(token) = tokens.get(index).filter(|t| t.span.start <= end) {
            if token.span.end > end && matches!(token.kind, TokenKind::Str(_)) {
                ends_inside = true;
                break;
            }
            if !matches!(token.kind, TokenKind::Newline | TokenKind::Eof) {
                last_token_end = token.span.end;
            }
            match token.kind {
                TokenKind::Dot
                    if at_start && tokens.get(index + 1).is_some_and(|t| t.kind.is_word()) =>
                {
                    column += 1;
                    indent_level = column;
                    at_start = false;
                }
                TokenKind::LBrace | TokenKind::LBracket | TokenKind::LParen => {
                    if depth.len() >= 256 {
                        return Err("formatting nesting limit exceeded".into());
                    }
                    depth.push((&token.kind, column));
                    column += 1;
                    at_start = false;
                }
                TokenKind::RBrace | TokenKind::RBracket | TokenKind::RParen => {
                    let opener = depth.pop();
                    if !matches!(
                        (opener.map(|(kind, _)| kind), &token.kind),
                        (Some(TokenKind::LBrace), TokenKind::RBrace)
                            | (Some(TokenKind::LBracket), TokenKind::RBracket)
                            | (Some(TokenKind::LParen), TokenKind::RParen)
                    ) {
                        return Err("unmatched closing delimiter".into());
                    }
                    column = opener.unwrap().1;
                    if at_start {
                        indent_level = column;
                    }
                }
                _ => at_start = false,
            }
            index += 1;
        }
        let mut text = line;
        if !starts_inside {
            text = text.trim_start_matches([' ', '\t', '\x0c', '\r']);
        }
        if !ends_inside {
            text = if source[last_token_end..end].contains('#') {
                text.strip_suffix('\r').unwrap_or(text)
            } else {
                text.trim_end_matches([' ', '\t', '\x0c', '\r'])
            };
        }
        if !starts_inside && !text.is_empty() {
            for _ in 0..indent_level {
                result.push_str(indent);
            }
        }
        result.push_str(text);
        result.push('\n');
        cursor += raw.len();
    }
    if !depth.is_empty() {
        return Err("unclosed delimiter".into());
    }
    if result.is_empty() {
        result.push('\n');
    }
    let indented = format_tokens(&result)?;
    let result = crate::spacing::normalize(&result, &indented);
    // Defend against a future lexer change introducing another multiline literal.
    let after = format_tokens(&result)?;
    let significant = |t: &&u_syntax::Token| !matches!(t.kind, TokenKind::Eof | TokenKind::Newline);
    if !tokens
        .iter()
        .filter(significant)
        .map(|t| &source[t.span.clone()])
        .eq(after
            .iter()
            .filter(significant)
            .map(|t| &result[t.span.clone()]))
    {
        return Err("formatting would change program tokens".into());
    }
    Ok(result)
}

/// Do not follow directory or file symlinks when discovering project edits/tests.
pub fn source_files(root: &Path, interfaces: bool) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        match fs::symlink_metadata(&dir) {
            Ok(meta) if !meta.is_dir() => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
            _ => {}
        }
        if fs::symlink_metadata(dir.join("pyvenv.cfg")).is_ok_and(|meta| meta.is_file()) {
            continue;
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let file = entry.path();
            if kind.is_dir() {
                if matches!(
                    entry.file_name().to_str(),
                    Some(".git" | ".u" | ".venv" | "node_modules" | "__pycache__")
                ) || file.join("CACHEDIR.TAG").is_file()
                {
                    continue;
                }
                dirs.push(file);
            } else if kind.is_file()
                && (file.extension().is_some_and(|e| e == "u")
                    || (interfaces && file.extension().is_some_and(|e| e == "ui")))
            {
                files.push(file);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Stage every edit before replacing any original. Each replacement is atomic
/// on its own filesystem. Detect stale inputs instead of losing concurrent edits.
pub fn write_edits(edits: &[(PathBuf, String, String)]) -> io::Result<()> {
    let mut pending = Vec::new();
    for (path, original, formatted) in edits {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.permissions().readonly() {
            return Err(io::Error::other(format!(
                "cannot replace {}",
                path.display()
            )));
        }
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        tmp.write_all(formatted.as_bytes())?;
        tmp.as_file().set_permissions(meta.permissions())?;
        tmp.as_file().sync_all()?;
        pending.push((path, original, tmp));
    }
    for (path, original, _) in &pending {
        if fs::read(path)? != original.as_bytes() {
            return Err(io::Error::other(format!(
                "{} changed while formatting",
                path.display()
            )));
        }
    }
    for (path, _, tmp) in pending {
        tmp.persist(path)?;
    }
    Ok(())
}
