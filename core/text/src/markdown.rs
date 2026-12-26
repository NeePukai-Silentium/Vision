use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    Read,
    Source,
    #[default]
    Live,
}

pub fn hidden_ranges(text: &str, mode: Mode, selection: Range<usize>) -> Vec<Range<usize>> {
    if mode == Mode::Source {
        return Vec::new();
    }
    let start = selection.start.min(text.len());
    let end = selection.end.max(start).min(text.len());
    let from = text.as_bytes()[..start].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let to = text.as_bytes()[end..].iter().position(|&b| b == b'\n').map_or(text.len(), |i| end + i + 1);
    let show = |range: &Range<usize>| mode == Mode::Live && range.start < to && range.end > from;
    let mut ranges = Vec::new();
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        if show(&range) {
            continue;
        }
        let line = &text[range.clone()];
        let length = line.len();
        let mut push = |a, b| {
            if a < b && b <= length {
                ranges.push(range.start + a..range.start + b);
            }
        };
        match event {
            Event::Start(Tag::Heading { .. }) => {
                let prefix = line.bytes().take_while(|b| matches!(b, b' ' | b'\t' | b'#')).count();
                if line[..prefix].contains('#') {
                    push(0, prefix);
                }
            }
            Event::Start(Tag::Emphasis) | Event::Start(Tag::Strong) | Event::Start(Tag::Strikethrough) => {
                let count = if matches!(event, Event::Start(Tag::Emphasis)) { 1 } else { 2 };
                if length >= count * 2 {
                    push(0, count);
                    push(length - count, length);
                }
            }
            Event::Code(_) => {
                let count = line.bytes().take_while(|&byte| byte == b'\x60').count();
                if length >= count * 2 {
                    push(0, count);
                    push(length - count, length);
                }
            }
            Event::Start(Tag::CodeBlock(_)) => {
                let first = line.split('\n').next().unwrap_or_default();
                if first.trim_start().starts_with("\x60\x60\x60") || first.trim_start().starts_with("~~~") {
                    push(0, first.len().saturating_add(1).min(length));
                    let trimmed = line.trim_end_matches(['\n', '\r', ' ', '\t']);
                    let end = trimmed.rsplit('\n').next().unwrap_or_default();
                    if trimmed.len() > first.len() && (end.trim_start().starts_with("\x60\x60\x60") || end.trim_start().starts_with("~~~"))
                    {
                        push(trimmed.len() - end.len(), length);
                    }
                }
            }
            Event::Start(Tag::Link { .. }) | Event::Start(Tag::Image { .. }) => {
                if let Some(close) = line.rfind("](") {
                    let opening = if line.starts_with("![") { 2 } else { 1 };
                    if line.starts_with('[') || opening == 2 {
                        push(0, opening);
                        push(close, length);
                    }
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                for (offset, start) in line_offsets(line) {
                    let trimmed = start.trim_start();
                    if trimmed.starts_with('>') {
                        let prefix = start.len() - trimmed.len() + 1 + usize::from(trimmed.starts_with("> "));
                        let prefix_range = range.start + offset..range.start + offset + prefix;
                        if !show(&prefix_range) {
                            push(offset, offset + prefix);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    ranges
}

pub fn display(text: &str, mode: Mode, selection: Range<usize>) -> String {
    let mut result = String::new();
    let mut copied = 0;
    for range in hidden_ranges(text, mode, selection) {
        if range.start >= copied {
            result.push_str(&text[copied..range.start]);
        }
        copied = copied.max(range.end);
    }
    result.push_str(&text[copied..]);
    result
}

fn line_offsets(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    text.split_inclusive('\n').map(move |line| {
        let start = offset;
        offset += line.len();
        (start, line)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_lines_and_active_code_block_keep_markers() {
        let text = "## Заголовок\n**жирный**\n\n\x60\x60\x60rs\nfn main() {}\n\x60\x60\x60\n";
        let live = display(text, Mode::Live, 4..4);
        assert!(live.starts_with("## Заголовок\nжирный"));
        assert!(!live.contains("\x60\x60\x60"));
        let rust = text.find("fn main").unwrap();
        assert!(display(text, Mode::Live, rust..rust).contains("\x60\x60\x60rs"));
        assert!(!display(text, Mode::Read, 0..0).starts_with('#'));
        assert_eq!(display(text, Mode::Source, 3..4), text);
        let last = text.find("жирный").unwrap();
        assert!(display(text, Mode::Live, 0..last).contains("**жирный**"));
    }
}
