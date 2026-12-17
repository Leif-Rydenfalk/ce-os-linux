//! Rich Markdown renderer + Interactive Capability Action Cards + Pure-Rust M-Pesa QR Canvas
//! for Kindly Messages (`boot-custom/ce-chat`).
//!
//! Renders directly inside chat bubbles:
//! - Full Markdown: headings (#/##/###), bold/italic/bold-italic/strikethrough, inline code,
//!   syntax-styled fenced code blocks with Copy button, Markdown tables, lists, blockquotes, links.
//! - Custom Interactive UI Buttons & Capability Action Cards:
//!   1. M-Pesa Pay QR Card (real scannable QR + real `ce cell call pay.mpesa` STK Push / Invoice — zero mock!)
//!   2. Open `https://<slug>.ce-net.com` Button Card (auto-detected & explicit)
//!   3. Deploy Site Card (`ce-deploy` -> `https://<slug>.ce-net.com`)
//!   4. Throttle Compute Card (`100% / 75% / 50% / 25% / Pause` live cgroups v2)
//!   5. Run Cell Action Card (`ce cell call <cell> <op> <payload>` / `ce-cell-launch`)

use crate::theme;
use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineSpan {
    Plain(String),
    Bold(String),
    Italic(String),
    BoldItalic(String),
    Strike(String),
    Code(String),
    Link { label: String, url: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdBlock {
    Heading { level: u8, text: String },
    Paragraph(Vec<InlineSpan>),
    BulletItem(Vec<InlineSpan>),
    NumberedItem { num: String, spans: Vec<InlineSpan> },
    BlockQuote(Vec<InlineSpan>),
    CodeBlock { lang: String, code: String },
    Table { headers: Vec<String>, rows: Vec<Vec<String>> },
    ActionCard(ChatActionCard),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatActionCard {
    MpesaPayQr {
        title: String,
        amount_kes: u64,
        #[serde(default)]
        phone: String,
        #[serde(default)]
        pay_channel: String,
        #[serde(default)]
        pay_target: String,
        #[serde(default)]
        reference: String,
    },
    OpenSite {
        slug: String,
        url: String,
        #[serde(default)]
        verified_tls: bool,
    },
    Deploy {
        #[serde(default = "default_dot")]
        src_dir: String,
        slug: String,
        #[serde(default = "default_one")]
        replicas: u32,
    },
    ThrottleCompute {
        #[serde(default = "default_throttle_title")]
        label: String,
        #[serde(default = "default_100")]
        current_pct: u32,
    },
    RunCellAction {
        label: String,
        cell: String,
        op: String,
        #[serde(default = "default_empty_json")]
        payload: String,
    },
}

fn default_dot() -> String {
    ".".into()
}
fn default_one() -> u32 {
    1
}
fn default_throttle_title() -> String {
    "Compute Throttle".into()
}
fn default_100() -> u32 {
    100
}
fn default_empty_json() -> String {
    "{}".into()
}

/// Outcome returned when a user clicks an interactive capability button inside a chat bubble.
#[derive(Clone, Debug)]
pub enum CardClickAction {
    OpenUrl(String),
    StatusToast(String),
}

/// Parses inline Markdown spans (bold, italic, inline code, links, bare URLs).
pub fn parse_inline_spans(input: &str) -> Vec<InlineSpan> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut i = 0;

    let flush_plain = |buf: &mut String, spans: &mut Vec<InlineSpan>| {
        if !buf.is_empty() {
            spans.push(InlineSpan::Plain(std::mem::take(buf)));
        }
    };

    while i < n {
        // Inline code `...`
        if chars[i] == '`' {
            if let Some(end) = (i + 1..n).find(|&j| chars[j] == '`') {
                flush_plain(&mut buf, &mut spans);
                let code: String = chars[i + 1..end].iter().collect();
                spans.push(InlineSpan::Code(code));
                i = end + 1;
                continue;
            }
        }
        // Markdown link [label](url)
        if chars[i] == '[' {
            if let Some(cb) = (i + 1..n).find(|&j| chars[j] == ']') {
                if cb + 1 < n && chars[cb + 1] == '(' {
                    if let Some(cp) = (cb + 2..n).find(|&j| chars[j] == ')') {
                        flush_plain(&mut buf, &mut spans);
                        let label: String = chars[i + 1..cb].iter().collect();
                        let url: String = chars[cb + 2..cp].iter().collect();
                        spans.push(InlineSpan::Link {
                            label,
                            url: sanitize_url(&url),
                        });
                        i = cp + 1;
                        continue;
                    }
                }
            }
        }
        // Bold+Italic ***...***
        if i + 2 < n && chars[i] == '*' && chars[i + 1] == '*' && chars[i + 2] == '*' {
            if let Some(end) = (i + 3..n.saturating_sub(2))
                .find(|&j| chars[j] == '*' && chars[j + 1] == '*' && chars[j + 2] == '*')
            {
                flush_plain(&mut buf, &mut spans);
                spans.push(InlineSpan::BoldItalic(chars[i + 3..end].iter().collect()));
                i = end + 3;
                continue;
            }
        }
        // Bold **...**
        if i + 1 < n && chars[i] == '*' && chars[i + 1] == '*' {
            if let Some(end) =
                (i + 2..n.saturating_sub(1)).find(|&j| chars[j] == '*' && chars[j + 1] == '*')
            {
                flush_plain(&mut buf, &mut spans);
                spans.push(InlineSpan::Bold(chars[i + 2..end].iter().collect()));
                i = end + 2;
                continue;
            }
        }
        // Strikethrough ~~...~~
        if i + 1 < n && chars[i] == '~' && chars[i + 1] == '~' {
            if let Some(end) =
                (i + 2..n.saturating_sub(1)).find(|&j| chars[j] == '~' && chars[j + 1] == '~')
            {
                flush_plain(&mut buf, &mut spans);
                spans.push(InlineSpan::Strike(chars[i + 2..end].iter().collect()));
                i = end + 2;
                continue;
            }
        }
        // Italic *...*
        if chars[i] == '*' && (i + 1 < n && !chars[i + 1].is_whitespace()) {
            if let Some(end) = (i + 1..n).find(|&j| chars[j] == '*') {
                if end > i + 1 {
                    flush_plain(&mut buf, &mut spans);
                    spans.push(InlineSpan::Italic(chars[i + 1..end].iter().collect()));
                    i = end + 1;
                    continue;
                }
            }
        }
        // Bare https:// or ce:// link
        let rem: String = chars[i..].iter().collect();
        if rem.starts_with("https://") || rem.starts_with("http://") || rem.starts_with("ce://") {
            let len = rem
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '<' | '>' | ',')
                })
                .unwrap_or(rem.len());
            let mut raw_url = rem[..len].to_string();
            while raw_url.ends_with('.') || raw_url.ends_with(';') {
                raw_url.pop();
            }
            if !raw_url.is_empty() {
                flush_plain(&mut buf, &mut spans);
                let clean = sanitize_url(&raw_url);
                spans.push(InlineSpan::Link {
                    label: clean.clone(),
                    url: clean,
                });
                i += raw_url.chars().count();
                continue;
            }
        }

        buf.push(chars[i]);
        i += 1;
    }
    flush_plain(&mut buf, &mut spans);
    spans
}

