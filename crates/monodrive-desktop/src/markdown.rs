//! Markdown and safe HTML parsed into flat blocks for the Blood preview.
//! Raw scripts/styles and remote images stay out; links open only on click.

use crate::syntax::{self, ColorSpan};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::Serialize;
use std::path::{Path, PathBuf};

const MAX_BLOCKS: usize = 200_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct TextRange {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct TextLink {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct MdInline {
    pub(crate) text: String,
    pub(crate) bold: Vec<TextRange>,
    pub(crate) italic: Vec<TextRange>,
    pub(crate) code: Vec<TextRange>,
    pub(crate) links: Vec<TextLink>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum MdBlock {
    Heading {
        level: u8,
        inline: MdInline,
    },
    Paragraph {
        inline: MdInline,
    },
    Item {
        marker: String,
        depth: usize,
        inline: MdInline,
    },
    Quote {
        inline: MdInline,
    },
    Code {
        text: String,
        spans: Vec<ColorSpan>,
    },
    Image {
        path: PathBuf,
    },
    Rule,
}

/// Parses Markdown `source`, resolving relative image paths against `folder`.
pub(crate) fn parse_markdown(source: &str, folder: &Path) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut inline = MdInline::default();
    let mut open: Vec<(usize, Tag)> = Vec::new();
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut quotes = 0usize;
    let mut code: Option<(String, String)> = None;
    let mut images = 0usize;

    fn end_item(lists: &mut [Option<u64>], inline: &mut MdInline, blocks: &mut Vec<MdBlock>) {
        if inline.text.is_empty() || blocks.len() >= MAX_BLOCKS {
            inline.text.clear();
            return;
        }
        let depth = lists.len().saturating_sub(1);
        let marker = match lists.last_mut() {
            Some(Some(n)) => {
                *n += 1;
                format!("{}.", *n - 1)
            }
            _ => "•".to_string(),
        };
        blocks.push(MdBlock::Item {
            marker,
            depth,
            inline: std::mem::take(inline),
        });
    }

    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(source, options) {
        if blocks.len() >= MAX_BLOCKS {
            break;
        }
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                let info = match kind {
                    CodeBlockKind::Fenced(info) => info.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                code = Some((info, String::new()));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((info, text)) = code.take() {
                    let text = text.trim_end().to_string();
                    let spans = syntax::fence(&text, &info);
                    blocks.push(MdBlock::Code { text, spans });
                }
            }
            Event::Start(Tag::List(start)) => {
                end_item(&mut lists, &mut inline, &mut blocks);
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::BlockQuote(_)) => quotes += 1,
            Event::End(TagEnd::BlockQuote(_)) => quotes = quotes.saturating_sub(1),
            Event::Start(Tag::Image { dest_url, .. }) => {
                images += 1;
                if !dest_url.contains("://") {
                    let dest = dest_url.split(['#', '?']).next().unwrap_or_default();
                    let resolved = folder.join(dest);
                    if matches!(
                        monodrive_core::preview::classify(&resolved),
                        monodrive_core::preview::Kind::Picture
                            | monodrive_core::preview::Kind::Animated
                    ) {
                        blocks.push(MdBlock::Image { path: resolved });
                    }
                }
            }
            Event::End(TagEnd::Image) => images = images.saturating_sub(1),
            Event::Start(tag) => open.push((inline.text.len(), tag)),
            Event::End(end) => {
                let (start, tag) = open.pop().unwrap_or((0, Tag::Paragraph));
                let range = TextRange {
                    start,
                    end: inline.text.len(),
                };
                match (&tag, end) {
                    (Tag::Strong, _) => inline.bold.push(range),
                    (Tag::Emphasis, _) => inline.italic.push(range),
                    (Tag::Link { dest_url, .. }, _) => inline.links.push(TextLink {
                        start: range.start,
                        end: range.end,
                        url: dest_url.to_string(),
                    }),
                    (Tag::Heading { level, .. }, _) => blocks.push(MdBlock::Heading {
                        level: heading_level(*level),
                        inline: std::mem::take(&mut inline),
                    }),
                    (Tag::Paragraph, _) if open.iter().any(|(_, t)| matches!(t, Tag::Item)) => {}
                    (Tag::Paragraph, _) if !inline.text.is_empty() => {
                        let text = std::mem::take(&mut inline);
                        blocks.push(if quotes > 0 {
                            MdBlock::Quote { inline: text }
                        } else {
                            MdBlock::Paragraph { inline: text }
                        });
                    }
                    (Tag::Item, _) => end_item(&mut lists, &mut inline, &mut blocks),
                    (Tag::TableRow | Tag::TableHead, _) => blocks.push(MdBlock::Paragraph {
                        inline: std::mem::take(&mut inline),
                    }),
                    (Tag::TableCell, _) => inline.text.push_str("   "),
                    _ => {}
                }
            }
            Event::Text(_) if images > 0 => {}
            Event::Text(text) => match &mut code {
                Some((_, code)) => code.push_str(&text),
                None => inline.text.push_str(&text),
            },
            Event::Code(text) => {
                let start = inline.text.len();
                inline.text.push_str(&text);
                inline.code.push(TextRange {
                    start,
                    end: inline.text.len(),
                });
            }
            Event::SoftBreak | Event::HardBreak => inline.text.push(' '),
            Event::Rule => blocks.push(MdBlock::Rule),
            Event::TaskListMarker(done) => {
                inline.text.push_str(if done { "☑ " } else { "☐ " });
            }
            Event::Html(_) | Event::InlineHtml(_) | Event::FootnoteReference(_) => {}
            _ => {}
        }
    }
    blocks
}

/// Parses HTML `source` into safe display blocks (scripts/styles stripped,
/// local images validated, links kept only for http/https).
pub(crate) fn parse_html(source: &str, folder: &Path) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut inline = MdInline::default();
    let mut skip_tag: Option<String> = None;
    let mut heading: Option<u8> = None;
    let mut in_quote = 0usize;
    let mut in_pre = false;
    let mut pre_buf = String::new();
    let mut list_depth = 0usize;
    let mut in_li = false;
    let mut bold_start: Option<usize> = None;
    let mut italic_start: Option<usize> = None;
    let mut code_start: Option<usize> = None;
    let mut link_open: Option<(usize, String)> = None;

    let flush = |blocks: &mut Vec<MdBlock>,
                 inline: &mut MdInline,
                 heading: Option<u8>,
                 in_quote: usize,
                 in_li: bool,
                 list_depth: usize| {
        let trimmed = inline.text.trim();
        if trimmed.is_empty() || blocks.len() >= MAX_BLOCKS {
            *inline = MdInline::default();
            return;
        }
        let taken = std::mem::take(inline);
        if let Some(level) = heading {
            blocks.push(MdBlock::Heading {
                level,
                inline: taken,
            });
        } else if in_li {
            blocks.push(MdBlock::Item {
                marker: "•".into(),
                depth: list_depth.saturating_sub(1),
                inline: taken,
            });
        } else if in_quote > 0 {
            blocks.push(MdBlock::Quote { inline: taken });
        } else {
            blocks.push(MdBlock::Paragraph { inline: taken });
        }
    };

    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && blocks.len() < MAX_BLOCKS {
        if bytes[i] == b'<' {
            if source[i..].starts_with("<!--") {
                if let Some(end) = source[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    continue;
                }
                break;
            }
            let Some(rel_end) = source[i + 1..].find('>') else {
                break;
            };
            let raw_tag = source[i + 1..i + 1 + rel_end].trim();
            i += rel_end + 2;
            if raw_tag.is_empty() || raw_tag.starts_with('!') || raw_tag.starts_with('?') {
                continue;
            }
            let closing = raw_tag.starts_with('/');
            let body = raw_tag.trim_start_matches('/').trim_end_matches('/').trim();
            let name = body
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let attrs = body[name.len()..].trim();

            if let Some(ref skipping) = skip_tag {
                if closing && &name == skipping {
                    skip_tag = None;
                }
                continue;
            }

            if !closing && matches!(name.as_str(), "script" | "style" | "noscript" | "svg") {
                if !raw_tag.ends_with('/') {
                    skip_tag = Some(name);
                }
                continue;
            }

            match name.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    flush(
                        &mut blocks,
                        &mut inline,
                        heading,
                        in_quote,
                        in_li,
                        list_depth,
                    );
                    heading = if closing {
                        None
                    } else {
                        Some((name.as_bytes()[1] - b'0').min(4))
                    };
                }
                "title" => {
                    if !closing {
                        flush(
                            &mut blocks,
                            &mut inline,
                            heading,
                            in_quote,
                            in_li,
                            list_depth,
                        );
                        heading = Some(1);
                    } else {
                        flush(
                            &mut blocks,
                            &mut inline,
                            heading,
                            in_quote,
                            in_li,
                            list_depth,
                        );
                        heading = None;
                    }
                }
                "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "tr" => {
                    flush(
                        &mut blocks,
                        &mut inline,
                        heading,
                        in_quote,
                        in_li,
                        list_depth,
                    );
                }
                "br" => {
                    if in_pre {
                        pre_buf.push('\n');
                    } else if !inline.text.ends_with(' ') && !inline.text.is_empty() {
                        inline.text.push(' ');
                    }
                }
                "hr" => {
                    flush(
                        &mut blocks,
                        &mut inline,
                        heading,
                        in_quote,
                        in_li,
                        list_depth,
                    );
                    blocks.push(MdBlock::Rule);
                }
                "ul" | "ol" => {
                    flush(
                        &mut blocks,
                        &mut inline,
                        heading,
                        in_quote,
                        in_li,
                        list_depth,
                    );
                    if closing {
                        list_depth = list_depth.saturating_sub(1);
                    } else {
                        list_depth += 1;
                    }
                }
                "li" => {
                    flush(
                        &mut blocks,
                        &mut inline,
                        heading,
                        in_quote,
                        in_li,
                        list_depth,
                    );
                    in_li = !closing;
                }
                "blockquote" => {
                    flush(
                        &mut blocks,
                        &mut inline,
                        heading,
                        in_quote,
                        in_li,
                        list_depth,
                    );
                    if closing {
                        in_quote = in_quote.saturating_sub(1);
                    } else {
                        in_quote += 1;
                    }
                }
                "pre" => {
                    flush(
                        &mut blocks,
                        &mut inline,
                        heading,
                        in_quote,
                        in_li,
                        list_depth,
                    );
                    if closing {
                        in_pre = false;
                        let text = std::mem::take(&mut pre_buf).trim_end().to_string();
                        if !text.is_empty() {
                            blocks.push(MdBlock::Code {
                                text,
                                spans: Vec::new(),
                            });
                        }
                    } else {
                        in_pre = true;
                        pre_buf.clear();
                    }
                }
                "b" | "strong" => {
                    if !closing {
                        bold_start = Some(inline.text.len());
                    } else if let Some(start) = bold_start.take()
                        && start < inline.text.len()
                    {
                        inline.bold.push(TextRange {
                            start,
                            end: inline.text.len(),
                        });
                    }
                }
                "i" | "em" => {
                    if !closing {
                        italic_start = Some(inline.text.len());
                    } else if let Some(start) = italic_start.take()
                        && start < inline.text.len()
                    {
                        inline.italic.push(TextRange {
                            start,
                            end: inline.text.len(),
                        });
                    }
                }
                "code" if !in_pre => {
                    if !closing {
                        code_start = Some(inline.text.len());
                    } else if let Some(start) = code_start.take()
                        && start < inline.text.len()
                    {
                        inline.code.push(TextRange {
                            start,
                            end: inline.text.len(),
                        });
                    }
                }
                "a" => {
                    if !closing {
                        if let Some(href) = html_attr(attrs, "href")
                            && (href.starts_with("https://") || href.starts_with("http://"))
                        {
                            link_open = Some((inline.text.len(), href));
                        }
                    } else if let Some((start, url)) = link_open.take()
                        && start < inline.text.len()
                    {
                        inline.links.push(TextLink {
                            start,
                            end: inline.text.len(),
                            url,
                        });
                    }
                }
                "img" if !closing => {
                    if let Some(src) = html_attr(attrs, "src")
                        && !src.contains("://")
                    {
                        let dest = src.split(['#', '?']).next().unwrap_or_default();
                        let resolved = folder.join(dest);
                        if matches!(
                            monodrive_core::preview::classify(&resolved),
                            monodrive_core::preview::Kind::Picture
                                | monodrive_core::preview::Kind::Animated
                        ) {
                            flush(
                                &mut blocks,
                                &mut inline,
                                heading,
                                in_quote,
                                in_li,
                                list_depth,
                            );
                            blocks.push(MdBlock::Image { path: resolved });
                        }
                    }
                }
                "td" | "th" if closing => inline.text.push_str("   "),
                _ => {}
            }
        } else {
            let next = source[i..].find('<').map_or(bytes.len(), |p| i + p);
            let raw_text = &source[i..next];
            i = next;
            if skip_tag.is_some() {
                continue;
            }
            let decoded = decode_entities(raw_text);
            if in_pre {
                pre_buf.push_str(&decoded);
            } else {
                let leading_space = decoded.chars().next().is_some_and(char::is_whitespace);
                let trailing_space = decoded.chars().last().is_some_and(char::is_whitespace);
                let mut words = decoded.split_whitespace();
                if let Some(first) = words.next() {
                    if leading_space && !inline.text.is_empty() && !inline.text.ends_with(' ') {
                        inline.text.push(' ');
                    }
                    inline.text.push_str(first);
                    for word in words {
                        inline.text.push(' ');
                        inline.text.push_str(word);
                    }
                    if trailing_space {
                        inline.text.push(' ');
                    }
                } else if leading_space && !inline.text.is_empty() && !inline.text.ends_with(' ') {
                    inline.text.push(' ');
                }
            }
        }
    }
    flush(
        &mut blocks,
        &mut inline,
        heading,
        in_quote,
        in_li,
        list_depth,
    );
    blocks
}

