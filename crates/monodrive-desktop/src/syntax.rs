//! Code split into the syntax kinds `app/palettes.blood` colors, computed off
//! the UI thread so theme or palette changes need no new read.

use serde::Serialize;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;
use syntect::easy::ScopeRangeIterator;
use syntect::highlighting::ScopeSelectors;
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

/// Beyond this, text stays plain: coloring walks the whole of it.
const LIMIT: usize = 512 * 1024;
pub(crate) const MAX_LINES: usize = 200_000;
pub(crate) const MAX_LINE_CHARS: usize = 1_000_000;

/// Indices into `Swatch.syntax` in `app/palettes.blood`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyntaxKind {
    Keyword = 0,
    Callable = 1,
    String = 2,
    Type = 3,
    Tag = 4,
    Number = 5,
    Comment = 6,
    Property = 7,
    Meta = 8,
    Invalid = 9,
    Heading = 10,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ColorSpan {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) kind: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct StyledLine {
    pub(crate) text: String,
    pub(crate) spans: Vec<ColorSpan>,
    /// Non-zero seed when a `.env` secret was redacted after `text`.
    pub(crate) hidden: u64,
}

const KINDS: &[(&str, Option<SyntaxKind>)] = &[
    ("comment", Some(SyntaxKind::Comment)),
    (
        "string, markup.raw, support.constant.property-value",
        Some(SyntaxKind::String),
    ),
    (
        "constant.numeric, keyword.other.unit",
        Some(SyntaxKind::Number),
    ),
    (
        "constant.language, variable.language",
        Some(SyntaxKind::Keyword),
    ),
    ("keyword, storage", Some(SyntaxKind::Keyword)),
    ("keyword.operator", None),
    (
        "entity.name.function, support.function, variable.function",
        Some(SyntaxKind::Callable),
    ),
    (
        "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, \
         entity.name.trait, entity.name.interface, entity.name.namespace, \
         entity.name.table, entity.other.inherited-class, support.type, support.class",
        Some(SyntaxKind::Type),
    ),
    ("entity.name.tag", Some(SyntaxKind::Tag)),
    (
        "entity.other.attribute-name, variable.other.member, variable.other.property, \
         support.type.property-name, meta.object-literal.key, meta.mapping.key string",
        Some(SyntaxKind::Property),
    ),
    (
        "meta.annotation, meta.attribute, meta.decorator, meta.preprocessor",
        Some(SyntaxKind::Meta),
    ),
    ("invalid", Some(SyntaxKind::Invalid)),
    ("markup.heading", Some(SyntaxKind::Heading)),
];

fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(two_face::syntax::extra_newlines)
}

fn kinds() -> &'static [(ScopeSelectors, Option<SyntaxKind>)] {
    static KINDS_PARSED: OnceLock<Vec<(ScopeSelectors, Option<SyntaxKind>)>> = OnceLock::new();
    KINDS_PARSED.get_or_init(|| {
        KINDS
            .iter()
            .map(|(selector, kind)| (selector.parse().expect("a valid selector"), *kind))
            .collect()
    })
}

fn alias(name: &str) -> &str {
    match name {
        "jsx" => "tsx",
        "mjs" | "cjs" => "js",
        "jsonc" => "json",
        "shell" | "console" | "zsh" => "sh",
        other => other,
    }
}

/// Colors `text` using the grammar inferred from `path` or its `#!` first line,
/// bounded to `MAX_LINES` lines and `MAX_LINE_CHARS` chars per line.
pub(crate) fn file(text: &str, path: &Path) -> (Vec<StyledLine>, bool) {
    let set = syntaxes();
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let syntax = set
        .find_syntax_by_extension(&name)
        .or_else(|| set.find_syntax_by_extension(alias(&extension)))
        .or_else(|| {
            text.lines()
                .next()
                .and_then(|first| set.find_syntax_by_first_line(first))
        });
    bounded_lines(text, syntax, None)
}

/// Colors a `.env` file, hiding values after `=` unless `secrets` is `None`.
pub(crate) fn env(text: &str, secrets: Option<&[Option<Range<usize>>]>) -> (Vec<StyledLine>, bool) {
    bounded_lines(text, syntaxes().find_syntax_by_name("DotENV"), secrets)
}

/// Colors a Markdown fenced code block over the whole of `text`.
pub(crate) fn fence(text: &str, info: &str) -> Vec<ColorSpan> {
    let tag = info
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '{'))
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let syntax = (!tag.is_empty())
        .then(|| syntaxes().find_syntax_by_token(alias(&tag)))
        .flatten();
    let mut all = Vec::new();
    each_line(text, syntax, |start, _, spans| {
        all.extend(spans.into_iter().map(|s| ColorSpan {
            start: start + s.start,
            end: start + s.end,
            kind: s.kind,
        }));
    });
    all
}