fn sanitize_url(url: &str) -> String {
    let t = url.trim();
    if let Some(rest) = t.strip_prefix("ce://web/") {
        if let Some((_, after)) = rest.split_once("/sites/") {
            let slug = after.split('/').next().unwrap_or("app");
            return format!("https://{slug}.ce-net.com");
        }
    }
    t.to_string()
}

fn split_table_row(line: &str) -> Vec<String> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(|s| s.trim().to_string())
        .collect()
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    t.contains('|')
        && t.chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
        && t.contains('-')
}

/// Parses full Markdown + embedded ```ce-card ... ``` JSON blocks + auto-detected
/// `https://<slug>.ce-net.com` action buttons!
pub fn parse_markdown_blocks(input: &str) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = input.lines().collect();
    let mut i = 0usize;
    let mut detected_sites: Vec<String> = Vec::new();

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block or ```ce-card block
        if let Some(fence_rest) = trimmed.strip_prefix("```") {
            let lang = fence_rest.trim().to_string();
            i += 1;
            let mut body_lines = Vec::new();
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                body_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            let code = body_lines.join("\n");
            if lang.eq_ignore_ascii_case("ce-card") {
                if let Ok(card) = serde_json::from_str::<ChatActionCard>(&code) {
                    blocks.push(MdBlock::ActionCard(card));
                    continue;
                }
            }
            blocks.push(MdBlock::CodeBlock { lang, code });
            continue;
        }

        // Headings # / ## / ###
        if let Some(h) = trimmed.strip_prefix("### ") {
            blocks.push(MdBlock::Heading { level: 3, text: h.trim().to_string() });
            i += 1;
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("## ") {
            blocks.push(MdBlock::Heading { level: 2, text: h.trim().to_string() });
            i += 1;
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("# ") {
            blocks.push(MdBlock::Heading { level: 1, text: h.trim().to_string() });
            i += 1;
            continue;
        }

        // Markdown Table (header row + separator row + 0+ body rows)
        if trimmed.contains('|') && i + 1 < lines.len() && is_table_separator(lines[i + 1]) {
            let headers = split_table_row(trimmed);
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() {
                let rline = lines[i].trim();
                if rline.is_empty() || !rline.contains('|') {
                    break;
                }
                rows.push(split_table_row(rline));
                i += 1;
            }
            blocks.push(MdBlock::Table { headers, rows });
            continue;
        }

        // Blockquote
        if let Some(q) = trimmed.strip_prefix("> ") {
            blocks.push(MdBlock::BlockQuote(parse_inline_spans(q)));
            i += 1;
            continue;
        }

        // Bullet list
        if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            collect_ce_net_sites(item, &mut detected_sites);
            blocks.push(MdBlock::BulletItem(parse_inline_spans(item)));
            i += 1;
            continue;
        }

        // Numbered list `1. ...`
        if let Some((num, rest)) = split_numbered_list(trimmed) {
            collect_ce_net_sites(rest, &mut detected_sites);
            blocks.push(MdBlock::NumberedItem {
                num: num.to_string(),
                spans: parse_inline_spans(rest),
            });
            i += 1;
            continue;
        }

        collect_ce_net_sites(trimmed, &mut detected_sites);
        blocks.push(MdBlock::Paragraph(parse_inline_spans(trimmed)));
        i += 1;
    }

    // Auto-surface interactive "Open https://<slug>.ce-net.com" action button for any ce-net.com site link
    for slug in detected_sites {
        let already = blocks.iter().any(|b| {
            matches!(b, MdBlock::ActionCard(ChatActionCard::OpenSite { slug: s, .. }) if s == &slug)
        });
        if !already {
            blocks.push(MdBlock::ActionCard(ChatActionCard::OpenSite {
                url: format!("https://{slug}.ce-net.com"),
                slug,
                verified_tls: true,
            }));
        }
    }

    blocks
}