fn html_attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let needle = format!("{name}=");
    let pos = lower.find(&needle)?;
    let rest = attrs[pos + needle.len()..].trim_start();
    if let Some(rest) = rest.strip_prefix('"') {
        let end = rest.find('"')?;
        Some(decode_entities(&rest[..end]))
    } else if let Some(rest) = rest.strip_prefix('\'') {
        let end = rest.find('\'')?;
        Some(decode_entities(&rest[..end]))
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rest.len());
        Some(decode_entities(&rest[..end]))
    }
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some(semi) = rest.find(';')
            && semi <= 10
        {
            let entity = &rest[..semi];
            let replaced = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                other if other.starts_with("#x") || other.starts_with("#X") => {
                    u32::from_str_radix(&other[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                other if other.starts_with('#') => {
                    other[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = replaced {
                out.push(ch);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        out.push('&');
    }
    out.push_str(rest);
    out
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::SyntaxKind;

    #[test]
    fn markdown_reads_as_blocks_with_styled_ranges() {
        let blocks = parse_markdown(
            "# Title\n\nSome **bold** and `code` and [a link](https://x.y).\n\n- one\n- two\n\n1. first\n\n```rust\nfn a() {}\n```\n\n> said\n\n---\n",
            Path::new("/d"),
        );
        let MdBlock::Paragraph { inline: para } = &blocks[1] else {
            panic!("{blocks:?}");
        };
        assert_eq!(para.text, "Some bold and code and a link.");
        assert_eq!(&para.text[para.bold[0].start..para.bold[0].end], "bold");
        assert_eq!(&para.text[para.code[0].start..para.code[0].end], "code");
        assert_eq!(para.links[0].url, "https://x.y");
        assert!(
            matches!(&blocks[0], MdBlock::Heading { level: 1, inline } if inline.text == "Title")
        );
        assert!(
            matches!(&blocks[2], MdBlock::Item { marker, depth: 0, inline } if marker == "•" && inline.text == "one")
        );
        assert!(
            matches!(&blocks[4], MdBlock::Item { marker, depth: 0, inline } if marker == "1." && inline.text == "first")
        );
        let MdBlock::Code { text, spans } = &blocks[5] else {
            panic!("{blocks:?}");
        };
        assert_eq!(text, "fn a() {}");
        assert_eq!(spans[0].kind, SyntaxKind::Keyword as u8);
        assert!(matches!(&blocks[6], MdBlock::Quote { inline } if inline.text == "said"));
        assert_eq!(blocks[7], MdBlock::Rule);
    }

    #[test]
    fn html_strips_scripts_and_parses_headings_paragraphs_and_links() {
        let html = "<html><head><style>body{color:red}</style><script>alert(1)</script></head>\
            <body><h1>Hello &amp; Welcome</h1><p>Read <a href=\"https://example.com\">docs</a> and <code>run</code>.</p>\
            <ul><li>First</li><li>Second</li></ul></body></html>";
        let blocks = parse_html(html, Path::new("/d"));
        assert!(
            matches!(&blocks[0], MdBlock::Heading { level: 1, inline } if inline.text == "Hello & Welcome")
        );
        let MdBlock::Paragraph { inline } = &blocks[1] else {
            panic!("{blocks:?}");
        };
        assert!(inline.text.contains("Read docs and run."));
        assert_eq!(inline.links[0].url, "https://example.com");
        assert!(!format!("{blocks:?}").contains("alert"));
        assert!(!format!("{blocks:?}").contains("color:red"));
    }
}