fn bounded_lines(
    text: &str,
    syntax: Option<&SyntaxReference>,
    secrets: Option<&[Option<Range<usize>>]>,
) -> (Vec<StyledLine>, bool) {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mut out = Vec::new();
    let mut cut = false;
    let mut index = 0usize;
    each_line(text, syntax, |_, line, spans| {
        if index >= MAX_LINES {
            cut = true;
            index += 1;
            return;
        }
        let secret = secrets
            .and_then(|ranges| ranges.get(index))
            .and_then(Option::as_ref);
        let (visible, hidden) = match secret {
            Some(range) => {
                let prefix = &line[..range.start.min(line.len())];
                let mut hasher = DefaultHasher::new();
                (index, prefix).hash(&mut hasher);
                (prefix, hasher.finish() | 1)
            }
            None => (line, 0),
        };
        let (shown, line_cut) = truncate_chars(visible, MAX_LINE_CHARS);
        cut |= line_cut;
        let max_bytes = shown.len();
        let clamped_spans = spans
            .into_iter()
            .filter(|s| s.start < max_bytes)
            .map(|s| ColorSpan {
                start: s.start,
                end: s.end.min(max_bytes),
                kind: s.kind,
            })
            .filter(|s| s.start < s.end)
            .collect();
        out.push(StyledLine {
            text: shown.to_string(),
            spans: clamped_spans,
            hidden,
        });
        index += 1;
    });
    (out, cut)
}

fn truncate_chars(line: &str, max_chars: usize) -> (&str, bool) {
    match line.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => (&line[..byte_idx], true),
        None => (line, false),
    }
}

fn each_line(
    text: &str,
    syntax: Option<&SyntaxReference>,
    mut each: impl FnMut(usize, &str, Vec<ColorSpan>),
) {
    let set = syntaxes();
    let mut parser = syntax
        .filter(|_| text.len() <= LIMIT)
        .map(|syntax| (ParseState::new(syntax), ScopeStack::new()));
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let stripped = line.trim_end_matches(['\n', '\r']);
        let spans = match &mut parser {
            Some((state, stack)) => colored(line, stripped.len(), state, stack, set),
            None => Vec::new(),
        };
        each(start, stripped, spans);
        start += line.len();
    }
}

fn colored(
    line: &str,
    end: usize,
    state: &mut ParseState,
    stack: &mut ScopeStack,
    set: &SyntaxSet,
) -> Vec<ColorSpan> {
    let owned;
    let line = if line.ends_with('\n') {
        line
    } else {
        owned = format!("{line}\n");
        &owned
    };
    let Ok(ops) = state.parse_line(line, set) else {
        return Vec::new();
    };
    let mut spans: Vec<ColorSpan> = Vec::new();
    for (range, op) in ScopeRangeIterator::new(&ops, line) {
        if stack.apply(op).is_err() {
            break;
        }
        let range = range.start..range.end.min(end);
        if range.is_empty() {
            continue;
        }
        let Some(kind) = kind_of(stack) else {
            continue;
        };
        let kind = kind as u8;
        match spans.last_mut() {
            Some(last) if last.kind == kind && last.end == range.start => {
                last.end = range.end;
            }
            _ => spans.push(ColorSpan {
                start: range.start,
                end: range.end,
                kind,
            }),
        }
    }
    spans
}

fn kind_of(stack: &ScopeStack) -> Option<SyntaxKind> {
    let scopes = stack.as_slice();
    kinds()
        .iter()
        .filter_map(|(selector, kind)| Some((selector.does_match(scopes)?, *kind)))
        .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
        .and_then(|(_, kind)| kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds_in(text: &str, name: &str) -> Vec<ColorSpan> {
        file(text, Path::new(name)).0.remove(0).spans
    }

    #[test]
    fn colors_cover_the_line_without_its_ending() {
        let (lines, cut) = file("fn a() {}\r\nlet b = 1;", Path::new("a.rs"));
        assert!(!cut);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "fn a() {}");
        assert_eq!(
            lines[0].spans[0],
            ColorSpan {
                start: 0,
                end: 2,
                kind: SyntaxKind::Keyword as u8
            }
        );
        assert!(lines[0].spans.iter().all(|s| s.end <= 9));
        assert_eq!(
            lines[1].spans[0],
            ColorSpan {
                start: 0,
                end: 3,
                kind: SyntaxKind::Keyword as u8
            }
        );
    }

    #[test]
    fn a_syntax_comes_from_the_name_or_the_extension() {
        assert_eq!(
            kinds_in("FROM alpine", "Dockerfile")[0].kind,
            SyntaxKind::Keyword as u8
        );
        assert_eq!(
            kinds_in("const a = 1", "a.tsx")[0].kind,
            SyntaxKind::Keyword as u8
        );
        assert_eq!(
            kinds_in("// a", "a.jsonc")[0].kind,
            SyntaxKind::Comment as u8
        );
        assert_eq!(
            env("export A=1", None).0[0].spans[0].kind,
            SyntaxKind::Keyword as u8
        );
        assert!(kinds_in("const a = 1", "a.unknownext").is_empty());
        let script = file("#!/usr/bin/env julia\nif true end", Path::new("cli")).0;
        assert_eq!(script[1].spans[0].kind, SyntaxKind::Keyword as u8);
    }
}
