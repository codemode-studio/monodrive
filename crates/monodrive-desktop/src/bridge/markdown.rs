use super::{Answer, Run, allowed, json};
use crate::{
    details::{self, DetailMode},
    syntax,
};
use monodrive_core::preview::{self, Kind, NoText};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::Deserialize;
use std::path::{Path, PathBuf};

const OP_START_CODE_BLOCK: u8 = 1;
const OP_END_CODE_BLOCK: u8 = 2;
const OP_START_LIST_UNORDERED: u8 = 3;
const OP_START_LIST_ORDERED: u8 = 4;
const OP_END_LIST: u8 = 5;
const OP_START_BLOCK_QUOTE: u8 = 6;
const OP_END_BLOCK_QUOTE: u8 = 7;
const OP_START_IMAGE: u8 = 8;
const OP_END_IMAGE: u8 = 9;
const OP_START_STRONG: u8 = 10;
const OP_START_EMPHASIS: u8 = 11;
const OP_START_LINK: u8 = 12;
const OP_START_HEADING: u8 = 13;
const OP_START_PARAGRAPH: u8 = 14;
const OP_START_ITEM: u8 = 15;
const OP_START_TABLE_ROW: u8 = 16;
const OP_START_TABLE_CELL: u8 = 17;
const OP_START_OTHER: u8 = 18;
const OP_END_TAG: u8 = 19;
const OP_TEXT: u8 = 20;
const OP_CODE: u8 = 21;
const OP_BREAK: u8 = 22;
const OP_RULE: u8 = 23;
const OP_TASK_MARKER: u8 = 24;

#[derive(Deserialize)]
pub(super) struct FenceInput {
    info: String,
    text: String,
}

#[derive(Deserialize)]
pub(super) enum Ask {
    /// What Get Info and a preview show of a file besides what `Files` says.
    Preview {
        path: PathBuf,
        mode: DetailMode,
    },
    MarkdownEvents {
        path: PathBuf,
    },
    ReadText {
        path: PathBuf,
    },
    HighlightFences {
        blocks: Vec<FenceInput>,
    },
    IsPreviewImages {
        paths: Vec<PathBuf>,
    },
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

pub(crate) fn encode_markdown_events(source: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(source.len().saturating_add(64));
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(source, options) {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                out.push(OP_START_CODE_BLOCK);
                match kind {
                    CodeBlockKind::Fenced(info) => push_str(&mut out, &info),
                    CodeBlockKind::Indented => push_str(&mut out, ""),
                }
            }
            Event::End(TagEnd::CodeBlock) => out.push(OP_END_CODE_BLOCK),
            Event::Start(Tag::List(None)) => out.push(OP_START_LIST_UNORDERED),
            Event::Start(Tag::List(Some(start))) => {
                out.push(OP_START_LIST_ORDERED);
                out.extend_from_slice(&start.to_le_bytes());
            }
            Event::End(TagEnd::List(_)) => out.push(OP_END_LIST),
            Event::Start(Tag::BlockQuote(_)) => out.push(OP_START_BLOCK_QUOTE),
            Event::End(TagEnd::BlockQuote(_)) => out.push(OP_END_BLOCK_QUOTE),
            Event::Start(Tag::Image { dest_url, .. }) => {
                out.push(OP_START_IMAGE);
                push_str(&mut out, &dest_url);
            }
            Event::End(TagEnd::Image) => out.push(OP_END_IMAGE),
            Event::Start(Tag::Strong) => out.push(OP_START_STRONG),
            Event::Start(Tag::Emphasis) => out.push(OP_START_EMPHASIS),
            Event::Start(Tag::Link { dest_url, .. }) => {
                out.push(OP_START_LINK);
                push_str(&mut out, &dest_url);
            }
            Event::Start(Tag::Heading { level, .. }) => {
                out.push(OP_START_HEADING);
                out.push(match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    _ => 4,
                });
            }
            Event::Start(Tag::Paragraph) => out.push(OP_START_PARAGRAPH),
            Event::Start(Tag::Item) => out.push(OP_START_ITEM),
            Event::Start(Tag::TableRow | Tag::TableHead) => out.push(OP_START_TABLE_ROW),
            Event::Start(Tag::TableCell) => out.push(OP_START_TABLE_CELL),
            Event::Start(_) => out.push(OP_START_OTHER),
            Event::End(_) => out.push(OP_END_TAG),
            Event::Text(text) => {
                out.push(OP_TEXT);
                push_str(&mut out, &text);
            }
            Event::Code(text) => {
                out.push(OP_CODE);
                push_str(&mut out, &text);
            }
            Event::SoftBreak | Event::HardBreak => out.push(OP_BREAK),
            Event::Rule => out.push(OP_RULE),
            Event::TaskListMarker(done) => {
                out.push(OP_TASK_MARKER);
                out.push(u8::from(done));
            }
            _ => {}
        }
    }
    out
}

fn encode_fences(blocks: &[FenceInput]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + blocks.len() * 32);
    out.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
    for block in blocks {
        let spans = syntax::fence(&block.text, &block.info);
        out.extend_from_slice(&(spans.len() as u32).to_le_bytes());
        for span in spans {
            out.extend_from_slice(&(span.start as u32).to_le_bytes());
            out.extend_from_slice(&(span.end as u32).to_le_bytes());
            out.push(span.kind);
        }
    }
    out
}

/// A file's text, empty once it stops being text.
fn text(path: &Path) -> Result<String, String> {
    match preview::text(path) {
        Ok(file) => Ok(file.text),
        Err(NoText::Binary) => Ok(String::new()),
        Err(NoText::Unread(why)) => Err(why),
    }
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Preview { path, mode } => {
                json(&details::read(allowed(&path)?, mode, &run.desk.sizes)?)
            }
            Self::MarkdownEvents { path } => Ok(encode_markdown_events(&text(&path)?)),
            Self::ReadText { path } => Ok(text(&path)?.into_bytes()),
            Self::HighlightFences { blocks } => Ok(encode_fences(&blocks)),
            Self::IsPreviewImages { paths } => {
                let ok: Vec<bool> = paths
                    .iter()
                    .map(|path| matches!(preview::classify(path), Kind::Picture | Kind::Animated))
                    .collect();
                json(&ok)
            }
        }
    }
}
