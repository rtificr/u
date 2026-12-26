//! Read U documentation comments at parser-provided declaration boundaries.
//! Ordinary comments (including license notices) stay out of the public API.
use crate::Span;

#[derive(Default, Debug, Eq, PartialEq)]
pub struct Documentation {
    pub text: String,
    pub effects: Vec<String>,
    pub related: Vec<String>,
    pub alias: Option<String>,
    /// Byte ranges in the source for each explicit `@see` or `@alias` name.
    pub links: Vec<Span>,
}

fn content<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    let tail = line.trim_start().strip_prefix(marker)?;
    if tail.starts_with('!') && marker == "##" {
        return None;
    }
    Some(tail.strip_prefix(' ').unwrap_or(tail).trim_end())
}

/// Read a contiguous block of `##` comments above a declaration. Pass the
/// start of its first decorator when available. A blank source line ends it.
pub fn documentation(text: &str, offset: usize) -> Option<Documentation> {
    let before = text.get(..offset)?;
    let (above, prefix) = before.rsplit_once('\n')?;
    if !matches!(prefix.trim(), "" | "pub") {
        return None;
    }
    let mut lines = above.rsplit('\n').peekable();
    // Some editor ranges begin at the keyword, after a single-line decorator.
    // The parser normally supplies the exact first decorator offset.
    while let Some(line) = lines.peek() {
        let line = line.trim();
        if line == "pub" || line.starts_with('@') || line.starts_with("pub @") {
            lines.next();
        } else {
            break;
        }
    }
    let mut block: Vec<_> = lines.map_while(|line| content(line, "##")).collect();
    block.reverse();
    parse(text, block)
}

/// Leading `##!` lines describe the module itself.
pub fn module_documentation(text: &str) -> Option<Documentation> {
    let lines = text.lines().skip_while(|line| {
        let line = line.trim_start();
        line.is_empty() || (line.starts_with('#') && !line.starts_with("##"))
    });
    parse(text, lines.map_while(|line| content(line, "##!")))
}

/// Markdown for hovers and completion documentation.
pub fn doc_comment(text: &str, offset: usize) -> Option<String> {
    documentation(text, offset).map(|doc| doc.text)
}

fn opening_fence(line: &str) -> Option<(char, usize)> {
    let line = line.trim_start();
    let marker @ ('`' | '~') = line.chars().next()? else {
        return None;
    };
    let width = line.len() - line.trim_start_matches(marker).len();
    (width >= 3).then_some((marker, width))
}

fn parse<'a>(source: &'a str, lines: impl IntoIterator<Item = &'a str>) -> Option<Documentation> {
    // All tokens below are subslices of source. Preserve their actual byte
    // positions, even for repeated names, CRLF and multibyte indentation.
    let span = |name: &str| {
        let start = name.as_ptr().addr() - source.as_ptr().addr();
        start..start + name.len()
    };
    let mut docs = Documentation::default();
    let mut paragraphs = Vec::new();
    let mut fence = None;
    for line in lines {
        if let Some((marker, width)) = fence {
            let candidate = line.trim();
            if candidate.len() >= width && candidate.trim_start_matches(marker).is_empty() {
                fence = None;
            }
        } else if let Some(open) = opening_fence(line) {
            fence = Some(open);
        } else if let Some(names) = line.strip_prefix("@effect ") {
            docs.effects.extend(
                names
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
            continue;
        } else if let Some(names) = line.strip_prefix("@see ") {
            for name in names.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                docs.links.push(span(name));
                docs.related.push(name.to_owned());
            }
            continue;
        } else if let Some(name) = line.strip_prefix("@alias ") {
            let name = name.trim();
            if !name.is_empty() {
                docs.links.push(span(name));
            }
            docs.alias = Some(name.to_owned());
            continue;
        }
        paragraphs.push(line);
    }
    docs.text = paragraphs.join("\n").trim().to_owned();
    (docs != Documentation::default()).then_some(docs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documentation_fences_allow_shorter_literals_and_longer_closers() {
        for close in ["````", "`````", "~~~~", "~~~~~"] {
            let open = &close[..4];
            let literal = &close[..3];
            let text = format!(
                "##! Module\n##! {open}u\n##! {literal}\n##! @see hidden\n##! @alias literal\n##! {close}\n##! @effect Reads\n##! @see visible\n",
            );
            let docs = module_documentation(&text).unwrap();
            assert!(docs.text.contains("@see hidden\n@alias literal"));
            assert_eq!(docs.alias, None);
            assert_eq!(docs.effects, ["Reads"]);
            assert_eq!(docs.related, ["visible"]);
            assert_eq!(docs.links.len(), 1);
            assert_eq!(&text[docs.links[0].clone()], "visible");
        }
    }

    #[test]
    fn documentation_links_preserve_exact_source_spans_and_skip_examples() {
        let text = concat!(
            "# License β\r\n##! Geometry\r\n##! @see   Point.α ,  origin\r\n",
            "##! ~~~u\r\n##! @alias ignored\r\n##! ~~~\r\n",
            "    ## Example 📐\r\n    ## ```u\r\n    ## @see origin\r\n    ## ```\r\n",
            "    ## @alias  Point.α  \r\n    ## @see origin, , Point.α\r\n    @tag\r\n    fn f() {}",
        );
        let module = module_documentation(text).unwrap();
        let item = documentation(text, text.find("@tag").unwrap()).unwrap();
        assert_eq!(module.related, ["Point.α", "origin"]);
        assert_eq!(module.alias, None);
        assert_eq!(item.related, ["origin", "Point.α"]);
        assert_eq!(item.alias.as_deref(), Some("Point.α"));
        let names = |doc: &Documentation| {
            doc.links
                .iter()
                .map(|s| &text[s.clone()])
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&module), ["Point.α", "origin"]);
        assert_eq!(names(&item), ["Point.α", "origin", "Point.α"]);
        assert_eq!(item.links[1].start, text.rfind("origin").unwrap());
        assert_eq!(item.links[2].start, text.rfind("Point.α").unwrap());
    }

    #[test]
    fn comments_follow_visibility_and_decorators_without_leaking_neighbors() {
        let text = "# private article\n##! Module β\n\n    ## Doubles x.\r\n    ##\r\n    ## ```u\r\n    ##     let x = 2\r\n    ## @see hidden\n    ## ```\n    ## @see a, b\n    ## @effect Computes\n    @tag\n    pub fn f() {}\n";
        assert_eq!(module_documentation(text).unwrap().text, "Module β");
        let docs = documentation(text, text.find("@tag").unwrap()).unwrap();
        assert_eq!(
            docs.text,
            "Doubles x.\n\n```u\n    let x = 2\n@see hidden\n```"
        );
        assert_eq!(docs.related, ["a", "b"]);
        assert_eq!(docs.effects, ["Computes"]);
        assert_eq!(
            doc_comment(text, text.find("fn f").unwrap()).unwrap(),
            docs.text
        );
        for text in [
            "## separated\n\nfn",
            "# internal\nfn",
            "##! module\nfn",
            "## other\nlet a = 0; fn",
        ] {
            assert!(doc_comment(text, text.len() - 2).is_none());
        }
    }
}
