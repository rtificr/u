//! Document snapshots use byte offsets internally and UTF-16 at the boundary.
//! A source change invalidates its line index, semantic index and inferred types
//! as one unit. Watch events must never replace an open snapshot.

use crate::index::{Index, Write};
use serde_json::{Value, json};
use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use url::Url;

pub fn path_to_uri(path: &Path) -> String {
    Url::from_file_path(path)
        .map(String::from)
        .unwrap_or_default()
}

pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    url.to_file_path().ok()
}

pub use u_project::canonical;

#[derive(Debug)]
struct Checkpoint {
    byte: usize,
    column: usize,
}

#[derive(Debug)]
pub struct Document {
    pub text: String,
    pub version: Option<i64>,
    /// Editor versions can repeat on reopen, while disk and inspected
    /// documents have no version. Item resolution needs unique identity.
    pub snapshot: u64,
    lines: Vec<usize>,
    checkpoints: Vec<Checkpoint>,
    index: OnceCell<Index>,
    pub diagnostics: Vec<Value>,
    /// Current compiler error offsets, independent of diagnostic publication.
    pub error_offsets: Vec<usize>,
    pub modules: HashMap<String, String>,
    pub interfaces: HashMap<String, String>,
    pub dependencies: HashSet<PathBuf>,
    pub graph_checked: bool,
    pub types: HashMap<(usize, usize), u_types::Type>,
    pub foreign: HashMap<usize, crate::python_inspect::Definition>,
    pub module_source: Option<PathBuf>,
}

impl Document {
    pub fn new(text: String, version: Option<i64>) -> Self {
        static NEXT_SNAPSHOT: AtomicU64 = AtomicU64::new(1);
        let (lines, checkpoints) = line_index(&text);
        Self {
            lines,
            checkpoints,
            text,
            version,
            snapshot: NEXT_SNAPSHOT.fetch_add(1, Ordering::Relaxed),
            index: OnceCell::new(),
            diagnostics: Vec::new(),
            error_offsets: Vec::new(),
            modules: HashMap::new(),
            interfaces: HashMap::new(),
            dependencies: HashSet::new(),
            graph_checked: false,
            types: HashMap::new(),
            foreign: HashMap::new(),
            module_source: None,
        }
    }

    pub fn index(&self) -> &Index {
        self.index.get_or_init(|| Index::new(&self.text, None))
    }

    /// A dependency change invalidates graph data even when this file's
    /// source and token index are unchanged. A broken manifest can prevent
    /// analysis from ever returning a replacement source for this document.
    pub fn clear_graph(&mut self) {
        self.graph_checked = false;
        self.modules.clear();
        self.interfaces.clear();
        self.types.clear();
        self.error_offsets.clear();
        self.dependencies.clear();
    }

    pub fn write(&self, id: usize, offset: usize) -> Option<&Write> {
        self.index()
            .flow
            .writes
            .get(&id)?
            .iter()
            .rev()
            .find(|write| {
                let after = write.scope.contains(&offset);
                let Some(element) = &write.element else {
                    return after;
                };
                if !after && !element.name.contains(&offset) {
                    return false;
                }
                // Parallel writes are atomic. A diagnostic on any target rules
                // out the whole assignment, even in an unchanged dependency.
                let first = self
                    .error_offsets
                    .partition_point(|&p| p < element.pattern.start);
                self.error_offsets
                    .get(first)
                    .is_none_or(|&p| p >= element.pattern.end)
            })
    }

    pub fn indexed(&self) -> bool {
        self.index.get().is_some()
    }

    pub fn set_index(&mut self, index: Index) {
        self.index = OnceCell::from(index);
    }

    pub fn apply_changes(&mut self, changes: &[Value], version: Option<i64>) -> bool {
        if let (Some(old), Some(new)) = (self.version, version)
            && new <= old
        {
            return false;
        }
        let mut next = Self::new(self.text.clone(), version.or(self.version));
        for change in changes {
            let Some(value) = change["text"].as_str() else {
                return false;
            };
            if let Some(range) = change.get("range") {
                let Some(r) = next.checked_range(range) else {
                    return false;
                };
                next.text.replace_range(r, value);
            } else {
                next.text = value.to_string();
            }
            (next.lines, next.checkpoints) = line_index(&next.text);
        }
        *self = next;
        true
    }

    pub fn line(&self, offset: usize) -> usize {
        self.lines
            .partition_point(|&i| i <= offset)
            .saturating_sub(1)
    }

    pub fn line_range(&self, line: usize) -> Range<usize> {
        let Some(&start) = self.lines.get(line) else {
            return self.text.len()..self.text.len();
        };
        let mut end = self.lines.get(line + 1).copied().unwrap_or(self.text.len());
        while end > start && matches!(self.text.as_bytes()[end - 1], b'\n' | b'\r') {
            end -= 1;
        }
        start..end
    }

