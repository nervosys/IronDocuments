// SPDX-License-Identifier: AGPL-3.0-or-later

//! Conversion for a conservative subset of Typst markup.

use crate::PdfError;
use crate::doc::{
    Block, Inline, List, ListItem, Run, Section, SectionKind, SemanticDoc, TextStyle,
};

pub fn parse(source: &str) -> Result<SemanticDoc, PdfError> {
    let mut lines = source
        .trim_start_matches('\u{feff}')
        .lines()
        .enumerate()
        .peekable();
    let mut blocks = Vec::new();
    while let Some((index, line)) = lines.next() {
        let number = index + 1;
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            return Err(unsupported(number, "indented blocks or nested lists"));
        }
        let fence = fence_len(line);
        if fence >= 3 {
            let language = &line[fence..];
            if !valid_language(language) {
                return Err(unsupported(number, "raw block language or fence"));
            }
            let mut body = Vec::new();
            loop {
                let (_, text) = lines
                    .next()
                    .ok_or_else(|| unsupported(number, "unclosed raw block"))?;
                let end = text.trim_end();
                if end.len() == fence && fence_len(end) == fence {
                    break;
                }
                if longest_fence(text) >= fence {
                    return Err(unsupported(number, "a raw fence inside a raw block"));
                }
                body.push(text);
            }
            blocks.push(Block::Code {
                language: (!language.is_empty()).then(|| language.to_owned()),
                text: body.join("\n"),
            });
        } else if let Some((level, title)) = heading(line) {
            if level > 6 || title.trim().is_empty() {
                return Err(unsupported(
                    number,
                    "empty headings or heading levels outside 1–6",
                ));
            }
            blocks.push(Block::Heading {
                level: level as u8,
                content: inlines(title.trim(), number)?,
            });
        } else if let Some((ordered, text)) = list_item(line) {
            let mut items = vec![read_item(text, number)?];
            while let Some(&(index, next)) = lines.peek() {
                let Some((order, text)) = list_item(next) else {
                    break;
                };
                if order != ordered {
                    return Err(unsupported(
                        index + 1,
                        "mixed list markers without a blank line",
                    ));
                }
                lines.next();
                items.push(read_item(text, index + 1)?);
            }
            blocks.push(Block::List(List {
                ordered,
                start: 1,
                items,
            }));
        } else {
            let mut content = inlines(line, number)?;
            while let Some(&(index, next)) = lines.peek() {
                let next = next.trim_end();
                if next.is_empty()
                    || heading(next).is_some()
                    || list_item(next).is_some()
                    || fence_len(next) >= 3
                {
                    break;
                }
                if next.starts_with(char::is_whitespace) {
                    return Err(unsupported(
                        index + 1,
                        "indented markup or list continuation",
                    ));
                }
                lines.next();
                push(&mut content, " ".into(), &[], false);
                content.extend(inlines(next, index + 1)?);
            }
            blocks.push(paragraph(content));
        }
    }
    Ok(SemanticDoc {
        sections: vec![Section {
            blocks,
            ..Section::default()
        }],
        ..SemanticDoc::default()
    })
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.bytes().take_while(|byte| *byte == b'=').count();
    if level == 0 {
        return None;
    }
    Some((level, line[level..].strip_prefix(' ')?))
}

fn list_item(line: &str) -> Option<(bool, &str)> {
    line.strip_prefix("- ")
        .map(|text| (false, text))
        .or_else(|| line.strip_prefix("+ ").map(|text| (true, text)))
}

fn read_item(text: &str, line: usize) -> Result<ListItem, PdfError> {
    if text.trim().is_empty() {
        return Err(unsupported(line, "empty list items"));
    }
    Ok(ListItem {
        blocks: vec![paragraph(inlines(text.trim(), line)?)],
        checked: None,
    })
}

fn paragraph(content: Vec<Inline>) -> Block {
    Block::Paragraph {
        content,
        align: Default::default(),
        indent: 0.0,
    }
}