fn split_numbered_list(s: &str) -> Option<(&str, &str)> {
    let dot = s.find(". ")?;
    if dot == 0 || dot > 3 {
        return None;
    }
    let num = &s[..dot];
    if num.chars().all(|c| c.is_ascii_digit()) {
        Some((num, &s[dot + 2..]))
    } else {
        None
    }
}

fn collect_ce_net_sites(line: &str, out: &mut Vec<String>) {
    let mut rem = line;
    while let Some(pos) = rem.find("https://") {
        let tail = &rem[pos + 8..];
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '/' | ')' | ']' | '"' | '\'' | '<' | '>' | ',' | ';')
            })
            .unwrap_or(tail.len());
        let host = &tail[..end];
        if let Some(slug) = host.strip_suffix(".ce-net.com") {
            let s = slug.trim().to_ascii_lowercase();
            if !s.is_empty()
                && s != "<slug>"
                && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                && !out.contains(&s)
            {
                out.push(s);
            }
        }
        rem = &tail[end..];
    }
}

/// Renders Markdown + interactive capability action cards inside an `egui::Ui` chat bubble.
pub fn render_rich_bubble(
    ui: &mut egui::Ui,
    text: &str,
    extra_cards: &[ChatActionCard],
) -> Option<CardClickAction> {
    let mut clicked: Option<CardClickAction> = None;
    let blocks = parse_markdown_blocks(text);

    for block in &blocks {
        match block {
            MdBlock::Heading { level, text } => {
                let sz = match level {
                    1 => 18.0,
                    2 => 15.5,
                    _ => 14.0,
                };
                ui.add_space(4.0);
                ui.label(egui::RichText::new(text).size(sz).strong().color(theme::ink()));
                ui.add_space(2.0);
            }
            MdBlock::Paragraph(spans) => {
                if let Some(a) = render_inline_row(ui, spans, false) {
                    clicked = Some(a);
                }
            }
            MdBlock::BulletItem(spans) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("•").size(13.5).strong().color(theme::amber()));
                    if let Some(a) = render_inline_spans_into(ui, spans) {
                        clicked = Some(a);
                    }
                });
            }
            MdBlock::NumberedItem { num, spans } => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(format!("{num}."))
                            .size(13.0)
                            .strong()
                            .color(theme::amber()),
                    );
                    if let Some(a) = render_inline_spans_into(ui, spans) {
                        clicked = Some(a);
                    }
                });
            }
            MdBlock::BlockQuote(spans) => {
                egui::Frame::new()
                    .fill(theme::bg_surface())
                    .stroke(egui::Stroke::new(1.0_f32, theme::amber().gamma_multiply(0.5)))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        if let Some(a) = render_inline_row(ui, spans, true) {
                            clicked = Some(a);
                        }
                    });
            }
            MdBlock::CodeBlock { lang, code } => {
                ui.add_space(4.0);
                let code_bg = if theme::is_dark() {
                    egui::Color32::from_rgb(13, 17, 15)
                } else {
                    egui::Color32::from_rgb(241, 244, 248)
                };
                egui::Frame::new()
                    .fill(code_bg)
                    .stroke(egui::Stroke::new(1.0_f32, theme::border()))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let badge = if lang.is_empty() { "code" } else { lang.as_str() };
                            ui.label(
                                egui::RichText::new(badge)
                                    .size(10.5)
                                    .strong()
                                    .monospace()
                                    .color(theme::cyan()),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Copy").clicked() {
                                    ui.ctx().copy_text(code.clone());
                                    clicked = Some(CardClickAction::StatusToast(
                                        "Code block copied to clipboard.".into(),
                                    ));
                                }
                            });
                        });
                        ui.add_space(3.0);
                        render_syntax_highlighted_code(ui, code);
                    });
                ui.add_space(4.0);
            }
            MdBlock::Table { headers, rows } => {
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(theme::bg_surface())
                    .stroke(egui::Stroke::new(1.0_f32, theme::border()))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        egui::Grid::new(ui.next_auto_id())
                            .striped(true)
                            .spacing([12.0, 5.0])
                            .show(ui, |ui| {
                                for h in headers {
                                    ui.label(
                                        egui::RichText::new(h)
                                            .size(12.0)
                                            .strong()
                                            .color(theme::ink()),
                                    );
                                }
                                ui.end_row();
                                for r in rows {
                                    for cell in r {
                                        ui.label(
                                            egui::RichText::new(cell)
                                                .size(12.0)
                                                .color(theme::ink_dim()),
                                        );
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                ui.add_space(4.0);
            }
            MdBlock::ActionCard(card) => {
                if let Some(a) = render_action_card(ui, card) {
                    clicked = Some(a);
                }
            }
        }
    }

    for card in extra_cards {
        if let Some(a) = render_action_card(ui, card) {
            clicked = Some(a);
        }
    }

    clicked
}

fn render_inline_row(
    ui: &mut egui::Ui,
    spans: &[InlineSpan],
    italics_all: bool,
) -> Option<CardClickAction> {
    let mut act = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for sp in spans {
            match sp {
                InlineSpan::Plain(t) => {
                    let mut rt = egui::RichText::new(t).size(13.5).color(theme::ink());
                    if italics_all {
                        rt = rt.italics();
                    }
                    ui.label(rt);
                }
                InlineSpan::Bold(t) => {
                    ui.label(egui::RichText::new(t).size(13.5).strong().color(theme::ink()));
                }
                InlineSpan::Italic(t) => {
                    ui.label(egui::RichText::new(t).size(13.5).italics().color(theme::ink()));
                }
                InlineSpan::BoldItalic(t) => {
                    ui.label(
                        egui::RichText::new(t)
                            .size(13.5)
                            .strong()
                            .italics()
                            .color(theme::ink()),
                    );
                }
                InlineSpan::Strike(t) => {
                    ui.label(
                        egui::RichText::new(t)
                            .size(13.5)
                            .strikethrough()
                            .color(theme::ink_dim()),
                    );
                }
                InlineSpan::Code(t) => {
                    let bg = if theme::is_dark() {
                        egui::Color32::from_rgb(28, 34, 30)
                    } else {
                        egui::Color32::from_rgb(232, 238, 245)
                    };
                    ui.label(
                        egui::RichText::new(format!(" {t} "))
                            .size(12.5)
                            .monospace()
                            .background_color(bg)
                            .color(theme::cyan()),
                    );
                }
                InlineSpan::Link { label, url } => {
                    if ui
                        .link(egui::RichText::new(label).size(13.5).color(theme::cyan()))
                        .clicked()
                    {
                        act = Some(CardClickAction::OpenUrl(url.clone()));
                    }
                }
            }
        }
    });
    act
}

