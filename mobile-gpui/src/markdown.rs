//! Native pure-GPUI Markdown parser & renderer for VelumCode Mobile.
//!
//! Renders headings (`#`–`###`), fenced code blocks (with language pill &
//! diff-aware coloring), bullet/numbered lists, blockquotes, horizontal rules,
//! and inline bold/italic/code/link runs using GPUI's native `StyledText`.
use crate::theme as c;
use crate::ui::MONO;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, FontStyle, FontWeight, HighlightStyle, StyledText};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdBlock {
    Heading { level: u8, text: String },
    CodeBlock { lang: String, code: String },
    Bullet(String),
    Numbered { index: String, text: String },
    Quote(String),
    Rule,
    Paragraph(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineStyle {
    Bold,
    Italic,
    Code,
    Link,
}

/// Parses Markdown text into structured blocks suitable for native GPUI layout.
pub fn parse_blocks(input: &str) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut para_lines: Vec<String> = Vec::new();
    let mut in_code = false;
    let mut code_lang = String::new();
    let mut code_lines: Vec<String> = Vec::new();

    let flush_para = |para: &mut Vec<String>, out: &mut Vec<MdBlock>| {
        if !para.is_empty() {
            out.push(MdBlock::Paragraph(para.join("\n")));
            para.clear();
        }
    };

    for raw_line in input.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();

        if in_code {
            if trimmed.starts_with("```") {
                blocks.push(MdBlock::CodeBlock {
                    lang: code_lang.clone(),
                    code: code_lines.join("\n"),
                });
                code_lang.clear();
                code_lines.clear();
                in_code = false;
            } else {
                code_lines.push(line.to_string());
            }
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("```") {
            flush_para(&mut para_lines, &mut blocks);
            in_code = true;
            code_lang = rest.trim().to_string();
            continue;
        }

        if trimmed.is_empty() {
            flush_para(&mut para_lines, &mut blocks);
            continue;
        }

        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            flush_para(&mut para_lines, &mut blocks);
            blocks.push(MdBlock::Rule);
            continue;
        }

        if let Some(h) = trimmed.strip_prefix("### ") {
            flush_para(&mut para_lines, &mut blocks);
            blocks.push(MdBlock::Heading {
                level: 3,
                text: h.trim().to_string(),
            });
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("## ") {
            flush_para(&mut para_lines, &mut blocks);
            blocks.push(MdBlock::Heading {
                level: 2,
                text: h.trim().to_string(),
            });
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("# ") {
            flush_para(&mut para_lines, &mut blocks);
            blocks.push(MdBlock::Heading {
                level: 1,
                text: h.trim().to_string(),
            });
            continue;
        }

        if let Some(q) = trimmed.strip_prefix("> ") {
            flush_para(&mut para_lines, &mut blocks);
            blocks.push(MdBlock::Quote(q.trim().to_string()));
            continue;
        }
        if trimmed == ">" {
            flush_para(&mut para_lines, &mut blocks);
            continue;
        }

        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            flush_para(&mut para_lines, &mut blocks);
            blocks.push(MdBlock::Bullet(item.trim().to_string()));
            continue;
        }

        if let Some((num, rest)) = parse_numbered_prefix(trimmed) {
            flush_para(&mut para_lines, &mut blocks);
            blocks.push(MdBlock::Numbered {
                index: num.to_string(),
                text: rest.trim().to_string(),
            });
            continue;
        }

        para_lines.push(line.to_string());
    }

    if in_code {
        blocks.push(MdBlock::CodeBlock {
            lang: code_lang,
            code: code_lines.join("\n"),
        });
    } else {
        flush_para(&mut para_lines, &mut blocks);
    }

    blocks
}

fn parse_numbered_prefix(trimmed: &str) -> Option<(&str, &str)> {
    let dot_idx = trimmed.find(". ")?;
    if dot_idx == 0 || dot_idx > 4 {
        return None;
    }
    let num = &trimmed[..dot_idx];
    if !num.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    Some((num, &trimmed[dot_idx + 2..]))
}

/// Parses inline markdown (`**bold**`, `` `code` ``, `*italic*`, `[label](url)`)
/// into clean display text plus non-overlapping UTF-8 byte-range highlights.
pub fn parse_inline(text: &str) -> (String, Vec<(Range<usize>, InlineStyle)>) {
    let mut out = String::with_capacity(text.len());
    let mut spans: Vec<(Range<usize>, InlineStyle)> = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        // Inline code: `...`
        if bytes[i] == b'`' {
            if let Some(rel_end) = text[i + 1..].find('`') {
                let inner = &text[i + 1..i + 1 + rel_end];
                if !inner.is_empty() {
                    let start = out.len();
                    out.push_str(inner);
                    let end = out.len();
                    spans.push((start..end, InlineStyle::Code));
                    i = i + 1 + rel_end + 1;
                    continue;
                }
            }
        }

        // Bold: **...**
        if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            if let Some(rel_end) = text[i + 2..].find("**") {
                let inner = &text[i + 2..i + 2 + rel_end];
                if !inner.is_empty() {
                    let start = out.len();
                    out.push_str(inner);
                    let end = out.len();
                    spans.push((start..end, InlineStyle::Bold));
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }

        // Markdown link: [label](url) -> renders clean label in accent color
        if bytes[i] == b'[' {
            if let Some(close_bracket) = text[i + 1..].find("](") {
                let label_end = i + 1 + close_bracket;
                let after_open = label_end + 2;
                if let Some(close_paren) = text[after_open..].find(')') {
                    let label = &text[i + 1..label_end];
                    if !label.is_empty() {
                        let start = out.len();
                        out.push_str(label);
                        let end = out.len();
                        spans.push((start..end, InlineStyle::Link));
                        i = after_open + close_paren + 1;
                        continue;
                    }
                }
            }
        }

        // Italic: *...* (single star, not followed by whitespace)
        if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] != b' ' && bytes[i + 1] != b'*' {
            if let Some(rel_end) = text[i + 1..].find('*') {
                let inner = &text[i + 1..i + 1 + rel_end];
                if !inner.is_empty() && !inner.ends_with(' ') {
                    let start = out.len();
                    out.push_str(inner);
                    let end = out.len();
                    spans.push((start..end, InlineStyle::Italic));
                    i = i + 1 + rel_end + 1;
                    continue;
                }
            }
        }

        // Advance one UTF-8 character safely
        if let Some(ch) = text[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    (out, spans)
}

fn styled_inline_text(text: &str) -> AnyElement {
    let (plain, spans) = parse_inline(text);
    if spans.is_empty() {
        return div().w_full().min_w_0().child(plain).into_any_element();
    }
    let highlights: Vec<(Range<usize>, HighlightStyle)> = spans
        .into_iter()
        .map(|(range, style)| {
            let hs = match style {
                InlineStyle::Bold => HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    color: Some(c::text()),
                    ..Default::default()
                },
                InlineStyle::Italic => HighlightStyle {
                    font_style: Some(FontStyle::Italic),
                    color: Some(c::text_muted()),
                    ..Default::default()
                },
                InlineStyle::Code => HighlightStyle {
                    color: Some(c::accent()),
                    background_color: Some(c::element()),
                    ..Default::default()
                },
                InlineStyle::Link => HighlightStyle {
                    color: Some(c::blue()),
                    ..Default::default()
                },
            };
            (range, hs)
        })
        .collect();
    StyledText::new(plain)
        .with_highlights(highlights)
        .into_any_element()
}

/// Renders a Markdown string into a clean native GPUI element tree.
pub fn render_markdown(text: &str) -> AnyElement {
    let blocks = parse_blocks(text);
    let mut col = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(7.));

    for block in blocks {
        match block {
            MdBlock::Heading { level, text } => {
                let (size, weight, color) = match level {
                    1 => (17.0, FontWeight::BOLD, c::text()),
                    2 => (15.0, FontWeight::BOLD, c::accent()),
                    _ => (14.0, FontWeight::SEMIBOLD, c::text()),
                };
                let (plain, _) = parse_inline(&text);
                col = col.child(
                    div()
                        .w_full()
                        .pt(px(if level == 1 { 4. } else { 2. }))
                        .text_size(px(size))
                        .font_weight(weight)
                        .text_color(color)
                        .child(plain),
                );
            }
            MdBlock::CodeBlock { lang, code } => {
                let is_diff = lang.eq_ignore_ascii_case("diff");
                let lang_label = if lang.is_empty() {
                    "code".to_string()
                } else {
                    lang
                };
                let mut code_body = div()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .font_family(MONO)
                    .text_size(px(11.));

                for line in code.lines().take(120) {
                    if is_diff && line.starts_with('+') && !line.starts_with("+++") {
                        code_body = code_body.child(
                            div()
                                .w_full()
                                .px(px(4.))
                                .bg(c::green_tint())
                                .text_color(c::green())
                                .child(line.to_string()),
                        );
                    } else if is_diff && line.starts_with('-') && !line.starts_with("---") {
                        code_body = code_body.child(
                            div()
                                .w_full()
                                .px(px(4.))
                                .bg(c::red_tint())
                                .text_color(c::red())
                                .child(line.to_string()),
                        );
                    } else if is_diff && line.starts_with("@@") {
                        code_body = code_body.child(
                            div()
                                .w_full()
                                .px(px(4.))
                                .bg(c::surface())
                                .text_color(c::accent())
                                .child(line.to_string()),
                        );
                    } else {
                        code_body = code_body.child(
                            div()
                                .w_full()
                                .text_color(c::text())
                                .child(line.to_string()),
                        );
                    }
                }

                col = col.child(
                    div()
                        .w_full()
                        .flex_shrink_0()
                        .rounded(px(10.))
                        .bg(c::editor_dark())
                        .border_1()
                        .border_color(c::border_strong())
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .py(px(5.))
                                .bg(c::surface())
                                .border_b_1()
                                .border_color(c::border())
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(c::element())
                                        .font_family(MONO)
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c::accent())
                                        .child(lang_label),
                                ),
                        )
                        .child(code_body),
                );
            }
            MdBlock::Bullet(item) => {
                col = col.child(
                    div()
                        .w_full()
                        .pl(px(4.))
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .child(
                            div()
                                .mt(px(7.))
                                .size(px(5.))
                                .rounded_full()
                                .flex_none()
                                .bg(c::accent()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(14.))
                                .text_color(c::text())
                                .child(styled_inline_text(&item)),
                        ),
                );
            }
            MdBlock::Numbered { index, text } => {
                col = col.child(
                    div()
                        .w_full()
                        .pl(px(2.))
                        .flex()
                        .items_start()
                        .gap(px(7.))
                        .child(
                            div()
                                .flex_none()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(c::accent())
                                .pt(px(1.))
                                .child(format!("{index}.")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(14.))
                                .text_color(c::text())
                                .child(styled_inline_text(&text)),
                        ),
                );
            }
            MdBlock::Quote(q) => {
                col = col.child(
                    div()
                        .w_full()
                        .pl(px(10.))
                        .pr(px(10.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .bg(c::surface())
                        .border_l_2()
                        .border_color(c::accent())
                        .text_size(px(13.))
                        .text_color(c::text_muted())
                        .child(styled_inline_text(&q)),
                );
            }
            MdBlock::Rule => {
                col = col.child(
                    div()
                        .w_full()
                        .h(px(1.))
                        .mt(px(2.))
                        .mb(px(2.))
                        .bg(c::border_strong()),
                );
            }
            MdBlock::Paragraph(p) => {
                col = col.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(px(14.))
                        .text_color(c::text())
                        .child(styled_inline_text(&p)),
                );
            }
        }
    }

    col.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_code_blocks_lists_and_quotes() {
        let md = "\
# Velum Architecture
## Subsystems
### Details

Intro paragraph with **bold**, `code`, *italic*, and [docs](https://velum.dev).

- First bullet
* Second bullet
1. Step one
2. Step two

> Remember GUPP hooks.

---

```rust
fn main() {
    println!(\"hi\");
}
```";
        let blocks = parse_blocks(md);
        assert_eq!(blocks.len(), 11);
        assert_eq!(
            blocks[0],
            MdBlock::Heading {
                level: 1,
                text: "Velum Architecture".into()
            }
        );
        assert_eq!(
            blocks[1],
            MdBlock::Heading {
                level: 2,
                text: "Subsystems".into()
            }
        );
        assert_eq!(
            blocks[2],
            MdBlock::Heading {
                level: 3,
                text: "Details".into()
            }
        );
        assert!(matches!(&blocks[3], MdBlock::Paragraph(s) if s.contains("**bold**")));
        assert_eq!(blocks[4], MdBlock::Bullet("First bullet".into()));
        assert_eq!(blocks[5], MdBlock::Bullet("Second bullet".into()));
        assert_eq!(
            blocks[6],
            MdBlock::Numbered {
                index: "1".into(),
                text: "Step one".into()
            }
        );
        assert_eq!(
            blocks[7],
            MdBlock::Numbered {
                index: "2".into(),
                text: "Step two".into()
            }
        );
        assert_eq!(blocks[8], MdBlock::Quote("Remember GUPP hooks.".into()));
        assert_eq!(blocks[9], MdBlock::Rule);
        assert_eq!(
            blocks[10],
            MdBlock::CodeBlock {
                lang: "rust".into(),
                code: "fn main() {\n    println!(\"hi\");\n}".into()
            }
        );
    }

    #[test]
    fn inline_parser_handles_utf8_and_strips_markers() {
        let (plain, spans) =
            parse_inline("Café **Velum** uses `gpui` and *fast* [links](https://x.io) 🚀");
        assert_eq!(plain, "Café Velum uses gpui and fast links 🚀");
        assert_eq!(spans.len(), 4);
        assert_eq!(&plain[spans[0].0.clone()], "Velum");
        assert_eq!(spans[0].1, InlineStyle::Bold);
        assert_eq!(&plain[spans[1].0.clone()], "gpui");
        assert_eq!(spans[1].1, InlineStyle::Code);
        assert_eq!(&plain[spans[2].0.clone()], "fast");
        assert_eq!(spans[2].1, InlineStyle::Italic);
        assert_eq!(&plain[spans[3].0.clone()], "links");
        assert_eq!(spans[3].1, InlineStyle::Link);
    }
}