fn fence_len(text: &str) -> usize {
    text.bytes().take_while(|byte| *byte == 96).count()
}

fn longest_fence(text: &str) -> usize {
    text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0)
}

fn valid_language(language: &str) -> bool {
    let mut chars = language.bytes();
    chars
        .next()
        .is_none_or(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && chars.all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

fn inlines(text: &str, line: usize) -> Result<Vec<Inline>, PdfError> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && text[digits..].starts_with(". ") {
        return Err(unsupported(line, "explicit numbered list items"));
    }
    if text.starts_with("/ ") {
        return Err(unsupported(line, "term lists"));
    }
    let mut content = Vec::new();
    let mut stack = Vec::new();
    let mut buffer = String::new();
    let mut chars = text.char_indices().peekable();
    let mut previous = None;
    while let Some((offset, ch)) = chars.next() {
        let rest = &text[offset..];
        match ch {
            '\\' => match chars.next() {
                Some((_, escaped)) if escaped.is_ascii_punctuation() => {
                    buffer.push(escaped);
                    previous = Some(escaped);
                    continue;
                }
                _ => return Err(unsupported(line, "line breaks or non-punctuation escapes")),
            },
            '*' | '_' => {
                let next = chars.peek().map(|(_, next)| *next);
                if previous.is_some_and(char::is_alphanumeric)
                    && next.is_some_and(char::is_alphanumeric)
                {
                    buffer.push(ch);
                    previous = Some(ch);
                    continue;
                }
                let close = stack.last() == Some(&ch);
                if next == Some(ch)
                    || (close && previous.is_none_or(char::is_whitespace))
                    || (!close
                        && (stack.contains(&ch)
                            || chars.peek().is_none_or(|(_, next)| next.is_whitespace())))
                {
                    return Err(unsupported(line, "unbalanced or spaced emphasis markers"));
                }
                push(&mut content, std::mem::take(&mut buffer), &stack, false);
                if close {
                    stack.pop();
                } else {
                    stack.push(ch);
                }
            }
            '`' => {
                push(&mut content, std::mem::take(&mut buffer), &stack, false);
                let mut raw = String::new();
                loop {
                    match chars.next() {
                        Some((_, '`')) => break,
                        Some((_, ch)) => raw.push(ch),
                        None => return Err(unsupported(line, "unclosed inline raw text")),
                    }
                }
                if raw.is_empty() || raw.trim() != raw {
                    return Err(unsupported(line, "empty or padded inline raw text"));
                }
                push(&mut content, raw, &stack, true);
            }
            '#' => {
                let name: String = rest
                    .chars()
                    .skip(1)
                    .take_while(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '-')
                    .collect();
                let construct = if name.is_empty() {
                    "code expressions".into()
                } else {
                    format!("#{name}")
                };
                return Err(unsupported(line, &construct));
            }
            '$' => return Err(unsupported(line, "math")),
            '@' => return Err(unsupported(line, "references")),
            '<' | '>' => return Err(unsupported(line, "labels or angle bracket markup")),
            '[' | ']' => return Err(unsupported(line, "content blocks")),
            '/' if rest.starts_with("//") || rest.starts_with("/*") => {
                return Err(unsupported(line, "comments or automatic links"));
            }
            '~' => return Err(unsupported(line, "nonbreaking space shorthand")),
            '-' if rest.starts_with("--") || rest.starts_with("-?") => {
                return Err(unsupported(line, "symbol shorthand"));
            }
            '.' if rest.starts_with("...") => return Err(unsupported(line, "ellipsis shorthand")),
            ch if ch.is_control() => return Err(unsupported(line, "control characters")),
            _ => buffer.push(ch),
        }
        previous = Some(ch);
    }
    if !stack.is_empty() {
        return Err(unsupported(line, "unclosed emphasis"));
    }
    push(&mut content, buffer, &stack, false);
    Ok(content)
}

fn push(content: &mut Vec<Inline>, text: String, stack: &[char], code: bool) {
    if !text.is_empty() {
        content.push(Inline::Run(Run {
            text,
            style: TextStyle {
                bold: stack.contains(&'*'),
                italic: stack.contains(&'_'),
                code,
                ..TextStyle::default()
            },
        }));
    }
}

fn unsupported(line: usize, construct: &str) -> PdfError {
    PdfError::Unsupported(format!(
        "Typst line {line}: {construct} is outside the markup subset"
    ))
}

pub fn write(doc: &SemanticDoc) -> Result<String, PdfError> {
    let [section] = doc.sections.as_slice() else {
        return Err(unwritable("multiple or missing flow sections"));
    };
    if section.kind != SectionKind::Flow || section.page_size.is_some() || !section.notes.is_empty()
    {
        return Err(unwritable(
            "non-flow sections, page geometry or speaker notes",
        ));
    }
    if !doc.footnotes.is_empty() {
        return Err(unwritable("footnotes"));
    }
    let blocks = section
        .blocks
        .iter()
        .map(write_block)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(if blocks.is_empty() {
        String::new()
    } else {
        format!("{}\n", blocks.join("\n\n"))
    })
}

fn write_block(block: &Block) -> Result<String, PdfError> {
    match block {
        Block::Heading { level, content } if (1..=6).contains(level) => {
            let text = write_inlines(content)?;
            if text.trim().is_empty() {
                return Err(unwritable("empty headings"));
            }
            Ok(format!("{} {text}", "=".repeat(*level as usize)))
        }
        Block::Heading { .. } => Err(unwritable("heading levels outside 1–6")),
        Block::Paragraph {
            content,
            align,
            indent,
        } if *align == crate::doc::Align::default() && *indent == 0.0 => write_inlines(content),
        Block::Paragraph { .. } => Err(unwritable("paragraph alignment or indentation")),
        Block::List(list) if list.start == 1 && !list.items.is_empty() => {
            let marker = if list.ordered { "+" } else { "-" };
            let mut rows = Vec::new();
            for item in &list.items {
                let [block @ Block::Paragraph { .. }] = item.blocks.as_slice() else {
                    return Err(unwritable("nested or multi-block list items"));
                };
                if item.checked.is_some() {
                    return Err(unwritable("task checkboxes"));
                }
                let text = write_block(block)?;
                if text.trim().is_empty() {
                    return Err(unwritable("empty list items"));
                }
                rows.push(format!("{marker} {text}"));
            }
            Ok(rows.join("\n"))
        }
        Block::List(_) => Err(unwritable("lists with a non-default start or no items")),
        Block::Code { language, text } => {
            let language = language.as_deref().unwrap_or_default();
            if !valid_language(language) || text.contains('\r') {
                return Err(unwritable("raw block language or line endings"));
            }
            let fence = "`".repeat((longest_fence(text) + 1).max(3));
            Ok(format!("{fence}{language}\n{text}\n{fence}"))
        }
        Block::Table(_) => Err(unwritable("tables")),
        Block::Quote { .. } => Err(unwritable("quotes")),
        Block::Figure { .. } => Err(unwritable("figures")),
        Block::Divider => Err(unwritable("dividers")),
        Block::PageBreak => Err(unwritable("page breaks")),
        Block::Frame(_) => Err(unwritable("frames")),
    }
}

fn write_inlines(inlines: &[Inline]) -> Result<String, PdfError> {
    let mut out = String::new();
    let mut previous = None;
    for (index, inline) in inlines.iter().enumerate() {
        let Inline::Run(run) = inline else {
            return Err(unwritable(
                "links, images, footnote references or hard line breaks",
            ));
        };
        let style = &run.style;
        if style.underline
            || style.strikethrough
            || style.superscript
            || style.subscript
            || style.hidden
            || style.font.is_some()
            || style.size.is_some()
            || style.color.is_some()
            || style.background.is_some()
        {
            return Err(unwritable("styles other than bold, italic and raw text"));
        }
        if run.text.is_empty() {
            continue;
        }
        if run.text.chars().any(char::is_control) {
            return Err(unwritable(
                "line breaks or control characters inside a text run",
            ));
        }
        let next = inlines[index + 1..].iter().find_map(|inline| match inline {
            Inline::Run(run) => run.text.chars().next(),
            _ => None,
        });
        let first = run.text.chars().next();
        let last = run.text.chars().next_back();
        let cuts_word = |left: Option<char>, right: Option<char>| {
            left.is_some_and(char::is_alphanumeric) && right.is_some_and(char::is_alphanumeric)
        };
        if (style.bold || style.italic) && (cuts_word(previous, first) || cuts_word(last, next)) {
            return Err(unwritable("emphasis inside a word"));
        }
        previous = last;
        let text = if style.code {
            if run.text.contains('`') || run.text.trim() != run.text {
                return Err(unwritable("inline raw text with backticks or padding"));
            }
            format!("`{}`", run.text)
        } else {
            escape(&run.text)
        };
        let start = text.len() - text.trim_start().len();
        let end = text.trim_end().len();
        if start >= end {
            out.push_str(&text);
            continue;
        }
        out.push_str(&text[..start]);
        if style.bold {
            out.push('*');
        }
        if style.italic {
            out.push('_');
        }
        out.push_str(&text[start..end]);
        if style.italic {
            out.push('_');
        }
        if style.bold {
            out.push('*');
        }
        out.push_str(&text[end..]);
    }
    Ok(out)
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '#'
                | '$'
                | '@'
                | '<'
                | '>'
                | '['
                | ']'
                | '*'
                | '_'
                | '`'
                | '='
                | '+'
                | '-'
                | '/'
                | '.'
                | '~'
                | '\''
                | '"'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn unwritable(construct: &str) -> PdfError {
    PdfError::Unsupported(format!("Typst markup export cannot represent {construct}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::to_markdown;

    #[test]
    fn typst_markup_round_trips_headings_emphasis_lists_and_raw_text() {
        let source = "= Observations\n\n*Strong* and _emphasized_ with `raw text`.\n\n- First\n- Second\n\n+ One\n+ Two\n\n```text\nprint(x)\n```\n";
        let parsed = parse(source).unwrap();
        let markdown = to_markdown(&parsed);
        assert!(markdown.contains("# Observations"), "{markdown}");
        assert!(
            markdown.contains("**Strong** and _emphasized_"),
            "{markdown}"
        );
        assert!(
            markdown.contains("- First") && markdown.contains("1. One"),
            "{markdown}"
        );
        assert!(
            markdown.contains("print(x)") && markdown.contains("raw text"),
            "{markdown}"
        );
        assert_eq!(
            to_markdown(&parse(&write(&parsed).unwrap()).unwrap()),
            markdown
        );
    }

    #[test]
    fn typst_markup_keeps_word_internal_delimiters_literal() {
        let parsed = parse("sample_id and A*B").unwrap();
        let [Block::Paragraph { content, .. }] = parsed.sections[0].blocks.as_slice() else {
            panic!("expected a paragraph");
        };
        let [Inline::Run(run)] = content.as_slice() else {
            panic!("expected plain text")
        };
        assert_eq!(run.text, "sample_id and A*B");
        assert!(!run.style.bold && !run.style.italic);
    }

    #[test]
    fn typst_markup_names_unsupported_constructs() {
        for (source, construct) in [
            ("#set page(width: 2cm)\n\n= Hello", "#set"),
            ("Quadratic $x^2$.", "math"),
            ("- Top\n  - Nested", "nested lists"),
        ] {
            let error = parse(source).unwrap_err().to_string();
            assert!(error.contains(construct), "{error}");
        }
    }
}