fn render_inline_spans_into(ui: &mut egui::Ui, spans: &[InlineSpan]) -> Option<CardClickAction> {
    let mut act = None;
    for sp in spans {
        match sp {
            InlineSpan::Plain(t) => {
                ui.label(egui::RichText::new(t).size(13.5).color(theme::ink()));
            }
            InlineSpan::Bold(t) => {
                ui.label(egui::RichText::new(t).size(13.5).strong().color(theme::ink()));
            }
            InlineSpan::Italic(t) => {
                ui.label(egui::RichText::new(t).size(13.5).italics().color(theme::ink()));
            }
            InlineSpan::BoldItalic(t) => {
                ui.label(egui::RichText::new(t).size(13.5).strong().italics().color(theme::ink()));
            }
            InlineSpan::Strike(t) => {
                ui.label(egui::RichText::new(t).size(13.5).strikethrough().color(theme::ink_dim()));
            }
            InlineSpan::Code(t) => {
                ui.label(egui::RichText::new(t).size(12.5).monospace().color(theme::cyan()));
            }
            InlineSpan::Link { label, url } => {
                if ui
                    .link(egui::RichText::new(label).size(13.5).color(theme::cyan()))
                    .clicked()
                {
                    act = Some(CardClickAction::OpenUrl(url.clone()));
                }
            }
        }
    }
    act
}

/// Lightweight syntax-styled code block renderer using `egui::text::LayoutJob`.
fn render_syntax_highlighted_code(ui: &mut egui::Ui, code: &str) {
    let mut job = egui::text::LayoutJob::default();
    let font = egui::FontId::monospace(12.0);
    let kw_color = if theme::is_dark() {
        egui::Color32::from_rgb(245, 165, 36)
    } else {
        egui::Color32::from_rgb(0, 92, 197)
    };
    let str_color = if theme::is_dark() {
        egui::Color32::from_rgb(138, 214, 118)
    } else {
        egui::Color32::from_rgb(24, 128, 56)
    };
    let cmt_color = theme::ink_dim();
    let base_color = theme::ink();
    let keywords = [
        "fn", "let", "mut", "pub", "struct", "enum", "impl", "use", "match", "if", "else",
        "for", "while", "return", "async", "await", "def", "class", "import", "from", "const",
        "function", "export", "true", "false", "None", "Some", "Ok", "Err",
    ];

    for (li, line) in code.lines().enumerate() {
        if li > 0 {
            job.append("\n", 0.0, egui::TextFormat::simple(font.clone(), base_color));
        }
        let trim = line.trim_start();
        if trim.starts_with("//") || trim.starts_with('#') {
            job.append(line, 0.0, egui::TextFormat::simple(font.clone(), cmt_color));
            continue;
        }
        let mut cur = String::new();
        let mut in_str = false;
        let mut str_quote = '"';
        for ch in line.chars() {
            if in_str {
                cur.push(ch);
                if ch == str_quote {
                    job.append(&cur, 0.0, egui::TextFormat::simple(font.clone(), str_color));
                    cur.clear();
                    in_str = false;
                }
            } else if ch == '"' || ch == '\'' {
                if !cur.is_empty() {
                    append_token(&mut job, &cur, &font, kw_color, base_color, &keywords);
                    cur.clear();
                }
                in_str = true;
                str_quote = ch;
                cur.push(ch);
            } else if ch.is_alphanumeric() || ch == '_' {
                cur.push(ch);
            } else {
                if !cur.is_empty() {
                    append_token(&mut job, &cur, &font, kw_color, base_color, &keywords);
                    cur.clear();
                }
                let mut s = String::new();
                s.push(ch);
                job.append(&s, 0.0, egui::TextFormat::simple(font.clone(), base_color));
            }
        }
        if !cur.is_empty() {
            let color = if in_str { str_color } else { base_color };
            if in_str {
                job.append(&cur, 0.0, egui::TextFormat::simple(font.clone(), color));
            } else {
                append_token(&mut job, &cur, &font, kw_color, base_color, &keywords);
            }
        }
    }
    ui.label(job);
}