    pub fn checked_offset(&self, position: &Value) -> Option<usize> {
        let line = usize::try_from(position["line"].as_u64()?).ok()?;
        let col = usize::try_from(position["character"].as_u64()?).ok()?;
        if line >= self.lines.len() {
            return None;
        }
        let range = self.line_range(line);
        let start = self.checkpoints.partition_point(|p| p.byte < range.start);
        let end = self.checkpoints.partition_point(|p| p.byte <= range.end);
        let points = &self.checkpoints[start..end];
        let count = points.partition_point(|p| p.column <= col);
        let (base, mut units) = points[..count]
            .last()
            .map_or((range.start, 0), |p| (p.byte, p.column));
        let slice = &self.text[base..points.get(count).map_or(range.end, |p| p.byte)];
        if slice.is_ascii() {
            return Some(base + (col - units).min(slice.len()));
        }
        for (i, ch) in slice.char_indices() {
            if units == col {
                return Some(base + i);
            }
            units += ch.len_utf16();
            if units > col {
                return None;
            }
        }
        Some(range.end)
    }

    pub fn checked_range(&self, range: &Value) -> Option<Range<usize>> {
        let start = self.checked_offset(&range["start"])?;
        let end = self.checked_offset(&range["end"])?;
        (start <= end).then_some(start..end)
    }

    pub fn coordinates(&self, offset: usize) -> (usize, usize) {
        let line = self.line(offset);
        let range = self.line_range(line);
        let offset = self.text.floor_char_boundary(offset.min(range.end));
        let n = self.checkpoints.partition_point(|p| p.byte <= offset);
        let (base, units) = self.checkpoints[..n]
            .last()
            .filter(|p| p.byte >= range.start)
            .map_or((range.start, 0), |p| (p.byte, p.column));
        let slice = &self.text[base..offset];
        (
            line,
            units
                + if slice.is_ascii() {
                    slice.len()
                } else {
                    slice.encode_utf16().count()
                },
        )
    }

    pub fn position(&self, offset: usize) -> Value {
        let (line, col) = self.coordinates(offset);
        json!({"line":line,"character":col})
    }

    pub fn range(&self, range: Range<usize>) -> Value {
        json!({"start":self.position(range.start),"end":self.position(range.end)})
    }

    pub fn full_range(&self) -> Value {
        self.range(0..self.text.len())
    }
}

fn line_index(text: &str) -> (Vec<usize>, Vec<Checkpoint>) {
    let mut offsets = vec![0];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' || (b == b'\r' && text.as_bytes().get(i + 1) != Some(&b'\n')) {
            offsets.push(i + 1);
        }
    }
    // Bound prefix work even for a single long line with mixed UTF-8.
    let mut points = Vec::new();
    for (line, &start) in offsets.iter().enumerate() {
        let end = offsets.get(line + 1).copied().unwrap_or(text.len());
        if end - start <= 256 {
            continue;
        }
        let (mut column, mut prev) = (0, 0);
        for (offset, ch) in text[start..end].char_indices() {
            if offset - prev >= 256 {
                points.push(Checkpoint {
                    byte: start + offset,
                    column,
                });
                prev = offset;
            }
            column += ch.len_utf16();
        }
    }
    (offsets, points)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoints_round_trip_long_unicode_lines() {
        let line = "🦋aλ".repeat(200);
        let doc = Document::new(format!("{line}\r\n{line}\n"), Some(1));
        for (offset, ch) in doc.text.char_indices() {
            if ch != '\n' {
                assert_eq!(doc.checked_offset(&doc.position(offset)), Some(offset));
            }
        }
        assert_eq!(doc.checked_offset(&json!({"line":1,"character":401})), None);
    }

    #[test]
    fn positions_use_utf16_and_changes_preserve_utf8_boundaries() {
        let mut doc = Document::new("let 😀 = 1\r\né\n".into(), Some(1));
        assert_eq!(
            doc.checked_offset(&json!({"line":0,"character":6})),
            Some(8)
        );
        assert_eq!(doc.checked_offset(&json!({"line":0,"character":5})), None);
        assert_eq!(
            doc.checked_offset(&json!({"line":0,"character":5000})),
            Some(12)
        );
        assert_eq!(doc.position(13), json!({"line":0,"character":10}));
        assert_eq!(doc.position(16), json!({"line":1,"character":1}));
        assert!(doc.apply_changes(&[json!({"range":{"start":{"line":0,"character":4},"end":{"line":0,"character":6}},"text":"name"})],Some(2)));
        assert_eq!(doc.text, "let name = 1\r\né\n");
        assert_eq!(doc.position(8), json!({"line":0,"character":8}));
        assert!(!doc.apply_changes(&[json!({"text":"discard"})], Some(1)));
        assert_eq!(doc.text, "let name = 1\r\né\n");
    }

    #[test]
    fn file_uris_escape_unicode_reserved_and_percent_literal() {
        let path = std::env::temp_dir().join("dir # %20 ¿☺.ui");
        let uri = path_to_uri(&path);
        assert!(uri.contains("%23") && uri.contains("%2520") && uri.contains("%20"));
        assert_eq!(file_uri_to_path(&uri), Some(path));
        assert_eq!(file_uri_to_path("python://m"), None);
    }
}