fn append_token(
    job: &mut egui::text::LayoutJob,
    tok: &str,
    font: &egui::FontId,
    kw_color: egui::Color32,
    base_color: egui::Color32,
    keywords: &[&str],
) {
    let color = if keywords.contains(&tok) {
        kw_color
    } else {
        base_color
    };
    job.append(tok, 0.0, egui::TextFormat::simple(font.clone(), color));
}

fn render_action_card(ui: &mut egui::Ui, card: &ChatActionCard) -> Option<CardClickAction> {
    let mut clicked = None;
    ui.add_space(6.0);
    match card {
        ChatActionCard::MpesaPayQr {
            title,
            amount_kes,
            phone,
            pay_channel,
            pay_target,
            reference,
        } => {
            let ch = if pay_channel.is_empty() { "MPESA" } else { pay_channel.as_str() };
            let tgt = if pay_target.is_empty() { "pay.mpesa" } else { pay_target.as_str() };
            let r = if reference.is_empty() { "CE-CHAT" } else { reference.as_str() };
            let qr_payload = format!("MPESA|CH={ch}|TO={tgt}|KES={amount_kes}|REF={r}|APP=ce-net");
            egui::Frame::new()
                .fill(theme::emerald().gamma_multiply(0.10))
                .stroke(egui::Stroke::new(1.0_f32, theme::emerald()))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        // Draw real scannable QR code on egui painter
                        if let Ok(mat) = mini_qr_encode(&qr_payload) {
                            let side = 88.0;
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(side, side),
                                egui::Sense::hover(),
                            );
                            let painter = ui.painter();
                            painter.rect_filled(rect, 4.0, egui::Color32::WHITE);
                            let quiet = 2usize;
                            let total = mat.size + quiet * 2;
                            let cell = side / total as f32;
                            let dark = egui::Color32::from_rgb(17, 22, 18);
                            for y in 0..mat.size {
                                for x in 0..mat.size {
                                    if mat.modules[y * mat.size + x] {
                                        let r_mod = egui::Rect::from_min_size(
                                            egui::pos2(
                                                rect.min.x + (x + quiet) as f32 * cell,
                                                rect.min.y + (y + quiet) as f32 * cell,
                                            ),
                                            egui::vec2(cell, cell),
                                        );
                                        painter.rect_filled(r_mod, 0.0, dark);
                                    }
                                }
                            }
                        }
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new(format!("M-Pesa Pay · {title}"))
                                    .size(13.0)
                                    .strong()
                                    .color(theme::emerald()),
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "Amount: KES {amount_kes}  ·  Ref: {r}  ·  {ch} {tgt}"
                                ))
                                .size(11.5)
                                .color(theme::ink()),
                            );
                            ui.horizontal(|ui| {
                                if ui.small_button("Create Real pay.mpesa Invoice").clicked() {
                                    let res = invoke_real_mpesa_invoice(*amount_kes, phone, r);
                                    clicked = Some(CardClickAction::StatusToast(res));
                                }
                                if ui.small_button("Send Real STK Push").clicked() {
                                    let res = invoke_real_mpesa_stk(*amount_kes, phone, r);
                                    clicked = Some(CardClickAction::StatusToast(res));
                                }
                            });
                        });
                    });
                });
        }
        ChatActionCard::OpenSite {
            slug,
            url,
            verified_tls,
        } => {
            egui::Frame::new()
                .fill(theme::amber().gamma_multiply(0.11))
                .stroke(egui::Stroke::new(1.0_f32, theme::amber()))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let tag = if *verified_tls { "TLS HTTPS" } else { "ce-net Site" };
                        ui.label(
                            egui::RichText::new(format!("{tag} · {slug}"))
                                .size(12.0)
                                .strong()
                                .color(theme::amber()),
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(format!("Open {url}"))
                                        .size(11.5)
                                        .strong()
                                        .color(theme::on_accent()),
                                )
                                .fill(theme::amber())
                                .corner_radius(6.0),
                            )
                            .clicked()
                        {
                            clicked = Some(CardClickAction::OpenUrl(url.clone()));
                        }
                    });
                });
        }
        ChatActionCard::Deploy {
            src_dir,
            slug,
            replicas,
        } => {
            egui::Frame::new()
                .fill(theme::cyan().gamma_multiply(0.10))
                .stroke(egui::Stroke::new(1.0_f32, theme::cyan()))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "Deploy {src_dir} -> https://{slug}.ce-net.com (replicas={replicas})"
                            ))
                            .size(12.0)
                            .strong()
                            .color(theme::cyan()),
                        );
                        if ui.small_button("Deploy Now").clicked() {
                            let msg = invoke_deploy_now(src_dir, slug, *replicas);
                            clicked = Some(CardClickAction::StatusToast(msg));
                        }
                    });
                });
        }
        ChatActionCard::ThrottleCompute { label, current_pct } => {
            egui::Frame::new()
                .fill(theme::bg_surface())
                .stroke(egui::Stroke::new(1.0_f32, theme::border()))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(format!("{label} ({current_pct}%):"))
                                .size(12.0)
                                .strong()
                                .color(theme::ink()),
                        );
                        for pct in [100u32, 75, 50, 25, 0] {
                            let lbl = if pct == 0 {
                                "Pause".to_string()
                            } else {
                                format!("{pct}%")
                            };
                            if ui.small_button(lbl).clicked() {
                                let msg = apply_compute_throttle(pct);
                                clicked = Some(CardClickAction::StatusToast(msg));
                            }
                        }
                    });
                });
        }
        ChatActionCard::RunCellAction {
            label,
            cell,
            op,
            payload,
        } => {
            egui::Frame::new()
                .fill(theme::bg_surface())
                .stroke(egui::Stroke::new(1.0_f32, theme::cyan().gamma_multiply(0.6)))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("{label} ({cell} · {op})"))
                                .size(12.0)
                                .strong()
                                .color(theme::ink()),
                        );
                        if ui.small_button("Run Cell Action").clicked() {
                            let msg = invoke_cell_action(cell, op, payload);
                            clicked = Some(CardClickAction::StatusToast(msg));
                        }
                    });
                });
        }
    }
    clicked
}

fn find_ce_bin() -> String {
    if let Ok(home) = std::env::var("HOME") {
        let p = format!("{home}/.local/bin/ce");
        if std::path::Path::new(&p).is_file() {
            return p;
        }
    }
    if std::path::Path::new("/usr/local/bin/ce").is_file() {
        return "/usr/local/bin/ce".into();
    }
    "ce".into()
}

fn invoke_real_mpesa_invoice(amount_kes: u64, phone: &str, reference: &str) -> String {
    let ce = find_ce_bin();
    let req = json!({
        "acct": std::env::var("USER").unwrap_or_else(|_| "member".into()),
        "phone": if phone.trim().is_empty() { Value::Null } else { Value::String(phone.trim().to_string()) },
        "amount_kes": amount_kes.max(1),
        "reference": reference,
        "description": format!("Kindly M-Pesa Payment KES {amount_kes}"),
        "settlement_kind": "FiatKesDirect",
        "idempotency_key": format!("chat-inv-{reference}-{amount_kes}"),
    });
    match Command::new(&ce)
        .args(["cell", "call", "pay.mpesa", "CreateManualInvoice", &req.to_string()])
        .output()
    {
        Ok(o) if o.status.success() => format!(
            "pay.mpesa invoice created: {}",
            String::from_utf8_lossy(&o.stdout).trim().chars().take(160).collect::<String>()
        ),
        Ok(o) => format!(
            "pay.mpesa: {}",
            String::from_utf8_lossy(&o.stderr).trim().chars().take(160).collect::<String>()
        ),
        Err(e) => format!("pay.mpesa call failed: {e}"),
    }
}

fn invoke_real_mpesa_stk(amount_kes: u64, phone: &str, reference: &str) -> String {
    if phone.trim().is_empty() {
        return "Enter a Kenyan M-Pesa phone (+2547...) in the AI tab or card to send STK Push.".into();
    }
    let ce = find_ce_bin();
    let req = json!({
        "acct": std::env::var("USER").unwrap_or_else(|_| "member".into()),
        "phone": phone.trim(),
        "amount_kes": amount_kes.max(1),
        "reference": reference,
        "description": format!("Kindly M-Pesa STK Push KES {amount_kes}"),
        "tx_type": "CustomerPayBillOnline",
        "settlement_kind": "FiatKesDirect",
        "idempotency_key": format!("chat-stk-{reference}-{amount_kes}"),
    });
    match Command::new(&ce)
        .args(["cell", "call", "pay.mpesa", "StkPush", &req.to_string()])
        .output()
    {
        Ok(o) if o.status.success() => format!(
            "pay.mpesa STK Push: {}",
            String::from_utf8_lossy(&o.stdout).trim().chars().take(160).collect::<String>()
        ),
        Ok(o) => format!(
            "pay.mpesa STK Push: {}",
            String::from_utf8_lossy(&o.stderr).trim().chars().take(160).collect::<String>()
        ),
        Err(e) => format!("pay.mpesa STK Push failed: {e}"),
    }
}

fn invoke_deploy_now(src_dir: &str, slug: &str, replicas: u32) -> String {
    match Command::new("/usr/local/bin/ce-deploy")
        .args([src_dir, "--name", slug, "--replicas", &replicas.max(1).to_string(), "--comms"])
        .output()
    {
        Ok(o) if o.status.success() => format!("Deployed https://{slug}.ce-net.com (ce://site/{slug})"),
        Ok(o) => format!("ce-deploy: {}", String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => format!("ce-deploy unavailable: {e}"),
    }
}

fn apply_compute_throttle(pct: u32) -> String {
    let clamped = pct.min(100);
    let cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(4);
    let quota = if clamped == 0 {
        "1%".to_string()
    } else {
        format!("{}%", clamped * cores)
    };
    for slice in ["ce-ai.slice", "ce-compute.slice"] {
        let _ = Command::new("systemctl")
            .args(["set-property", "--runtime", slice, &format!("CPUQuota={quota}")])
            .status();
    }
    if clamped == 0 {
        "Compute paused (1% CPUQuota applied to ce-ai.slice & ce-compute.slice)".into()
    } else {
        format!("Compute throttle set to {clamped}% ({quota} across {cores} cores)")
    }
}

fn invoke_cell_action(cell: &str, op: &str, payload: &str) -> String {
    let ce = find_ce_bin();
    match Command::new(&ce)
        .args(["cell", "call", cell, op, payload])
        .output()
    {
        Ok(o) if o.status.success() => format!(
            "{cell}.{op}: {}",
            String::from_utf8_lossy(&o.stdout).trim().chars().take(180).collect::<String>()
        ),
        Ok(o) => format!(
            "{cell}.{op} failed: {}",
            String::from_utf8_lossy(&o.stderr).trim().chars().take(180).collect::<String>()
        ),
        Err(e) => format!("ce cell call failed: {e}"),
    }
}

// Compact pure-Rust QR encoder (ISO 18004 Byte mode EC-M, Versions 1..=6) for inline M-Pesa Pay cards
struct MiniQr {
    size: usize,
    modules: Vec<bool>,
}

const SPECS_M: &[(usize, usize, usize, usize, usize, &[usize])] = &[
    (1, 21, 10, 1, 16, &[]),
    (2, 25, 16, 1, 28, &[6, 18]),
    (3, 29, 26, 1, 44, &[6, 22]),
    (4, 33, 18, 2, 32, &[6, 26]),
    (5, 37, 24, 2, 43, &[6, 30]),
    (6, 41, 16, 4, 27, &[6, 34]),
];

const FMT_M: [u16; 8] = [0x5412, 0x5125, 0x5E7C, 0x5B4B, 0x45F9, 0x40CE, 0x4F97, 0x4AA0];

fn mini_qr_encode(text: &str) -> Result<MiniQr, String> {
    let bytes = text.as_bytes();
    let &(_ver, n, ec_len, nblocks, data_per, align) = SPECS_M
        .iter()
        .find(|&&(_, _, _, nb, dp, _)| 4 + 8 + bytes.len() * 8 <= nb * dp * 8)
        .ok_or_else(|| "QR payload > 106 bytes".to_string())?;
    let total_data = nblocks * data_per;
    let mut bits = Vec::new();
    let push = |v: u32, len: usize, b: &mut Vec<bool>| {
        for k in (0..len).rev() {
            b.push(((v >> k) & 1) != 0);
        }
    };
    push(0b0100, 4, &mut bits);
    push(bytes.len() as u32, 8, &mut bits);
    for &byte in bytes {
        push(byte as u32, 8, &mut bits);
    }
    let term = (total_data * 8 - bits.len()).min(4);
    push(0, term, &mut bits);
    while bits.len() % 8 != 0 {
        bits.push(false);
    }
    let mut data_cw: Vec<u8> = bits
        .chunks(8)
        .map(|c| c.iter().fold(0u8, |acc, &bit| (acc << 1) | u8::from(bit)))
        .collect();
    let mut pad = false;
    while data_cw.len() < total_data {
        data_cw.push(if pad { 0x11 } else { 0xEC });
        pad = !pad;
    }

    let gf_mul = |mut a: u8, mut b: u8| -> u8 {
        let mut r = 0u8;
        for _ in 0..8 {
            if (b & 1) != 0 {
                r ^= a;
            }
            let hi = (a & 0x80) != 0;
            a <<= 1;
            if hi {
                a ^= 0x1D;
            }
            b >>= 1;
        }
        r
    };
    let mut gen = vec![0u8; ec_len];
    gen[ec_len - 1] = 1;
    let mut root = 1u8;
    for _ in 0..ec_len {
        for j in 0..ec_len {
            gen[j] = gf_mul(gen[j], root);
            if j + 1 < ec_len {
                gen[j] ^= gen[j + 1];
            }
        }
        root = gf_mul(root, 2);
    }
    let mut dblocks = Vec::new();
    let mut eblocks = Vec::new();
    for b in 0..nblocks {
        let blk = data_cw[b * data_per..(b + 1) * data_per].to_vec();
        let mut rem = vec![0u8; ec_len];
        for &byte in &blk {
            let f = byte ^ rem[0];
            rem.rotate_left(1);
            rem[ec_len - 1] = 0;
            for (r, &g) in rem.iter_mut().zip(gen.iter()) {
                *r ^= gf_mul(g, f);
            }
        }
        dblocks.push(blk);
        eblocks.push(rem);
    }
    let mut all_cw = Vec::new();
    for i in 0..data_per {
        for blk in &dblocks {
            all_cw.push(blk[i]);
        }
    }
    for i in 0..ec_len {
        for ec in &eblocks {
            all_cw.push(ec[i]);
        }
    }

    let mut grid = vec![false; n * n];
    let mut func = vec![false; n * n];
    let set_f = |g: &mut [bool], f: &mut [bool], x: usize, y: usize, d: bool| {
        if x < n && y < n {
            g[y * n + x] = d;
            f[y * n + x] = true;
        }
    };
    for &(ox, oy) in &[(0usize, 0usize), (n - 7, 0), (0, n - 7)] {
        for dy in -1isize..=7 {
            for dx in -1isize..=7 {
                let x = ox as isize + dx;
                let y = oy as isize + dy;
                if x < 0 || y < 0 || x >= n as isize || y >= n as isize {
                    continue;
                }
                let in_b = (0..=6).contains(&dx) && (0..=6).contains(&dy);
                let dark = in_b
                    && (dx == 0
                        || dx == 6
                        || dy == 0
                        || dy == 6
                        || ((2..=4).contains(&dx) && (2..=4).contains(&dy)));
                set_f(&mut grid, &mut func, x as usize, y as usize, dark);
            }
        }
    }
    for i in 8..(n - 8) {
        set_f(&mut grid, &mut func, i, 6, i % 2 == 0);
        set_f(&mut grid, &mut func, 6, i, i % 2 == 0);
    }
    for &cy in align {
        for &cx in align {
            if (cx <= 8 && cy <= 8) || (cx >= n - 9 && cy <= 8) || (cx <= 8 && cy >= n - 9) {
                continue;
            }
            for dy in -2isize..=2 {
                for dx in -2isize..=2 {
                    let dark = dx.abs().max(dy.abs()) != 1;
                    set_f(&mut grid, &mut func, (cx as isize + dx) as usize, (cy as isize + dy) as usize, dark);
                }
            }
        }
    }
    for i in 0..9 {
        if i != 6 {
            func[i * n + 8] = true;
            func[8 * n + i] = true;
        }
    }
    for i in (n - 8)..n {
        func[i * n + 8] = true;
        func[8 * n + i] = true;
    }
    set_f(&mut grid, &mut func, 8, n - 8, true);

    let mut bidx = 0usize;
    let total_bits = all_cw.len() * 8;
    let mut right = n as isize - 1;
    let mut up = true;
    while right >= 1 {
        if right == 6 {
            right -= 1;
        }
        for step in 0..n {
            let y = if up { n - 1 - step } else { step };
            for dx in 0..2 {
                let x = (right - dx) as usize;
                if !func[y * n + x] {
                    let dark = if bidx < total_bits {
                        ((all_cw[bidx / 8] >> (7 - (bidx % 8))) & 1) != 0
                    } else {
                        false
                    };
                    // Apply mask 0: (x + y) % 2 == 0
                    grid[y * n + x] = if (x + y) % 2 == 0 { !dark } else { dark };
                    bidx += 1;
                }
            }
        }
        up = !up;
        right -= 2;
    }
    let fb = FMT_M[0];
    let fbit = |i: usize| ((fb >> i) & 1) != 0;
    for i in 0..=5 {
        grid[i * n + 8] = fbit(i);
    }
    grid[7 * n + 8] = fbit(6);
    grid[8 * n + 8] = fbit(7);
    grid[8 * n + 7] = fbit(8);
    for i in 9..15 {
        grid[8 * n + (14 - i)] = fbit(i);
    }
    for i in 0..8 {
        grid[8 * n + (n - 1 - i)] = fbit(i);
    }
    for i in 8..15 {
        grid[(n - 15 + i) * n + 8] = fbit(i);
    }
    grid[(n - 8) * n + 8] = true;

    Ok(MiniQr { size: n, modules: grid })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_markdown_tables_code_and_action_cards() {
        let sample = "\
# Welcome to ce-net
Here is **bold**, *italic*, `ce-find` and https://bakery.ce-net.com

| App | License |
| --- | --- |
| LibreOffice | MPL-2.0 |
| GIMP | GPL-3.0 |

```rust
fn main() { println!(\"ok\"); }
```

```ce-card
{\"kind\":\"mpesa_pay_qr\",\"title\":\"AI Credits\",\"amount_kes\":100,\"reference\":\"REF-1\"}
```

```ce-card
{\"kind\":\"throttle_compute\",\"label\":\"Cluster Throttle\",\"current_pct\":75}
```

```ce-card
{\"kind\":\"run_cell_action\",\"label\":\"Check M-Pesa\",\"cell\":\"pay.mpesa\",\"op\":\"HealthOp\",\"payload\":\"null\"}
```
";
        let blocks = parse_markdown_blocks(sample);
        assert!(blocks.iter().any(|b| matches!(b, MdBlock::Heading { level: 1, .. })));
        assert!(blocks.iter().any(|b| matches!(b, MdBlock::Table { headers, rows } if headers.len() == 2 && rows.len() == 2)));
        assert!(blocks.iter().any(|b| matches!(b, MdBlock::CodeBlock { lang, .. } if lang == "rust")));
        assert!(blocks.iter().any(|b| matches!(b, MdBlock::ActionCard(ChatActionCard::MpesaPayQr { amount_kes: 100, .. }))));
        assert!(blocks.iter().any(|b| matches!(b, MdBlock::ActionCard(ChatActionCard::ThrottleCompute { current_pct: 75, .. }))));
        assert!(blocks.iter().any(|b| matches!(b, MdBlock::ActionCard(ChatActionCard::RunCellAction { cell, .. }) if cell == "pay.mpesa")));
        assert!(blocks.iter().any(|b| matches!(b, MdBlock::ActionCard(ChatActionCard::OpenSite { slug, .. }) if slug == "bakery")));
    }

    #[test]
    fn mini_qr_encodes_mpesa_payload() {
        let q = mini_qr_encode("MPESA|CH=TILL|TO=174379|KES=100|REF=CE-1|APP=ce-net").unwrap();
        assert!(q.size >= 25);
        assert_eq!(q.modules.len(), q.size * q.size);
    }
}
