//! Lightweight, zero-external-dependency Markdown & LaTeX rich-text layout engine.
//!
//! Designed for extreme speed and smooth 60/120fps rendering across all three
//! annotation output targets:
//! - Live `iced::widget::canvas` rendering (`render.rs`)
//! - Offscreen high-DPI rasterization for PNG/JPG/print (`rasterize.rs`)
//! - Native pure-vector PDF `/AP` appearance streams (`pdf_sync.rs`)
//!
//! Editing stays on the raw Markdown/LaTeX source string (preserving full IME,
//! copy/paste, and external PDF editor `/Contents` editability), while display
//! and export render cached vector primitives from an `O(1)` LRU cache.

use std::num::NonZeroUsize;
use std::sync::{Arc, LazyLock, Mutex};

use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{self as iced_text, Paragraph as _};
use iced::{Color, Point, Rectangle, Size};
use lru::LruCache;

use super::model::FontChoice;

const RICH_LAYOUT_CACHE_CAP: usize = 256;
const RUN_MEASURE_CACHE_CAP: usize = 1024;
const MAX_MATH_DEPTH: usize = 24;

/// Semantic color slot for a rich-text primitive so cached layouts stay
/// palette-independent and can be tinted at draw time for any surface color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RichTone {
    /// Primary body text and mathematical symbols.
    Primary,
    /// Slightly muted ink for blockquotes and list markers.
    Muted,
    /// Subtle translucent pill/card surface for inline code and fenced blocks.
    CodeBg,
    /// Quote left accent bar and horizontal divider rules.
    Rule,
    /// Bubble `[tag]` soft pill surface & text.
    SoftPillBg,
    SoftPillText,
    /// Bubble `[[tag]]` solid pill surface & text.
    SolidPillBg,
    SolidPillText,
}

/// Concrete palette passed at render time to resolve [`RichTone`] values.
#[derive(Debug, Clone, Copy)]
pub struct RichPalette {
    pub primary: Color,
    pub muted: Color,
    pub code_bg: Color,
    pub rule: Color,
    pub soft_pill_bg: Color,
    pub soft_pill_text: Color,
    pub solid_pill_bg: Color,
    pub solid_pill_text: Color,
}

impl RichPalette {
    /// Derives a balanced palette from a single foreground ink color (Text & MarginNote).
    pub fn from_ink(ink: Color) -> Self {
        let luma = 0.2126 * ink.r + 0.7152 * ink.g + 0.0722 * ink.b;
        let is_light_ink = luma >= 0.55;
        let op = ink.a.clamp(0.05, 1.0);
        Self {
            primary: ink,
            muted: Color {
                a: (op * 0.74).clamp(0.05, 1.0),
                ..ink
            },
            code_bg: if is_light_ink {
                Color::from_rgba(1.0, 1.0, 1.0, 0.14 * op)
            } else {
                Color::from_rgba(0.0, 0.0, 0.0, 0.075 * op)
            },
            rule: Color {
                a: (op * 0.38).clamp(0.05, 1.0),
                ..ink
            },
            soft_pill_bg: if is_light_ink {
                Color::from_rgba(1.0, 1.0, 1.0, 0.16 * op)
            } else {
                Color::from_rgba(0.0, 0.0, 0.0, 0.07 * op)
            },
            soft_pill_text: ink,
            solid_pill_bg: ink,
            solid_pill_text: if is_light_ink {
                Color::from_rgba(0.1, 0.1, 0.12, op)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, op)
            },
        }
    }

    /// Derives a rich-text palette directly from a bubble's auto-contrasted palette.
    pub fn from_bubble(bp: super::bubble::BubblePalette) -> Self {
        let op = bp.text.a.clamp(0.05, 1.0);
        Self {
            primary: bp.text,
            muted: Color {
                a: (op * 0.76).clamp(0.05, 1.0),
                ..bp.text
            },
            code_bg: bp.soft_pill_bg,
            rule: Color {
                a: (op * 0.35).clamp(0.05, 1.0),
                ..bp.text
            },
            soft_pill_bg: bp.soft_pill_bg,
            soft_pill_text: bp.soft_pill_text,
            solid_pill_bg: bp.solid_pill_bg,
            solid_pill_text: bp.solid_pill_text,
        }
    }

    pub fn color(self, tone: RichTone) -> Color {
        match tone {
            RichTone::Primary => self.primary,
            RichTone::Muted => self.muted,
            RichTone::CodeBg => self.code_bg,
            RichTone::Rule => self.rule,
            RichTone::SoftPillBg => self.soft_pill_bg,
            RichTone::SoftPillText => self.soft_pill_text,
            RichTone::SolidPillBg => self.solid_pill_bg,
            RichTone::SolidPillText => self.solid_pill_text,
        }
    }
}

/// Typographic styling flags for an emitted text run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextRunStyle {
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    pub math_serif: bool,
}

impl TextRunStyle {
    pub fn resolve_font(self, base: FontChoice) -> iced::Font {
        let mut font = if self.mono {
            iced::Font::MONOSPACE
        } else if self.math_serif && base.is_default() {
            iced::Font {
                family: iced::font::Family::Serif,
                ..iced::Font::DEFAULT
            }
        } else {
            base.to_iced_font()
        };
        if self.bold {
            font.weight = iced::font::Weight::Bold;
        }
        if self.italic {
            font.style = iced::font::Style::Italic;
        }
        font
    }
}

/// A single positioned drawing primitive in a laid-out rich document.
#[derive(Debug, Clone)]
pub enum RichOp {
    Text {
        text: String,
        pos: Point,
        font_px: f32,
        style: TextRunStyle,
        tone: RichTone,
    },
    FillRoundedRect {
        rect: Rectangle,
        radius: f32,
        tone: RichTone,
    },
    Line {
        from: Point,
        to: Point,
        width: f32,
        tone: RichTone,
    },
    Polyline {
        points: Vec<Point>,
        width: f32,
        tone: RichTone,
    },
}

/// Complete cached layout result for a Markdown + LaTeX document.
#[derive(Debug, Clone)]
pub struct RichDocLayout {
    pub size: Size,
    pub ops: Vec<RichOp>,
}

/// Layout configuration passed to [`layout_rich_text_cached`].
#[derive(Debug, Clone, Copy)]
pub struct RichLayoutOptions {
    pub font_px: f32,
    pub max_width: f32,
    pub line_height: f32,
    pub paragraph_spacing: f32,
    pub font_family: FontChoice,
    pub allow_bubble_pills: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RichLayoutKey {
    content: String,
    font_family: FontChoice,
    font_q: i32,
    max_w_q: Option<i32>,
    line_h_q: i32,
    para_q: i32,
    allow_bubble_pills: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RunMeasureKey {
    text: String,
    font_family: FontChoice,
    font_q: i32,
    style: TextRunStyle,
}

static RICH_LAYOUT_CACHE: LazyLock<Mutex<LruCache<RichLayoutKey, Arc<RichDocLayout>>>> =
    LazyLock::new(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(RICH_LAYOUT_CACHE_CAP).unwrap(),
        ))
    });

static RUN_MEASURE_CACHE: LazyLock<Mutex<LruCache<RunMeasureKey, (f32, f32)>>> =
    LazyLock::new(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(RUN_MEASURE_CACHE_CAP).unwrap(),
        ))
    });

/// Fast single-pass check: returns `true` only when `content` contains Markdown
/// or LaTeX syntax that benefits from rich layout. Plain prose bypasses rich
/// parsing completely with zero overhead.
pub fn has_rich_syntax(content: &str) -> bool {
    if content.is_empty() {
        return false;
    }
    let bytes = content.as_bytes();
    // Quick inline triggers: paired `$`, `` ` ``, `**`, `~~`, or paired `*...*`.
    let mut dollar_count = 0usize;
    let mut backtick_count = 0usize;
    let mut star_count = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            b'$' => {
                dollar_count += 1;
                if dollar_count >= 2 {
                    return true;
                }
            }
            b'`' => {
                backtick_count += 1;
                if backtick_count >= 2 {
                    return true;
                }
            }
            b'*' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    if content[i + 2..].contains("**") {
                        return true;
                    }
                } else {
                    star_count += 1;
                    if star_count >= 2 {
                        return true;
                    }
                }
            }
            b'~' if i + 1 < bytes.len()
                && bytes[i + 1] == b'~'
                && content[i + 2..].contains("~~") =>
            {
                return true;
            }
            _ => {}
        }
        i += 1;
    }

    // Block-level line-prefix triggers.
    for line in content.split('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```")
            || trimmed.starts_with("$$")
            || trimmed.starts_with("> ")
            || trimmed == ">"
            || trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with("+ ")
            || is_heading_line(trimmed).is_some()
            || is_horizontal_rule(trimmed)
            || parse_ordered_list_prefix(trimmed).is_some()
        {
            return true;
        }
    }
    false
}

/// Computes and caches the complete Markdown + LaTeX vector layout for `content`.
pub fn layout_rich_text_cached(content: &str, opts: RichLayoutOptions) -> Arc<RichDocLayout> {
    let font_px = opts.font_px.max(1.0);
    let line_h = opts.line_height.max(1.0);
    let key = RichLayoutKey {
        content: content.to_owned(),
        font_family: opts.font_family,
        font_q: (font_px * 32.0).round() as i32,
        max_w_q: opts
            .max_width
            .is_finite()
            .then(|| (opts.max_width.max(font_px) * 16.0).round() as i32),
        line_h_q: (line_h * 100.0).round() as i32,
        para_q: (opts.paragraph_spacing * 100.0).round() as i32,
        allow_bubble_pills: opts.allow_bubble_pills,
    };

    if let Ok(mut cache) = RICH_LAYOUT_CACHE.lock()
        && let Some(hit) = cache.get(&key)
    {
        return hit.clone();
    }

    let built = Arc::new(compute_rich_layout(
        content,
        RichLayoutOptions {
            font_px,
            line_height: line_h,
            ..opts
        },
    ));

    if let Ok(mut cache) = RICH_LAYOUT_CACHE.lock() {
        cache.put(key, built.clone());
    }
    built
}

fn measure_run(text: &str, font_px: f32, style: TextRunStyle, font_family: FontChoice) -> Size {
    if text.is_empty() {
        return Size::new(0.0, font_px * 1.2);
    }
    let font_px = font_px.max(1.0);
    let key = RunMeasureKey {
        text: text.to_owned(),
        font_family,
        font_q: (font_px * 16.0).round() as i32,
        style,
    };
    if let Ok(mut cache) = RUN_MEASURE_CACHE.lock()
        && let Some(&(w, h)) = cache.get(&key)
    {
        return Size::new(w, h);
    }

    let font = style.resolve_font(font_family);
    let paragraph = Paragraph::with_text(iced_text::Text {
        content: text,
        bounds: Size::new(f32::INFINITY, f32::INFINITY),
        size: font_px.into(),
        line_height: iced_text::LineHeight::Relative(1.2),
        font,
        align_x: iced_text::Alignment::Default,
        align_y: iced::alignment::Vertical::Top,
        shaping: iced_text::Shaping::Advanced,
        wrapping: iced_text::Wrapping::None,
    });
    let sz = paragraph.min_bounds();
    let w = if sz.width <= 0.01 && text.chars().all(|c| c == ' ') {
        font_px * 0.28 * text.len() as f32
    } else {
        sz.width
    };
    let h = sz.height.max(font_px * 1.15);
    if let Ok(mut cache) = RUN_MEASURE_CACHE.lock() {
        cache.put(key, (w, h));
    }
    Size::new(w, h)
}

fn measure_space(font_px: f32, style: TextRunStyle, font_family: FontChoice) -> f32 {
    let ab = measure_run("ab", font_px, style, font_family).width;
    let a_b = measure_run("a b", font_px, style, font_family).width;
    (a_b - ab).max(font_px * 0.26)
}

// ---------------------------------------------------------------------------
// Block-level Markdown parser
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum Block<'a> {
    Empty,
    Heading { level: u8, text: &'a str },
    Paragraph(&'a str),
    Quote(Vec<&'a str>),
    BulletItem { marker: String, text: &'a str },
    HorizontalRule,
    Code(Vec<&'a str>),
    DisplayMath(String),
}

fn is_heading_line(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=4).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
        Some((hashes as u8, trimmed[hashes + 1..].trim()))
    } else {
        None
    }
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 3 {
        return false;
    }
    let first = compact.as_bytes()[0];
    matches!(first, b'-' | b'*' | b'_') && compact.bytes().all(|b| b == first)
}

fn parse_ordered_list_prefix(trimmed: &str) -> Option<(String, &str)> {
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 4 {
        return None;
    }
    if trimmed.as_bytes().get(digits) == Some(&b'.')
        && trimmed.as_bytes().get(digits + 1) == Some(&b' ')
    {
        Some((format!("{}.", &trimmed[..digits]), &trimmed[digits + 2..]))
    } else {
        None
    }
}

fn parse_blocks(content: &str) -> Vec<Block<'_>> {
    let lines: Vec<&str> = content.split('\n').collect();
    let mut blocks = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim_start();

        if trimmed.is_empty() {
            blocks.push(Block::Empty);
            i += 1;
            continue;
        }

        // Fenced code block ```
        if trimmed.starts_with("```") {
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() {
                if lines[i].trim_start().starts_with("```") {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(Block::Code(code_lines));
            continue;
        }

        // Display math block $$ ... $$ (single-line or multi-line)
        if let Some(after_open) = trimmed.strip_prefix("$$") {
            if let Some(end_idx) = after_open.find("$$") {
                let expr = after_open[..end_idx].trim();
                blocks.push(Block::DisplayMath(expr.to_string()));
                let rest = after_open[end_idx + 2..].trim();
                if !rest.is_empty() {
                    blocks.push(Block::Paragraph(rest));
                }
                i += 1;
                continue;
            } else {
                let mut expr = String::from(after_open.trim());
                i += 1;
                while i < lines.len() {
                    if let Some(close_idx) = lines[i].find("$$") {
                        let part = lines[i][..close_idx].trim();
                        if !part.is_empty() {
                            if !expr.is_empty() {
                                expr.push('\n');
                            }
                            expr.push_str(part);
                        }
                        i += 1;
                        break;
                    }
                    if !expr.is_empty() {
                        expr.push('\n');
                    }
                    expr.push_str(lines[i].trim());
                    i += 1;
                }
                blocks.push(Block::DisplayMath(expr));
                continue;
            }
        }

        if is_horizontal_rule(trimmed) {
            blocks.push(Block::HorizontalRule);
            i += 1;
            continue;
        }

        if let Some((level, heading_text)) = is_heading_line(trimmed) {
            blocks.push(Block::Heading {
                level,
                text: heading_text,
            });
            i += 1;
            continue;
        }

        if trimmed.starts_with("> ") || trimmed == ">" {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim_start();
                if let Some(rest) = t.strip_prefix("> ") {
                    quote_lines.push(rest);
                    i += 1;
                } else if t == ">" {
                    quote_lines.push("");
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(Block::Quote(quote_lines));
            continue;
        }

        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            blocks.push(Block::BulletItem {
                marker: "•".to_string(),
                text: rest,
            });
            i += 1;
            continue;
        }

        if let Some((marker, rest)) = parse_ordered_list_prefix(trimmed) {
            blocks.push(Block::BulletItem { marker, text: rest });
            i += 1;
            continue;
        }

        blocks.push(Block::Paragraph(raw));
        i += 1;
    }

    blocks
}

// ---------------------------------------------------------------------------
// Inline Markdown + Inline LaTeX parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum InlineSegment {
    Text {
        text: String,
        style: TextRunStyle,
        strike: bool,
    },
    InlineCode(String),
    InlineMath(String),
    BubblePill {
        text: String,
        solid: bool,
    },
}

fn parse_inline(
    input: &str,
    base_style: TextRunStyle,
    allow_bubble_pills: bool,
) -> Vec<InlineSegment> {
    let mut out = Vec::new();
    parse_inline_inner(input, base_style, false, allow_bubble_pills, 0, &mut out);
    out
}

fn push_text_seg(out: &mut Vec<InlineSegment>, text: &str, style: TextRunStyle, strike: bool) {
    if text.is_empty() {
        return;
    }
    if let Some(InlineSegment::Text {
        text: prev,
        style: prev_style,
        strike: prev_strike,
    }) = out.last_mut()
        && *prev_style == style
        && *prev_strike == strike
    {
        prev.push_str(text);
        return;
    }
    out.push(InlineSegment::Text {
        text: text.to_string(),
        style,
        strike,
    });
}

fn find_closing_delim(s: &str, delim: &str) -> Option<usize> {
    let mut pos = 0;
    let bytes = s.as_bytes();
    while pos < bytes.len() {
        if bytes[pos] == b'\\' {
            pos += 2;
            continue;
        }
        if s[pos..].starts_with(delim) {
            return Some(pos);
        }
        let ch = s[pos..].chars().next()?;
        pos += ch.len_utf8();
    }
    None
}

fn parse_inline_inner(
    input: &str,
    style: TextRunStyle,
    strike: bool,
    allow_bubble_pills: bool,
    depth: usize,
    out: &mut Vec<InlineSegment>,
) {
    if depth > 6 {
        push_text_seg(out, input, style, strike);
        return;
    }
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut text_start = 0;

    while i < bytes.len() {
        let b = bytes[i];

        // Escaped punctuation: \$, \*, \`, \~
        if b == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if matches!(next, b'$' | b'*' | b'`' | b'~' | b'[' | b']' | b'\\') {
                push_text_seg(out, &input[text_start..i], style, strike);
                push_text_seg(out, &input[i + 1..i + 2], style, strike);
                i += 2;
                text_start = i;
                continue;
            }
        }

        // Inline math: $...$ (or inline $$...$$)
        if b == b'$' {
            let double = i + 1 < bytes.len() && bytes[i + 1] == b'$';
            let delim = if double { "$$" } else { "$" };
            let start_body = i + delim.len();
            if let Some(rel_end) = find_closing_delim(&input[start_body..], delim) {
                let body = input[start_body..start_body + rel_end].trim();
                if !body.is_empty() {
                    push_text_seg(out, &input[text_start..i], style, strike);
                    out.push(InlineSegment::InlineMath(body.to_string()));
                    i = start_body + rel_end + delim.len();
                    text_start = i;
                    continue;
                }
            }
        }

        // Inline code: `...`
        if b == b'`'
            && let Some(rel_end) = input[i + 1..].find('`')
            && rel_end > 0
        {
            push_text_seg(out, &input[text_start..i], style, strike);
            out.push(InlineSegment::InlineCode(
                input[i + 1..i + 1 + rel_end].to_string(),
            ));
            i = i + 1 + rel_end + 1;
            text_start = i;
            continue;
        }

        // Bold-italic `***...***`, Bold `**...**`, Italic `*...*`
        if b == b'*' {
            if input[i..].starts_with("***")
                && let Some(rel_end) = find_closing_delim(&input[i + 3..], "***")
                && rel_end > 0
            {
                let inner = &input[i + 3..i + 3 + rel_end];
                if !inner.starts_with(' ') && !inner.ends_with(' ') {
                    push_text_seg(out, &input[text_start..i], style, strike);
                    parse_inline_inner(
                        inner,
                        TextRunStyle {
                            bold: true,
                            italic: true,
                            ..style
                        },
                        strike,
                        allow_bubble_pills,
                        depth + 1,
                        out,
                    );
                    i = i + 3 + rel_end + 3;
                    text_start = i;
                    continue;
                }
            } else if input[i..].starts_with("**")
                && let Some(rel_end) = find_closing_delim(&input[i + 2..], "**")
                && rel_end > 0
            {
                let inner = &input[i + 2..i + 2 + rel_end];
                if !inner.starts_with(' ') && !inner.ends_with(' ') {
                    push_text_seg(out, &input[text_start..i], style, strike);
                    parse_inline_inner(
                        inner,
                        TextRunStyle {
                            bold: true,
                            ..style
                        },
                        strike,
                        allow_bubble_pills,
                        depth + 1,
                        out,
                    );
                    i = i + 2 + rel_end + 2;
                    text_start = i;
                    continue;
                }
            } else if let Some(rel_end) = find_closing_delim(&input[i + 1..], "*")
                && rel_end > 0
            {
                let inner = &input[i + 1..i + 1 + rel_end];
                if !inner.starts_with(' ') && !inner.ends_with(' ') && !inner.starts_with('*') {
                    push_text_seg(out, &input[text_start..i], style, strike);
                    parse_inline_inner(
                        inner,
                        TextRunStyle {
                            italic: true,
                            ..style
                        },
                        strike,
                        allow_bubble_pills,
                        depth + 1,
                        out,
                    );
                    i = i + 1 + rel_end + 1;
                    text_start = i;
                    continue;
                }
            }
        }

        // Strikethrough `~~...~~`
        if b == b'~'
            && input[i..].starts_with("~~")
            && let Some(rel_end) = find_closing_delim(&input[i + 2..], "~~")
            && rel_end > 0
        {
            let inner = &input[i + 2..i + 2 + rel_end];
            push_text_seg(out, &input[text_start..i], style, strike);
            parse_inline_inner(inner, style, true, allow_bubble_pills, depth + 1, out);
            i = i + 2 + rel_end + 2;
            text_start = i;
            continue;
        }

        // Optional bubble pills: `[[solid]]` and `[soft]`
        if allow_bubble_pills && b == b'[' {
            if input[i..].starts_with("[[")
                && let Some(rel_end) = input[i + 2..].find("]]")
            {
                let inner = input[i + 2..i + 2 + rel_end].trim();
                if !inner.is_empty() {
                    push_text_seg(out, &input[text_start..i], style, strike);
                    out.push(InlineSegment::BubblePill {
                        text: inner.to_string(),
                        solid: true,
                    });
                    i = i + 2 + rel_end + 2;
                    text_start = i;
                    continue;
                }
            } else if let Some(rel_end) = input[i + 1..].find(']') {
                let inner = input[i + 1..i + 1 + rel_end].trim();
                if !inner.is_empty() && !inner.contains('[') {
                    push_text_seg(out, &input[text_start..i], style, strike);
                    out.push(InlineSegment::BubblePill {
                        text: inner.to_string(),
                        solid: false,
                    });
                    i = i + 1 + rel_end + 1;
                    text_start = i;
                    continue;
                }
            }
        }

        let ch = input[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }

    if text_start < input.len() {
        push_text_seg(out, &input[text_start..], style, strike);
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust LaTeX math parser & TeX-like 2D box-model typesetter
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MathAccentKind {
    Hat,
    Bar,
    Vec,
    Tilde,
    Dot,
    Ddot,
    Underline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatrixKind {
    Plain,
    Paren,
    Bracket,
    Brace,
    Vbar,
    Cases,
    Aligned,
}

#[derive(Debug, Clone)]
enum MathNode {
    Group(Vec<MathNode>),
    Symbol {
        text: String,
        style: TextRunStyle,
        is_binary_op: bool,
        is_large_op: bool,
    },
    Space(f32),
    Frac {
        num: Box<MathNode>,
        den: Box<MathNode>,
    },
    Sqrt {
        index: Option<Box<MathNode>>,
        radicand: Box<MathNode>,
    },
    Scripts {
        base: Box<MathNode>,
        sub: Option<Box<MathNode>>,
        sup: Option<Box<MathNode>>,
    },
    Accent {
        kind: MathAccentKind,
        body: Box<MathNode>,
    },
    Delimited {
        left: char,
        right: char,
        body: Box<MathNode>,
    },
    Matrix {
        kind: MatrixKind,
        rows: Vec<Vec<MathNode>>,
    },
}

struct MathParser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
}

impl<'a> MathParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            depth: 0,
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn parse_sequence(&mut self, stop_at_right: bool, stop_at_env: Option<&str>) -> MathNode {
        if self.depth >= MAX_MATH_DEPTH {
            return MathNode::Group(Vec::new());
        }
        self.depth += 1;
        let mut nodes = Vec::new();
        while self.pos < self.src.len() {
            self.skip_ws();
            let Some(ch) = self.peek() else {
                break;
            };
            if ch == '}' {
                break;
            }
            if stop_at_right && self.rest().starts_with("\\right") {
                break;
            }
            if stop_at_env.is_some()
                && (self.rest().starts_with("\\end{")
                    || self.rest().starts_with("\\\\")
                    || ch == '&')
            {
                break;
            }
            let before = self.pos;
            if let Some(node) = self.parse_scripted_atom() {
                nodes.push(node);
            }
            if self.pos == before {
                // Guarantee forward progress on malformed input.
                self.bump();
            }
        }
        self.depth -= 1;
        if nodes.len() == 1 {
            nodes.pop().unwrap()
        } else {
            MathNode::Group(nodes)
        }
    }

    fn parse_scripted_atom(&mut self) -> Option<MathNode> {
        let base = self.parse_atom()?;
        let mut sub: Option<Box<MathNode>> = None;
        let mut sup: Option<Box<MathNode>> = None;
        loop {
            self.skip_ws();
            match self.peek() {
                Some('_') => {
                    self.bump();
                    let arg = self.parse_required_arg();
                    sub = Some(Box::new(arg));
                }
                Some('^') => {
                    self.bump();
                    let arg = self.parse_required_arg();
                    sup = Some(Box::new(arg));
                }
                Some('\'') => {
                    self.bump();
                    let mut primes = String::from("′");
                    while self.peek() == Some('\'') {
                        self.bump();
                        primes.push('′');
                    }
                    let prime_node = MathNode::Symbol {
                        text: primes,
                        style: TextRunStyle {
                            math_serif: true,
                            ..Default::default()
                        },
                        is_binary_op: false,
                        is_large_op: false,
                    };
                    sup = Some(Box::new(match sup {
                        Some(existing) => MathNode::Group(vec![*existing, prime_node]),
                        None => prime_node,
                    }));
                }
                _ => break,
            }
        }
        if sub.is_some() || sup.is_some() {
            Some(MathNode::Scripts {
                base: Box::new(base),
                sub,
                sup,
            })
        } else {
            Some(base)
        }
    }

    fn parse_required_arg(&mut self) -> MathNode {
        self.skip_ws();
        if self.peek() == Some('{') {
            self.bump();
            let inner = self.parse_sequence(false, None);
            if self.peek() == Some('}') {
                self.bump();
            }
            inner
        } else {
            self.parse_atom()
                .unwrap_or_else(|| MathNode::Group(Vec::new()))
        }
    }

    fn parse_braced_raw(&mut self) -> String {
        self.skip_ws();
        if self.peek() != Some('{') {
            return self.bump().map(|c| c.to_string()).unwrap_or_default();
        }
        self.bump();
        let start = self.pos;
        let mut brace_depth = 1usize;
        while let Some(ch) = self.bump() {
            if ch == '{' {
                brace_depth += 1;
            } else if ch == '}' {
                brace_depth -= 1;
                if brace_depth == 0 {
                    return self.src[start..self.pos - 1].to_string();
                }
            }
        }
        self.src[start..].to_string()
    }

    fn parse_delim_char(&mut self) -> char {
        self.skip_ws();
        match self.peek() {
            Some('\\') => {
                self.bump();
                let cmd = self.read_command_name();
                match cmd {
                    "{" | "lbrace" => '{',
                    "}" | "rbrace" => '}',
                    "|" | "Vert" => '‖',
                    "lvert" | "rvert" => '|',
                    "langle" => '⟨',
                    "rangle" => '⟩',
                    "lfloor" => '⌊',
                    "rfloor" => '⌋',
                    "lceil" => '⌈',
                    "rceil" => '⌉',
                    _ => '.',
                }
            }
            Some(ch) => {
                self.bump();
                ch
            }
            None => '.',
        }
    }

    fn read_command_name(&mut self) -> &'a str {
        let start = self.pos;
        if let Some(ch) = self.peek()
            && !ch.is_ascii_alphabetic()
        {
            self.bump();
            return &self.src[start..self.pos];
        }
        while let Some(ch) = self.peek() {
            if ch.is_ascii_alphabetic() {
                self.pos += 1;
            } else {
                break;
            }
        }
        &self.src[start..self.pos]
    }

    fn parse_atom(&mut self) -> Option<MathNode> {
        self.skip_ws();
        let ch = self.peek()?;
        match ch {
            '{' => {
                self.bump();
                let inner = self.parse_sequence(false, None);
                if self.peek() == Some('}') {
                    self.bump();
                }
                Some(inner)
            }
            '\\' => {
                self.bump();
                let cmd = self.read_command_name();
                Some(self.parse_command(cmd))
            }
            '_' | '^' => {
                // Stray script without base: attach to empty symbol so it still renders.
                Some(MathNode::Symbol {
                    text: String::new(),
                    style: TextRunStyle::default(),
                    is_binary_op: false,
                    is_large_op: false,
                })
            }
            '+' | '=' | '<' | '>' => {
                self.bump();
                Some(MathNode::Symbol {
                    text: ch.to_string(),
                    style: TextRunStyle {
                        math_serif: true,
                        ..Default::default()
                    },
                    is_binary_op: true,
                    is_large_op: false,
                })
            }
            '-' => {
                self.bump();
                Some(MathNode::Symbol {
                    text: "−".to_string(),
                    style: TextRunStyle {
                        math_serif: true,
                        ..Default::default()
                    },
                    is_binary_op: true,
                    is_large_op: false,
                })
            }
            '0'..='9' => {
                let start = self.pos;
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() || c == '.' {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                Some(MathNode::Symbol {
                    text: self.src[start..self.pos].to_string(),
                    style: TextRunStyle {
                        math_serif: true,
                        ..Default::default()
                    },
                    is_binary_op: false,
                    is_large_op: false,
                })
            }
            c if c.is_ascii_alphabetic() => {
                self.bump();
                Some(MathNode::Symbol {
                    text: c.to_string(),
                    style: TextRunStyle {
                        italic: true,
                        math_serif: true,
                        ..Default::default()
                    },
                    is_binary_op: false,
                    is_large_op: false,
                })
            }
            _ => {
                self.bump();
                Some(MathNode::Symbol {
                    text: ch.to_string(),
                    style: TextRunStyle {
                        math_serif: true,
                        ..Default::default()
                    },
                    is_binary_op: matches!(ch, ',' | ';' | ':'),
                    is_large_op: false,
                })
            }
        }
    }

    fn parse_command(&mut self, cmd: &str) -> MathNode {
        match cmd {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let num = self.parse_required_arg();
                let den = self.parse_required_arg();
                MathNode::Frac {
                    num: Box::new(num),
                    den: Box::new(den),
                }
            }
            "binom" | "dbinom" | "tbinom" => {
                let num = self.parse_required_arg();
                let den = self.parse_required_arg();
                MathNode::Delimited {
                    left: '(',
                    right: ')',
                    body: Box::new(MathNode::Matrix {
                        kind: MatrixKind::Plain,
                        rows: vec![vec![num], vec![den]],
                    }),
                }
            }
            "sqrt" => {
                self.skip_ws();
                let index = if self.peek() == Some('[') {
                    self.bump();
                    let start = self.pos;
                    while let Some(c) = self.peek() {
                        if c == ']' {
                            break;
                        }
                        self.bump();
                    }
                    let idx_src = &self.src[start..self.pos];
                    if self.peek() == Some(']') {
                        self.bump();
                    }
                    let mut sub = MathParser::new(idx_src);
                    Some(Box::new(sub.parse_sequence(false, None)))
                } else {
                    None
                };
                let radicand = self.parse_required_arg();
                MathNode::Sqrt {
                    index,
                    radicand: Box::new(radicand),
                }
            }
            "left" => {
                let left = self.parse_delim_char();
                let body = self.parse_sequence(true, None);
                let right = if self.rest().starts_with("\\right") {
                    self.pos += "\\right".len();
                    self.parse_delim_char()
                } else {
                    '.'
                };
                MathNode::Delimited {
                    left,
                    right,
                    body: Box::new(body),
                }
            }
            "begin" => {
                let env = self.parse_braced_raw();
                self.parse_environment(env.trim())
            }
            "hat" | "widehat" => MathNode::Accent {
                kind: MathAccentKind::Hat,
                body: Box::new(self.parse_required_arg()),
            },
            "bar" | "overline" => MathNode::Accent {
                kind: MathAccentKind::Bar,
                body: Box::new(self.parse_required_arg()),
            },
            "underline" => MathNode::Accent {
                kind: MathAccentKind::Underline,
                body: Box::new(self.parse_required_arg()),
            },
            "vec" | "overrightarrow" => MathNode::Accent {
                kind: MathAccentKind::Vec,
                body: Box::new(self.parse_required_arg()),
            },
            "tilde" | "widetilde" => MathNode::Accent {
                kind: MathAccentKind::Tilde,
                body: Box::new(self.parse_required_arg()),
            },
            "dot" => MathNode::Accent {
                kind: MathAccentKind::Dot,
                body: Box::new(self.parse_required_arg()),
            },
            "ddot" => MathNode::Accent {
                kind: MathAccentKind::Ddot,
                body: Box::new(self.parse_required_arg()),
            },
            "text" | "textrm" | "mbox" | "operatorname" => {
                let raw = self.parse_braced_raw();
                MathNode::Symbol {
                    text: raw,
                    style: TextRunStyle::default(),
                    is_binary_op: false,
                    is_large_op: false,
                }
            }
            "mathrm" | "rm" => {
                let raw = self.parse_braced_raw();
                MathNode::Symbol {
                    text: raw,
                    style: TextRunStyle {
                        math_serif: true,
                        ..Default::default()
                    },
                    is_binary_op: false,
                    is_large_op: false,
                }
            }
            "mathbf" | "boldsymbol" | "bm" | "bf" => {
                let raw = self.parse_braced_raw();
                MathNode::Symbol {
                    text: raw,
                    style: TextRunStyle {
                        bold: true,
                        math_serif: true,
                        ..Default::default()
                    },
                    is_binary_op: false,
                    is_large_op: false,
                }
            }
            "mathit" | "textit" => {
                let raw = self.parse_braced_raw();
                MathNode::Symbol {
                    text: raw,
                    style: TextRunStyle {
                        italic: true,
                        math_serif: true,
                        ..Default::default()
                    },
                    is_binary_op: false,
                    is_large_op: false,
                }
            }
            "texttt" | "mathtt" => {
                let raw = self.parse_braced_raw();
                MathNode::Symbol {
                    text: raw,
                    style: TextRunStyle {
                        mono: true,
                        ..Default::default()
                    },
                    is_binary_op: false,
                    is_large_op: false,
                }
            }
            "mathbb" => {
                let raw = self.parse_braced_raw();
                let mapped: String = raw
                    .chars()
                    .map(|c| match c {
                        'R' => 'ℝ',
                        'N' => 'ℕ',
                        'Z' => 'ℤ',
                        'Q' => 'ℚ',
                        'C' => 'ℂ',
                        'E' => '𝔼',
                        'P' => 'ℙ',
                        'H' => 'ℍ',
                        'F' => '𝔽',
                        'K' => '𝕂',
                        other => other,
                    })
                    .collect();
                MathNode::Symbol {
                    text: mapped,
                    style: TextRunStyle {
                        bold: true,
                        math_serif: true,
                        ..Default::default()
                    },
                    is_binary_op: false,
                    is_large_op: false,
                }
            }
            "mathcal" => {
                let raw = self.parse_braced_raw();
                MathNode::Symbol {
                    text: raw,
                    style: TextRunStyle {
                        italic: true,
                        math_serif: true,
                        ..Default::default()
                    },
                    is_binary_op: false,
                    is_large_op: false,
                }
            }
            // Spacing commands
            "," => MathNode::Space(0.18),
            ":" | ">" => MathNode::Space(0.24),
            ";" => MathNode::Space(0.30),
            " " => MathNode::Space(0.32),
            "quad" => MathNode::Space(0.90),
            "qquad" => MathNode::Space(1.60),
            "!" => MathNode::Space(-0.12),
            // Style switches we ignore gracefully
            "displaystyle" | "textstyle" | "scriptstyle" | "limits" | "nolimits" | "big"
            | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" => MathNode::Space(0.0),
            // Escaped literal characters
            "{" | "}" | "%" | "$" | "#" | "&" | "_" => MathNode::Symbol {
                text: cmd.to_string(),
                style: TextRunStyle {
                    math_serif: true,
                    ..Default::default()
                },
                is_binary_op: false,
                is_large_op: false,
            },
            "\\" => MathNode::Space(0.45),
            _ => {
                if let Some((sym, is_bin, is_large, italic)) = lookup_latex_symbol(cmd) {
                    MathNode::Symbol {
                        text: sym.to_string(),
                        style: TextRunStyle {
                            italic,
                            math_serif: true,
                            ..Default::default()
                        },
                        is_binary_op: is_bin,
                        is_large_op: is_large,
                    }
                } else {
                    // Fallback: render unknown command name cleanly without losing content.
                    MathNode::Symbol {
                        text: format!("\\{cmd}"),
                        style: TextRunStyle {
                            math_serif: true,
                            ..Default::default()
                        },
                        is_binary_op: false,
                        is_large_op: false,
                    }
                }
            }
        }
    }

    fn parse_environment(&mut self, env: &str) -> MathNode {
        let kind = match env {
            "pmatrix" => MatrixKind::Paren,
            "bmatrix" => MatrixKind::Bracket,
            "Bmatrix" => MatrixKind::Brace,
            "vmatrix" | "Vmatrix" => MatrixKind::Vbar,
            "cases" => MatrixKind::Cases,
            "aligned" | "align" | "align*" | "gathered" | "split" => MatrixKind::Aligned,
            _ => MatrixKind::Plain,
        };
        let mut rows: Vec<Vec<MathNode>> = Vec::new();
        let mut current_row: Vec<MathNode> = Vec::new();

        while self.pos < self.src.len() {
            let cell = self.parse_sequence(false, Some(env));
            current_row.push(cell);
            self.skip_ws();
            if self.peek() == Some('&') {
                self.bump();
                continue;
            }
            if self.rest().starts_with("\\\\") {
                self.pos += 2;
                // Optional spacing suffix like `\\[4pt]`
                self.skip_ws();
                if self.peek() == Some('[') {
                    while let Some(c) = self.bump() {
                        if c == ']' {
                            break;
                        }
                    }
                }
                rows.push(std::mem::take(&mut current_row));
                continue;
            }
            if self.rest().starts_with("\\end{") {
                self.pos += "\\end".len();
                let _ = self.parse_braced_raw();
                break;
            }
            break;
        }
        if !current_row.is_empty() {
            rows.push(current_row);
        }
        MathNode::Matrix { kind, rows }
    }
}

/// Lookup table for 130+ high-frequency LaTeX Greek letters, operators,
/// relations, arrows, and standard math function names.
/// Returns `(unicode_text, is_binary_op, is_large_op, italic)`.
fn lookup_latex_symbol(cmd: &str) -> Option<(&'static str, bool, bool, bool)> {
    Some(match cmd {
        // Lowercase Greek (italic in math)
        "alpha" => ("α", false, false, true),
        "beta" => ("β", false, false, true),
        "gamma" => ("γ", false, false, true),
        "delta" => ("δ", false, false, true),
        "epsilon" => ("ϵ", false, false, true),
        "varepsilon" => ("ε", false, false, true),
        "zeta" => ("ζ", false, false, true),
        "eta" => ("η", false, false, true),
        "theta" => ("θ", false, false, true),
        "vartheta" => ("ϑ", false, false, true),
        "iota" => ("ι", false, false, true),
        "kappa" => ("κ", false, false, true),
        "lambda" => ("λ", false, false, true),
        "mu" => ("μ", false, false, true),
        "nu" => ("ν", false, false, true),
        "xi" => ("ξ", false, false, true),
        "pi" => ("π", false, false, true),
        "varpi" => ("ϖ", false, false, true),
        "rho" => ("ρ", false, false, true),
        "varrho" => ("ϱ", false, false, true),
        "sigma" => ("σ", false, false, true),
        "varsigma" => ("ς", false, false, true),
        "tau" => ("τ", false, false, true),
        "upsilon" => ("υ", false, false, true),
        "phi" => ("ϕ", false, false, true),
        "varphi" => ("φ", false, false, true),
        "chi" => ("χ", false, false, true),
        "psi" => ("ψ", false, false, true),
        "omega" => ("ω", false, false, true),

        // Uppercase Greek (upright)
        "Gamma" => ("Γ", false, false, false),
        "Delta" => ("Δ", false, false, false),
        "Theta" => ("Θ", false, false, false),
        "Lambda" => ("Λ", false, false, false),
        "Xi" => ("Ξ", false, false, false),
        "Pi" => ("Π", false, false, false),
        "Sigma" => ("Σ", false, false, false),
        "Upsilon" => ("Υ", false, false, false),
        "Phi" => ("Φ", false, false, false),
        "Psi" => ("Ψ", false, false, false),
        "Omega" => ("Ω", false, false, false),

        // Large operators
        "sum" => ("∑", false, true, false),
        "prod" => ("∏", false, true, false),
        "coprod" => ("∐", false, true, false),
        "int" => ("∫", false, true, false),
        "iint" => ("∬", false, true, false),
        "iiint" => ("∭", false, true, false),
        "oint" => ("∮", false, true, false),
        "bigcup" => ("⋃", false, true, false),
        "bigcap" => ("⋂", false, true, false),
        "bigoplus" => ("⨁", false, true, false),
        "bigotimes" => ("⨂", false, true, false),
        "lim" => ("lim", false, true, false),
        "limsup" => ("lim sup", false, true, false),
        "liminf" => ("lim inf", false, true, false),
        "sup" => ("sup", false, true, false),
        "inf" => ("inf", false, true, false),
        "max" => ("max", false, true, false),
        "min" => ("min", false, true, false),
        "argmax" => ("arg max", false, true, false),
        "argmin" => ("arg min", false, true, false),

        // Standard upright functions
        "sin" => ("sin", false, false, false),
        "cos" => ("cos", false, false, false),
        "tan" => ("tan", false, false, false),
        "cot" => ("cot", false, false, false),
        "sec" => ("sec", false, false, false),
        "csc" => ("csc", false, false, false),
        "arcsin" => ("arcsin", false, false, false),
        "arccos" => ("arccos", false, false, false),
        "arctan" => ("arctan", false, false, false),
        "sinh" => ("sinh", false, false, false),
        "cosh" => ("cosh", false, false, false),
        "tanh" => ("tanh", false, false, false),
        "log" => ("log", false, false, false),
        "ln" => ("ln", false, false, false),
        "lg" => ("lg", false, false, false),
        "exp" => ("exp", false, false, false),
        "det" => ("det", false, false, false),
        "dim" => ("dim", false, false, false),
        "gcd" => ("gcd", false, false, false),
        "ker" => ("ker", false, false, false),
        "deg" => ("deg", false, false, false),
        "arg" => ("arg", false, false, false),
        "Pr" => ("Pr", false, false, false),
        "mod" | "bmod" => ("mod", true, false, false),

        // Binary operators & relations
        "pm" => ("±", true, false, false),
        "mp" => ("∓", true, false, false),
        "times" => ("×", true, false, false),
        "div" => ("÷", true, false, false),
        "cdot" => ("·", true, false, false),
        "ast" => ("∗", true, false, false),
        "star" => ("⋆", true, false, false),
        "circ" => ("∘", true, false, false),
        "bullet" => ("•", true, false, false),
        "oplus" => ("⊕", true, false, false),
        "ominus" => ("⊖", true, false, false),
        "otimes" => ("⊗", true, false, false),
        "odot" => ("⊙", true, false, false),
        "cup" => ("∪", true, false, false),
        "cap" => ("∩", true, false, false),
        "setminus" => ("∖", true, false, false),
        "wedge" | "land" => ("∧", true, false, false),
        "vee" | "lor" => ("∨", true, false, false),
        "le" | "leq" | "leqslant" => ("≤", true, false, false),
        "ge" | "geq" | "geqslant" => ("≥", true, false, false),
        "neq" | "ne" => ("≠", true, false, false),
        "approx" => ("≈", true, false, false),
        "equiv" => ("≡", true, false, false),
        "sim" => ("∼", true, false, false),
        "simeq" => ("≃", true, false, false),
        "cong" => ("≅", true, false, false),
        "propto" => ("∝", true, false, false),
        "ll" => ("≪", true, false, false),
        "gg" => ("≫", true, false, false),
        "in" => ("∈", true, false, false),
        "notin" => ("∉", true, false, false),
        "ni" => ("∋", true, false, false),
        "subset" => ("⊂", true, false, false),
        "subseteq" => ("⊆", true, false, false),
        "supset" => ("⊃", true, false, false),
        "supseteq" => ("⊇", true, false, false),
        "mid" => ("∣", true, false, false),
        "parallel" => ("∥", true, false, false),
        "perp" => ("⊥", true, false, false),
        "vdash" => ("⊢", true, false, false),
        "models" => ("⊨", true, false, false),
        "coloneqq" => ("≔", true, false, false),

        // Arrows
        "to" | "rightarrow" => ("→", true, false, false),
        "leftarrow" | "gets" => ("←", true, false, false),
        "leftrightarrow" => ("↔", true, false, false),
        "Rightarrow" | "implies" => ("⇒", true, false, false),
        "Leftarrow" => ("⇐", true, false, false),
        "Leftrightarrow" | "iff" => ("⇔", true, false, false),
        "longrightarrow" => ("⟶", true, false, false),
        "longleftarrow" => ("⟵", true, false, false),
        "Longrightarrow" => ("⟹", true, false, false),
        "Longleftrightarrow" => ("⟺", true, false, false),
        "mapsto" => ("↦", true, false, false),
        "uparrow" => ("↑", false, false, false),
        "downarrow" => ("↓", false, false, false),

        // Misc symbols
        "infty" => ("∞", false, false, false),
        "partial" => ("∂", false, false, false),
        "nabla" => ("∇", false, false, false),
        "forall" => ("∀", false, false, false),
        "exists" => ("∃", false, false, false),
        "nexists" => ("∄", false, false, false),
        "neg" | "lnot" => ("¬", false, false, false),
        "emptyset" | "varnothing" => ("∅", false, false, false),
        "dots" | "ldots" => ("…", false, false, false),
        "cdots" => ("⋯", false, false, false),
        "vdots" => ("⋮", false, false, false),
        "ddots" => ("⋱", false, false, false),
        "therefore" => ("∴", true, false, false),
        "because" => ("∵", true, false, false),
        "angle" => ("∠", false, false, false),
        "triangle" => ("△", false, false, false),
        "degree" => ("°", false, false, false),
        "prime" => ("′", false, false, false),
        "hbar" => ("ℏ", false, false, true),
        "ell" => ("ℓ", false, false, true),
        "Re" => ("ℜ", false, false, false),
        "Im" => ("ℑ", false, false, false),
        "aleph" => ("ℵ", false, false, false),
        "wp" => ("℘", false, false, false),
        "langle" => ("⟨", false, false, false),
        "rangle" => ("⟩", false, false, false),
        "lfloor" => ("⌊", false, false, false),
        "rfloor" => ("⌋", false, false, false),
        "lceil" => ("⌈", false, false, false),
        "rceil" => ("⌉", false, false, false),
        "Vert" | "|" => ("‖", false, false, false),
        "lvert" | "rvert" => ("|", false, false, false),
        _ => return None,
    })
}

/// 2D mathematical box with baseline at `y = 0` (`y < 0` above baseline, `y > 0` below).
#[derive(Debug, Clone)]
struct MathBox {
    width: f32,
    ascent: f32,
    descent: f32,
    ops: Vec<RichOp>,
}

impl MathBox {
    fn empty() -> Self {
        Self {
            width: 0.0,
            ascent: 0.0,
            descent: 0.0,
            ops: Vec::new(),
        }
    }

    fn shift_into(&self, dx: f32, dy: f32, out: &mut Vec<RichOp>) {
        for op in &self.ops {
            match op {
                RichOp::Text {
                    text,
                    pos,
                    font_px,
                    style,
                    tone,
                } => out.push(RichOp::Text {
                    text: text.clone(),
                    pos: Point::new(pos.x + dx, pos.y + dy),
                    font_px: *font_px,
                    style: *style,
                    tone: *tone,
                }),
                RichOp::FillRoundedRect { rect, radius, tone } => {
                    out.push(RichOp::FillRoundedRect {
                        rect: Rectangle::new(Point::new(rect.x + dx, rect.y + dy), rect.size()),
                        radius: *radius,
                        tone: *tone,
                    })
                }
                RichOp::Line {
                    from,
                    to,
                    width,
                    tone,
                } => out.push(RichOp::Line {
                    from: Point::new(from.x + dx, from.y + dy),
                    to: Point::new(to.x + dx, to.y + dy),
                    width: *width,
                    tone: *tone,
                }),
                RichOp::Polyline {
                    points,
                    width,
                    tone,
                } => out.push(RichOp::Polyline {
                    points: points
                        .iter()
                        .map(|p| Point::new(p.x + dx, p.y + dy))
                        .collect(),
                    width: *width,
                    tone: *tone,
                }),
            }
        }
    }
}

fn layout_latex_math(src: &str, font_px: f32, display: bool, font_family: FontChoice) -> MathBox {
    let mut parser = MathParser::new(src);
    let ast = parser.parse_sequence(false, None);
    layout_math_node(&ast, font_px, display, font_family, 0)
}

fn layout_math_node(
    node: &MathNode,
    font_px: f32,
    display: bool,
    font_family: FontChoice,
    depth: usize,
) -> MathBox {
    let font_px = font_px.max(4.5);
    if depth >= MAX_MATH_DEPTH {
        return MathBox::empty();
    }
    let axis = font_px * 0.30;
    let rule_w = (font_px * 0.068).clamp(0.75, 2.4);

    match node {
        MathNode::Space(em) => MathBox {
            width: (*em * font_px).max(0.0),
            ascent: font_px * 0.72,
            descent: font_px * 0.22,
            ops: Vec::new(),
        },
        MathNode::Symbol {
            text,
            style,
            is_binary_op,
            is_large_op,
        } => {
            if text.is_empty() {
                return MathBox {
                    width: 0.0,
                    ascent: font_px * 0.72,
                    descent: font_px * 0.22,
                    ops: Vec::new(),
                };
            }
            let draw_px = if *is_large_op && text.chars().count() == 1 {
                if display {
                    font_px * 1.48
                } else {
                    font_px * 1.18
                }
            } else {
                font_px
            };
            let sz = measure_run(text, draw_px, *style, font_family);
            let pad = if *is_binary_op {
                font_px * 0.16
            } else if *is_large_op {
                font_px * 0.08
            } else {
                0.0
            };
            // Align glyph vertically around math baseline (for tall single-char
            // large ops like ∑ / ∫, center vertically on math axis).
            let (top_y, ascent, descent) = if *is_large_op && text.chars().count() == 1 {
                let half = sz.height * 0.5;
                (-axis - half, axis + half, (half - axis).max(font_px * 0.25))
            } else {
                let asc = draw_px * 0.86;
                let desc = (sz.height - asc).max(draw_px * 0.24);
                (-asc, asc, desc)
            };
            let ops = vec![RichOp::Text {
                text: text.clone(),
                pos: Point::new(pad, top_y),
                font_px: draw_px,
                style: *style,
                tone: RichTone::Primary,
            }];
            MathBox {
                width: sz.width + pad * 2.0,
                ascent,
                descent,
                ops,
            }
        }
        MathNode::Group(children) => {
            let mut x = 0.0_f32;
            let mut ascent = font_px * 0.72;
            let mut descent = font_px * 0.22;
            let mut ops = Vec::new();
            for child in children {
                let b = layout_math_node(child, font_px, display, font_family, depth + 1);
                b.shift_into(x, 0.0, &mut ops);
                x += b.width;
                ascent = ascent.max(b.ascent);
                descent = descent.max(b.descent);
            }
            MathBox {
                width: x,
                ascent,
                descent,
                ops,
            }
        }
        MathNode::Frac { num, den } => {
            let child_px = if display {
                font_px * 0.88
            } else {
                font_px * 0.76
            }
            .max(5.5);
            let num_box = layout_math_node(num, child_px, false, font_family, depth + 1);
            let den_box = layout_math_node(den, child_px, false, font_family, depth + 1);
            let pad_x = font_px * 0.14;
            let gap = (font_px * 0.14).max(1.8);
            let bar_w = num_box.width.max(den_box.width) + pad_x * 2.0;

            let num_baseline = -axis - gap - num_box.descent;
            let den_baseline = -axis + gap + den_box.ascent;

            let mut ops = Vec::with_capacity(num_box.ops.len() + den_box.ops.len() + 1);
            num_box.shift_into((bar_w - num_box.width) * 0.5, num_baseline, &mut ops);
            ops.push(RichOp::Line {
                from: Point::new(0.0, -axis),
                to: Point::new(bar_w, -axis),
                width: rule_w,
                tone: RichTone::Primary,
            });
            den_box.shift_into((bar_w - den_box.width) * 0.5, den_baseline, &mut ops);

            let ascent = (-num_baseline + num_box.ascent).max(font_px * 0.85);
            let descent = (den_baseline + den_box.descent).max(font_px * 0.30);
            MathBox {
                width: bar_w + font_px * 0.10,
                ascent,
                descent,
                ops,
            }
        }
        MathNode::Sqrt { index, radicand } => {
            let body = layout_math_node(radicand, font_px, display, font_family, depth + 1);
            let top_pad = (font_px * 0.16).max(2.0);
            let bar_y = -body.ascent - top_pad;
            let bottom_y = body.descent.max(font_px * 0.22);
            let hook_w = (font_px * 0.52).max(5.5);
            let tail_pad = font_px * 0.12;

            let mut index_shift = 0.0_f32;
            let mut ops = Vec::new();
            let mut extra_ascent = 0.0_f32;

            if let Some(idx_node) = index {
                let idx_px = (font_px * 0.58).max(5.0);
                let idx_box = layout_math_node(idx_node, idx_px, false, font_family, depth + 1);
                let idx_w = idx_box.width;
                index_shift = (idx_w - hook_w * 0.45).max(0.0);
                let idx_y = (bar_y + bottom_y) * 0.5 - idx_box.descent - font_px * 0.08;
                idx_box.shift_into(0.0, idx_y, &mut ops);
                extra_ascent = (-idx_y + idx_box.ascent - (-bar_y)).max(0.0);
            }

            let rx0 = index_shift;
            let mid_y = (bar_y + bottom_y) * 0.52;
            let radical_pts = vec![
                Point::new(rx0, mid_y + font_px * 0.06),
                Point::new(rx0 + hook_w * 0.24, mid_y),
                Point::new(rx0 + hook_w * 0.50, bottom_y),
                Point::new(rx0 + hook_w, bar_y),
                Point::new(rx0 + hook_w + body.width + tail_pad, bar_y),
            ];
            ops.push(RichOp::Polyline {
                points: radical_pts,
                width: rule_w,
                tone: RichTone::Primary,
            });
            body.shift_into(rx0 + hook_w + font_px * 0.04, 0.0, &mut ops);

            MathBox {
                width: rx0 + hook_w + body.width + tail_pad + font_px * 0.06,
                ascent: (-bar_y + rule_w + extra_ascent).max(body.ascent),
                descent: bottom_y,
                ops,
            }
        }
        MathNode::Scripts { base, sub, sup } => {
            let is_large_op = matches!(
                base.as_ref(),
                MathNode::Symbol {
                    is_large_op: true,
                    ..
                }
            );
            let base_box = layout_math_node(base, font_px, display, font_family, depth + 1);
            let script_px = (font_px * 0.68).max(5.0);
            let sub_box = sub
                .as_ref()
                .map(|n| layout_math_node(n, script_px, false, font_family, depth + 1));
            let sup_box = sup
                .as_ref()
                .map(|n| layout_math_node(n, script_px, false, font_family, depth + 1));

            // Display-style stacked limits above/below ∑, ∏, lim, max, min, etc.
            if display && is_large_op {
                let gap = (font_px * 0.12).max(1.5);
                let total_w = base_box
                    .width
                    .max(sub_box.as_ref().map_or(0.0, |b| b.width))
                    .max(sup_box.as_ref().map_or(0.0, |b| b.width));
                let mut ops = Vec::new();
                base_box.shift_into((total_w - base_box.width) * 0.5, 0.0, &mut ops);

                let mut ascent = base_box.ascent;
                let mut descent = base_box.descent;
                if let Some(sb) = sup_box {
                    let y = -base_box.ascent - gap - sb.descent;
                    sb.shift_into((total_w - sb.width) * 0.5, y, &mut ops);
                    ascent = ascent.max(-y + sb.ascent);
                }
                if let Some(sb) = sub_box {
                    let y = base_box.descent + gap + sb.ascent;
                    sb.shift_into((total_w - sb.width) * 0.5, y, &mut ops);
                    descent = descent.max(y + sb.descent);
                }
                return MathBox {
                    width: total_w + font_px * 0.12,
                    ascent,
                    descent,
                    ops,
                };
            }

            // Standard side scripts (x_i^2)
            let mut ops = Vec::new();
            base_box.shift_into(0.0, 0.0, &mut ops);
            let sx = base_box.width + font_px * 0.04;
            let mut script_w = 0.0_f32;
            let mut ascent = base_box.ascent;
            let mut descent = base_box.descent;

            if let Some(sb) = sup_box {
                let sup_y = -(base_box.ascent * 0.56).max(font_px * 0.40);
                sb.shift_into(sx, sup_y, &mut ops);
                script_w = script_w.max(sb.width);
                ascent = ascent.max(-sup_y + sb.ascent);
            }
            if let Some(sb) = sub_box {
                let sub_y = (base_box.descent + font_px * 0.22).max(font_px * 0.28);
                sb.shift_into(sx, sub_y, &mut ops);
                script_w = script_w.max(sb.width);
                descent = descent.max(sub_y + sb.descent);
            }
            MathBox {
                width: sx + script_w,
                ascent,
                descent,
                ops,
            }
        }
        MathNode::Accent { kind, body } => {
            let inner = layout_math_node(body, font_px, display, font_family, depth + 1);
            let mut ops = Vec::new();
            inner.shift_into(0.0, 0.0, &mut ops);
            let w = inner.width.max(font_px * 0.35);
            let top = -inner.ascent - font_px * 0.10;
            let mut ascent = inner.ascent;
            let mut descent = inner.descent;

            match kind {
                MathAccentKind::Bar => {
                    ops.push(RichOp::Line {
                        from: Point::new(0.0, top),
                        to: Point::new(w, top),
                        width: rule_w,
                        tone: RichTone::Primary,
                    });
                    ascent = (-top + rule_w).max(ascent);
                }
                MathAccentKind::Underline => {
                    let bot = inner.descent + font_px * 0.10;
                    ops.push(RichOp::Line {
                        from: Point::new(0.0, bot),
                        to: Point::new(w, bot),
                        width: rule_w,
                        tone: RichTone::Primary,
                    });
                    descent = (bot + rule_w).max(descent);
                }
                MathAccentKind::Hat => {
                    let peak = top - font_px * 0.18;
                    ops.push(RichOp::Polyline {
                        points: vec![
                            Point::new(w * 0.12, top),
                            Point::new(w * 0.50, peak),
                            Point::new(w * 0.88, top),
                        ],
                        width: rule_w,
                        tone: RichTone::Primary,
                    });
                    ascent = (-peak + rule_w).max(ascent);
                }
                MathAccentKind::Vec => {
                    let y = top - font_px * 0.06;
                    let ah = font_px * 0.13;
                    ops.push(RichOp::Line {
                        from: Point::new(0.0, y),
                        to: Point::new(w, y),
                        width: rule_w,
                        tone: RichTone::Primary,
                    });
                    ops.push(RichOp::Polyline {
                        points: vec![
                            Point::new((w - ah * 1.3).max(0.0), y - ah),
                            Point::new(w, y),
                            Point::new((w - ah * 1.3).max(0.0), y + ah),
                        ],
                        width: rule_w,
                        tone: RichTone::Primary,
                    });
                    ascent = (-y + ah + rule_w).max(ascent);
                }
                MathAccentKind::Tilde => {
                    let amp = font_px * 0.07;
                    let y = top - amp;
                    ops.push(RichOp::Polyline {
                        points: vec![
                            Point::new(w * 0.08, y + amp),
                            Point::new(w * 0.30, y - amp),
                            Point::new(w * 0.70, y + amp),
                            Point::new(w * 0.92, y - amp),
                        ],
                        width: rule_w,
                        tone: RichTone::Primary,
                    });
                    ascent = (-(y - amp) + rule_w).max(ascent);
                }
                MathAccentKind::Dot => {
                    let y = top - font_px * 0.06;
                    let r = (rule_w * 0.95).max(1.0);
                    ops.push(RichOp::FillRoundedRect {
                        rect: Rectangle::new(
                            Point::new(w * 0.5 - r, y - r),
                            Size::new(r * 2.0, r * 2.0),
                        ),
                        radius: r,
                        tone: RichTone::Primary,
                    });
                    ascent = (-(y - r)).max(ascent);
                }
                MathAccentKind::Ddot => {
                    let y = top - font_px * 0.06;
                    let r = (rule_w * 0.9).max(1.0);
                    let dx = (font_px * 0.15).max(r * 2.2);
                    for cx in [w * 0.5 - dx * 0.5, w * 0.5 + dx * 0.5] {
                        ops.push(RichOp::FillRoundedRect {
                            rect: Rectangle::new(
                                Point::new(cx - r, y - r),
                                Size::new(r * 2.0, r * 2.0),
                            ),
                            radius: r,
                            tone: RichTone::Primary,
                        });
                    }
                    ascent = (-(y - r)).max(ascent);
                }
            }

            MathBox {
                width: inner.width,
                ascent,
                descent,
                ops,
            }
        }
        MathNode::Delimited { left, right, body } => {
            let inner = layout_math_node(body, font_px, display, font_family, depth + 1);
            wrap_with_delimiters(inner, *left, *right, font_px, font_family)
        }
        MathNode::Matrix { kind, rows } => {
            let cell_px = if rows.len() > 2 {
                (font_px * 0.88).max(5.5)
            } else {
                font_px
            };
            let laid_rows: Vec<Vec<MathBox>> = rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|cell| layout_math_node(cell, cell_px, false, font_family, depth + 1))
                        .collect()
                })
                .collect();
            let col_count = laid_rows.iter().map(Vec::len).max().unwrap_or(0);
            if col_count == 0 {
                return MathBox::empty();
            }
            let mut col_widths = vec![0.0_f32; col_count];
            for row in &laid_rows {
                for (c, b) in row.iter().enumerate() {
                    col_widths[c] = col_widths[c].max(b.width);
                }
            }
            let col_gap = if *kind == MatrixKind::Aligned {
                font_px * 0.15
            } else {
                font_px * 0.72
            };
            let row_gap = font_px * 0.28;
            let mut row_heights = Vec::with_capacity(laid_rows.len());
            let mut total_h = 0.0_f32;
            for (r_idx, row) in laid_rows.iter().enumerate() {
                let asc = row.iter().map(|b| b.ascent).fold(cell_px * 0.75, f32::max);
                let desc = row.iter().map(|b| b.descent).fold(cell_px * 0.25, f32::max);
                row_heights.push((asc, desc));
                total_h += asc + desc;
                if r_idx + 1 < laid_rows.len() {
                    total_h += row_gap;
                }
            }

            let total_w: f32 =
                col_widths.iter().sum::<f32>() + col_gap * col_count.saturating_sub(1) as f32;
            let top_y = -axis - total_h * 0.5;
            let mut ops = Vec::new();
            let mut y = top_y;
            for (row, &(asc, desc)) in laid_rows.iter().zip(row_heights.iter()) {
                let baseline = y + asc;
                let mut x = 0.0_f32;
                for (c, b) in row.iter().enumerate() {
                    let cell_x = match kind {
                        MatrixKind::Cases => x,
                        MatrixKind::Aligned if c % 2 == 0 => x + (col_widths[c] - b.width),
                        MatrixKind::Aligned => x,
                        _ => x + (col_widths[c] - b.width) * 0.5,
                    };
                    b.shift_into(cell_x, baseline, &mut ops);
                    x += col_widths[c] + col_gap;
                }
                y += asc + desc + row_gap;
            }

            let inner = MathBox {
                width: total_w,
                ascent: -top_y,
                descent: (top_y + total_h).max(font_px * 0.25),
                ops,
            };
            let (left, right) = match kind {
                MatrixKind::Plain | MatrixKind::Aligned => ('.', '.'),
                MatrixKind::Paren => ('(', ')'),
                MatrixKind::Bracket => ('[', ']'),
                MatrixKind::Brace => ('{', '}'),
                MatrixKind::Vbar => ('|', '|'),
                MatrixKind::Cases => ('{', '.'),
            };
            wrap_with_delimiters(inner, left, right, font_px, font_family)
        }
    }
}

fn wrap_with_delimiters(
    inner: MathBox,
    left: char,
    right: char,
    font_px: f32,
    font_family: FontChoice,
) -> MathBox {
    if left == '.' && right == '.' {
        return inner;
    }
    let total_h = inner.ascent + inner.descent;
    let tall = total_h > font_px * 1.48;
    let rule_w = (font_px * 0.072).clamp(0.85, 2.5);
    let pad = font_px * 0.10;
    let top_y = -inner.ascent - font_px * 0.06;
    let bot_y = inner.descent + font_px * 0.06;

    let mut ops = Vec::new();
    let mut x = 0.0_f32;

    if left != '.' {
        let w = emit_delimiter(
            &mut ops,
            left,
            x,
            top_y,
            bot_y,
            font_px,
            rule_w,
            tall,
            font_family,
        );
        x += w + pad;
    }
    inner.shift_into(x, 0.0, &mut ops);
    x += inner.width;
    if right != '.' {
        x += pad;
        let w = emit_delimiter(
            &mut ops,
            right,
            x,
            top_y,
            bot_y,
            font_px,
            rule_w,
            tall,
            font_family,
        );
        x += w;
    }

    MathBox {
        width: x,
        ascent: (-top_y).max(inner.ascent),
        descent: bot_y.max(inner.descent),
        ops,
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_delimiter(
    ops: &mut Vec<RichOp>,
    delim: char,
    x: f32,
    top_y: f32,
    bot_y: f32,
    font_px: f32,
    rule_w: f32,
    tall: bool,
    font_family: FontChoice,
) -> f32 {
    if !tall {
        let text = delim.to_string();
        let style = TextRunStyle {
            math_serif: true,
            ..Default::default()
        };
        let sz = measure_run(&text, font_px, style, font_family);
        ops.push(RichOp::Text {
            text,
            pos: Point::new(x, -font_px * 0.86),
            font_px,
            style,
            tone: RichTone::Primary,
        });
        return sz.width;
    }

    let h = (bot_y - top_y).max(font_px);
    let w = (font_px * 0.34).clamp(4.0, h * 0.22);
    let mid_y = (top_y + bot_y) * 0.5;

    match delim {
        '(' => {
            let mut pts = Vec::with_capacity(9);
            for step in 0..=8 {
                let t = step as f32 / 8.0;
                let y = top_y + h * t;
                let curve = 4.0 * (t - 0.5) * (t - 0.5); // 1 at ends, 0 at center
                pts.push(Point::new(x + w * (0.15 + 0.85 * curve), y));
            }
            ops.push(RichOp::Polyline {
                points: pts,
                width: rule_w,
                tone: RichTone::Primary,
            });
            w
        }
        ')' => {
            let mut pts = Vec::with_capacity(9);
            for step in 0..=8 {
                let t = step as f32 / 8.0;
                let y = top_y + h * t;
                let curve = 4.0 * (t - 0.5) * (t - 0.5);
                pts.push(Point::new(x + w * (0.85 - 0.85 * curve), y));
            }
            ops.push(RichOp::Polyline {
                points: pts,
                width: rule_w,
                tone: RichTone::Primary,
            });
            w
        }
        '[' => {
            ops.push(RichOp::Polyline {
                points: vec![
                    Point::new(x + w, top_y),
                    Point::new(x + w * 0.18, top_y),
                    Point::new(x + w * 0.18, bot_y),
                    Point::new(x + w, bot_y),
                ],
                width: rule_w,
                tone: RichTone::Primary,
            });
            w
        }
        ']' => {
            ops.push(RichOp::Polyline {
                points: vec![
                    Point::new(x, top_y),
                    Point::new(x + w * 0.82, top_y),
                    Point::new(x + w * 0.82, bot_y),
                    Point::new(x, bot_y),
                ],
                width: rule_w,
                tone: RichTone::Primary,
            });
            w
        }
        '{' => {
            let bw = w * 1.18;
            let k = (h * 0.08).min(bw * 0.55);
            ops.push(RichOp::Polyline {
                points: vec![
                    Point::new(x + bw, top_y),
                    Point::new(x + bw * 0.52, top_y + k),
                    Point::new(x + bw * 0.52, mid_y - k),
                    Point::new(x, mid_y),
                    Point::new(x + bw * 0.52, mid_y + k),
                    Point::new(x + bw * 0.52, bot_y - k),
                    Point::new(x + bw, bot_y),
                ],
                width: rule_w,
                tone: RichTone::Primary,
            });
            bw
        }
        '}' => {
            let bw = w * 1.18;
            let k = (h * 0.08).min(bw * 0.55);
            ops.push(RichOp::Polyline {
                points: vec![
                    Point::new(x, top_y),
                    Point::new(x + bw * 0.48, top_y + k),
                    Point::new(x + bw * 0.48, mid_y - k),
                    Point::new(x + bw, mid_y),
                    Point::new(x + bw * 0.48, mid_y + k),
                    Point::new(x + bw * 0.48, bot_y - k),
                    Point::new(x, bot_y),
                ],
                width: rule_w,
                tone: RichTone::Primary,
            });
            bw
        }
        '‖' => {
            let gap = (rule_w * 2.2).max(2.2);
            ops.push(RichOp::Line {
                from: Point::new(x + rule_w, top_y),
                to: Point::new(x + rule_w, bot_y),
                width: rule_w,
                tone: RichTone::Primary,
            });
            ops.push(RichOp::Line {
                from: Point::new(x + rule_w + gap, top_y),
                to: Point::new(x + rule_w + gap, bot_y),
                width: rule_w,
                tone: RichTone::Primary,
            });
            rule_w * 2.0 + gap
        }
        _ => {
            // Vertical bar `|` and generic fallback.
            let cx = x + w * 0.4;
            ops.push(RichOp::Line {
                from: Point::new(cx, top_y),
                to: Point::new(cx, bot_y),
                width: rule_w,
                tone: RichTone::Primary,
            });
            w * 0.8
        }
    }
}

// ---------------------------------------------------------------------------
// Flow layout engine combining Markdown blocks + inline runs + LaTeX math boxes
// ---------------------------------------------------------------------------

struct InlineAtom {
    width: f32,
    ascent: f32,
    descent: f32,
    is_space: bool,
    kind: AtomKind,
}

enum AtomKind {
    Text {
        text: String,
        font_px: f32,
        style: TextRunStyle,
        tone: RichTone,
        strike: bool,
    },
    InlineCode {
        text: String,
        font_px: f32,
        pad_x: f32,
        pad_y: f32,
    },
    BubblePill {
        text: String,
        font_px: f32,
        solid: bool,
        pad_x: f32,
        pill_h: f32,
    },
    Math(MathBox),
}

fn split_wrappable_pieces(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut in_word = false;

    for (idx, ch) in text.char_indices() {
        let is_ascii_word = ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':' | '/');
        if ch.is_whitespace() {
            if in_word && start < idx {
                pieces.push(&text[start..idx]);
                in_word = false;
            }
            let next = idx + ch.len_utf8();
            pieces.push(&text[idx..next]);
            start = next;
        } else if is_ascii_word {
            if !in_word {
                start = idx;
                in_word = true;
            }
        } else {
            if in_word && start < idx {
                pieces.push(&text[start..idx]);
                in_word = false;
            }
            let next = idx + ch.len_utf8();
            pieces.push(&text[idx..next]);
            start = next;
        }
    }
    if in_word && start < text.len() {
        pieces.push(&text[start..]);
    }
    pieces
}

fn build_inline_atoms(
    segments: Vec<InlineSegment>,
    font_px: f32,
    tone: RichTone,
    font_family: FontChoice,
    wrap: bool,
) -> Vec<InlineAtom> {
    let mut atoms = Vec::new();
    let default_asc = font_px * 0.86;
    let default_desc = font_px * 0.32;

    for seg in segments {
        match seg {
            InlineSegment::Text {
                text,
                style,
                strike,
            } => {
                if !wrap {
                    let sz = measure_run(&text, font_px, style, font_family);
                    atoms.push(InlineAtom {
                        width: sz.width,
                        ascent: default_asc,
                        descent: (sz.height - default_asc).max(default_desc),
                        is_space: text.chars().all(|c| c == ' '),
                        kind: AtomKind::Text {
                            text,
                            font_px,
                            style,
                            tone,
                            strike,
                        },
                    });
                } else {
                    let sp_w = measure_space(font_px, style, font_family);
                    for piece in split_wrappable_pieces(&text) {
                        let is_sp = piece == " ";
                        let (w, h) = if is_sp {
                            (sp_w, font_px * 1.2)
                        } else {
                            let sz = measure_run(piece, font_px, style, font_family);
                            (sz.width, sz.height)
                        };
                        atoms.push(InlineAtom {
                            width: w,
                            ascent: default_asc,
                            descent: (h - default_asc).max(default_desc),
                            is_space: is_sp,
                            kind: AtomKind::Text {
                                text: piece.to_string(),
                                font_px,
                                style,
                                tone,
                                strike,
                            },
                        });
                    }
                }
            }
            InlineSegment::InlineCode(code) => {
                let code_px = (font_px * 0.90).max(5.5);
                let style = TextRunStyle {
                    mono: true,
                    ..Default::default()
                };
                let sz = measure_run(&code, code_px, style, font_family);
                let pad_x = (code_px * 0.34).max(2.5);
                let pad_y = (code_px * 0.14).max(1.2);
                let asc = code_px * 0.86 + pad_y;
                let desc = (sz.height - code_px * 0.86).max(code_px * 0.28) + pad_y;
                atoms.push(InlineAtom {
                    width: sz.width + pad_x * 2.0,
                    ascent: asc,
                    descent: desc,
                    is_space: false,
                    kind: AtomKind::InlineCode {
                        text: code,
                        font_px: code_px,
                        pad_x,
                        pad_y,
                    },
                });
            }
            InlineSegment::BubblePill { text, solid } => {
                let pill_px = (font_px * 0.90).max(5.5);
                let style = TextRunStyle {
                    bold: solid,
                    ..Default::default()
                };
                let sz = measure_run(&text, pill_px, style, font_family);
                let pad_x = (font_px * 0.46).max(3.5);
                let pill_h = (font_px * 1.38).max(sz.height + 2.0);
                let asc = pill_h * 0.72;
                let desc = pill_h - asc;
                atoms.push(InlineAtom {
                    width: sz.width + pad_x * 2.0,
                    ascent: asc,
                    descent: desc,
                    is_space: false,
                    kind: AtomKind::BubblePill {
                        text,
                        font_px: pill_px,
                        solid,
                        pad_x,
                        pill_h,
                    },
                });
            }
            InlineSegment::InlineMath(expr) => {
                let mbox = layout_latex_math(&expr, font_px, false, font_family);
                atoms.push(InlineAtom {
                    width: mbox.width,
                    ascent: mbox.ascent.max(default_asc),
                    descent: mbox.descent.max(default_desc),
                    is_space: false,
                    kind: AtomKind::Math(mbox),
                });
            }
        }
    }
    atoms
}

/// Flows `atoms` into wrapped visual lines starting at `(origin_x, origin_y)`,
/// aligning all text runs, inline code capsules, bubble pills, and math boxes
/// on each line's shared typographic baseline. Returns `(used_width, total_height)`.
#[allow(clippy::too_many_arguments)]
fn layout_inline_flow(
    atoms: Vec<InlineAtom>,
    origin_x: f32,
    origin_y: f32,
    max_width: f32,
    font_px: f32,
    line_height: f32,
    ops: &mut Vec<RichOp>,
) -> (f32, f32) {
    let min_row_h = font_px * line_height.max(1.0);
    if atoms.is_empty() {
        return (0.0, min_row_h);
    }

    let mut lines: Vec<Vec<InlineAtom>> = Vec::new();
    let mut cur_line: Vec<InlineAtom> = Vec::new();
    let mut cur_w = 0.0_f32;

    for atom in atoms {
        if cur_line.is_empty() && atom.is_space {
            continue;
        }
        if max_width.is_finite() && !cur_line.is_empty() && cur_w + atom.width > max_width {
            while cur_line.last().is_some_and(|a| a.is_space) {
                cur_line.pop();
            }
            if !cur_line.is_empty() {
                lines.push(std::mem::take(&mut cur_line));
            }
            cur_w = 0.0;
            if atom.is_space {
                continue;
            }
        }
        cur_w += atom.width;
        cur_line.push(atom);
    }
    while cur_line.last().is_some_and(|a| a.is_space) {
        cur_line.pop();
    }
    if !cur_line.is_empty() {
        lines.push(cur_line);
    }
    if lines.is_empty() {
        return (0.0, min_row_h);
    }

    let mut y = origin_y;
    let mut max_used_w = 0.0_f32;
    let extra_leading = (font_px * (line_height - 1.18)).max(font_px * 0.14);

    for (line_idx, line) in lines.into_iter().enumerate() {
        let line_asc = line.iter().map(|a| a.ascent).fold(font_px * 0.86, f32::max);
        let line_desc = line
            .iter()
            .map(|a| a.descent)
            .fold(font_px * 0.30, f32::max);
        let row_h = (line_asc + line_desc + extra_leading).max(min_row_h);
        let baseline = y + line_asc + extra_leading * 0.35;

        let mut x = origin_x;
        let mut coalesced_text: Option<(String, Point, f32, TextRunStyle, RichTone, bool, f32)> =
            None;

        let flush_text =
            |pending: &mut Option<(String, Point, f32, TextRunStyle, RichTone, bool, f32)>,
             ops: &mut Vec<RichOp>| {
                if let Some((text, pos, sz, style, tone, strike, width)) = pending.take()
                    && !text.is_empty()
                {
                    ops.push(RichOp::Text {
                        text,
                        pos,
                        font_px: sz,
                        style,
                        tone,
                    });
                    if strike && width > 0.5 {
                        let sy = pos.y + sz * 0.58;
                        ops.push(RichOp::Line {
                            from: Point::new(pos.x, sy),
                            to: Point::new(pos.x + width, sy),
                            width: (sz * 0.075).clamp(0.8, 2.5),
                            tone,
                        });
                    }
                }
            };

        for atom in line {
            let atom_w = atom.width;
            match atom.kind {
                AtomKind::Text {
                    text,
                    font_px: run_px,
                    style,
                    tone,
                    strike,
                } => {
                    let pos = Point::new(x, baseline - run_px * 0.86);
                    let can_merge = coalesced_text.as_ref().is_some_and(|p| {
                        (p.2 - run_px).abs() < 0.05 && p.3 == style && p.4 == tone && p.5 == strike
                    });
                    if can_merge {
                        let p = coalesced_text.as_mut().unwrap();
                        p.0.push_str(&text);
                        p.6 += atom_w;
                    } else {
                        flush_text(&mut coalesced_text, ops);
                        coalesced_text = Some((text, pos, run_px, style, tone, strike, atom_w));
                    }
                }
                AtomKind::InlineCode {
                    text,
                    font_px: code_px,
                    pad_x,
                    pad_y,
                } => {
                    flush_text(&mut coalesced_text, ops);
                    let rect_y = baseline - code_px * 0.86 - pad_y;
                    let rect_h = code_px * 1.18 + pad_y * 2.0;
                    let radius = (code_px * 0.26).clamp(2.0, 5.0);
                    ops.push(RichOp::FillRoundedRect {
                        rect: Rectangle::new(Point::new(x, rect_y), Size::new(atom_w, rect_h)),
                        radius,
                        tone: RichTone::CodeBg,
                    });
                    ops.push(RichOp::Text {
                        text,
                        pos: Point::new(x + pad_x, baseline - code_px * 0.86),
                        font_px: code_px,
                        style: TextRunStyle {
                            mono: true,
                            ..Default::default()
                        },
                        tone: RichTone::Primary,
                    });
                }
                AtomKind::BubblePill {
                    text,
                    font_px: pill_px,
                    solid,
                    pad_x,
                    pill_h,
                } => {
                    flush_text(&mut coalesced_text, ops);
                    let rect_y = baseline - pill_h * 0.72;
                    let radius = (pill_h * 0.38).min(font_px * 0.58);
                    let (bg_tone, fg_tone) = if solid {
                        (RichTone::SolidPillBg, RichTone::SolidPillText)
                    } else {
                        (RichTone::SoftPillBg, RichTone::SoftPillText)
                    };
                    ops.push(RichOp::FillRoundedRect {
                        rect: Rectangle::new(Point::new(x, rect_y), Size::new(atom_w, pill_h)),
                        radius,
                        tone: bg_tone,
                    });
                    ops.push(RichOp::Text {
                        text,
                        pos: Point::new(x + pad_x, rect_y + (pill_h - pill_px * 1.18) * 0.5),
                        font_px: pill_px,
                        style: TextRunStyle {
                            bold: solid,
                            ..Default::default()
                        },
                        tone: fg_tone,
                    });
                }
                AtomKind::Math(mbox) => {
                    flush_text(&mut coalesced_text, ops);
                    mbox.shift_into(x, baseline, ops);
                }
            }
            x += atom_w;
        }
        flush_text(&mut coalesced_text, ops);

        max_used_w = max_used_w.max(x - origin_x);
        y += row_h;
        let _ = line_idx;
    }

    (max_used_w, (y - origin_y).max(min_row_h))
}

fn compute_rich_layout(content: &str, opts: RichLayoutOptions) -> RichDocLayout {
    let font_px = opts.font_px.max(1.0);
    let line_h = opts.line_height.max(1.0);
    let line_px = font_px * line_h;
    let para_gap = ((opts.paragraph_spacing - line_h).max(0.0) * font_px).min(font_px * 0.75);
    let wrap = opts.max_width.is_finite();
    let max_w = if wrap {
        opts.max_width.max(font_px * 2.0)
    } else {
        f32::INFINITY
    };

    let blocks = parse_blocks(content);
    let mut ops = Vec::new();
    let mut y = 0.0_f32;
    let mut used_w = 0.0_f32;
    let last_idx = blocks.len().saturating_sub(1);

    for (idx, block) in blocks.into_iter().enumerate() {
        match block {
            Block::Empty => {
                y += line_px * 0.72;
            }
            Block::HorizontalRule => {
                let rule_y = y + line_px * 0.45;
                let rule_len = if wrap {
                    max_w
                } else {
                    used_w.max(font_px * 10.0)
                };
                ops.push(RichOp::Line {
                    from: Point::new(0.0, rule_y),
                    to: Point::new(rule_len, rule_y),
                    width: (font_px * 0.08).clamp(0.8, 2.0),
                    tone: RichTone::Rule,
                });
                used_w = used_w.max(rule_len);
                y += line_px * 0.90;
            }
            Block::Heading { level, text } => {
                let scale = match level {
                    1 => 1.38,
                    2 => 1.22,
                    3 => 1.10,
                    _ => 1.03,
                };
                let h_px = font_px * scale;
                let base_style = TextRunStyle {
                    bold: true,
                    ..Default::default()
                };
                let segs = parse_inline(text, base_style, opts.allow_bubble_pills);
                let atoms =
                    build_inline_atoms(segs, h_px, RichTone::Primary, opts.font_family, wrap);
                let (w, h) = layout_inline_flow(atoms, 0.0, y, max_w, h_px, 1.32, &mut ops);
                used_w = used_w.max(w);
                y += h + font_px * 0.18;
            }
            Block::Paragraph(text) => {
                let segs = parse_inline(text, TextRunStyle::default(), opts.allow_bubble_pills);
                let atoms =
                    build_inline_atoms(segs, font_px, RichTone::Primary, opts.font_family, wrap);
                let (w, h) = layout_inline_flow(atoms, 0.0, y, max_w, font_px, line_h, &mut ops);
                used_w = used_w.max(w);
                y += h;
            }
            Block::BulletItem { marker, text } => {
                let indent = (font_px * 1.25).max(12.0);
                let marker_style = TextRunStyle {
                    bold: marker == "•",
                    ..Default::default()
                };
                let marker_w = measure_run(&marker, font_px, marker_style, opts.font_family).width;
                let marker_x = (indent - marker_w - font_px * 0.30).max(0.0);
                ops.push(RichOp::Text {
                    text: marker,
                    pos: Point::new(
                        marker_x,
                        y + (font_px * (line_h - 1.18)).max(font_px * 0.14) * 0.35,
                    ),
                    font_px,
                    style: marker_style,
                    tone: RichTone::Muted,
                });
                let segs = parse_inline(text, TextRunStyle::default(), opts.allow_bubble_pills);
                let inner_max = if wrap {
                    (max_w - indent).max(font_px * 2.0)
                } else {
                    f32::INFINITY
                };
                let atoms =
                    build_inline_atoms(segs, font_px, RichTone::Primary, opts.font_family, wrap);
                let (w, h) =
                    layout_inline_flow(atoms, indent, y, inner_max, font_px, line_h, &mut ops);
                used_w = used_w.max(indent + w);
                y += h;
            }
            Block::Quote(quote_lines) => {
                let bar_w = (font_px * 0.22).clamp(2.2, 4.0);
                let indent = bar_w + font_px * 0.65;
                let inner_max = if wrap {
                    (max_w - indent).max(font_px * 2.0)
                } else {
                    f32::INFINITY
                };
                let start_y = y;
                for qline in quote_lines {
                    if qline.is_empty() {
                        y += line_px * 0.65;
                    } else {
                        let segs =
                            parse_inline(qline, TextRunStyle::default(), opts.allow_bubble_pills);
                        let atoms = build_inline_atoms(
                            segs,
                            font_px,
                            RichTone::Muted,
                            opts.font_family,
                            wrap,
                        );
                        let (w, h) = layout_inline_flow(
                            atoms, indent, y, inner_max, font_px, line_h, &mut ops,
                        );
                        used_w = used_w.max(indent + w);
                        y += h;
                    }
                }
                let q_h = (y - start_y).max(line_px);
                ops.push(RichOp::FillRoundedRect {
                    rect: Rectangle::new(
                        Point::new(0.0, start_y + 1.5),
                        Size::new(bar_w, (q_h - 3.0).max(4.0)),
                    ),
                    radius: bar_w * 0.5,
                    tone: RichTone::Rule,
                });
            }
            Block::Code(code_lines) => {
                let code_px = (font_px * 0.88).max(5.5);
                let code_line_h = code_px * 1.40;
                let pad_x = (code_px * 0.65).max(5.0);
                let pad_y = (code_px * 0.48).max(4.0);
                let mono = TextRunStyle {
                    mono: true,
                    ..Default::default()
                };
                let mut block_w = 0.0_f32;
                let inner_max = if wrap {
                    (max_w - pad_x * 2.0).max(code_px * 3.0)
                } else {
                    f32::INFINITY
                };
                let mut pending_ops = Vec::new();
                let mut cy = y + pad_y;
                if code_lines.is_empty() {
                    cy += code_line_h;
                } else {
                    for cl in code_lines {
                        if cl.is_empty() {
                            cy += code_line_h;
                            continue;
                        }
                        if !wrap {
                            let sz = measure_run(cl, code_px, mono, opts.font_family);
                            block_w = block_w.max(sz.width);
                            pending_ops.push(RichOp::Text {
                                text: cl.to_string(),
                                pos: Point::new(pad_x, cy),
                                font_px: code_px,
                                style: mono,
                                tone: RichTone::Primary,
                            });
                            cy += code_line_h;
                        } else {
                            let atoms = build_inline_atoms(
                                vec![InlineSegment::Text {
                                    text: cl.to_string(),
                                    style: mono,
                                    strike: false,
                                }],
                                code_px,
                                RichTone::Primary,
                                opts.font_family,
                                true,
                            );
                            let (w, h) = layout_inline_flow(
                                atoms,
                                pad_x,
                                cy,
                                inner_max,
                                code_px,
                                1.38,
                                &mut pending_ops,
                            );
                            block_w = block_w.max(w);
                            cy += h;
                        }
                    }
                }
                let card_w = if wrap {
                    max_w.min((block_w + pad_x * 2.0).max(max_w * 0.85))
                } else {
                    (block_w + pad_x * 2.0).max(code_px * 6.0)
                };
                let card_h = (cy - y + pad_y).max(code_line_h + pad_y * 2.0);
                ops.push(RichOp::FillRoundedRect {
                    rect: Rectangle::new(Point::new(0.0, y), Size::new(card_w, card_h)),
                    radius: (code_px * 0.42).clamp(3.0, 7.0),
                    tone: RichTone::CodeBg,
                });
                ops.extend(pending_ops);
                used_w = used_w.max(card_w);
                y += card_h + font_px * 0.20;
            }
            Block::DisplayMath(expr) => {
                let pad_y = font_px * 0.28;
                let mbox = layout_latex_math(&expr, font_px * 1.06, true, opts.font_family);
                let x = if wrap && mbox.width < max_w {
                    (max_w - mbox.width) * 0.5
                } else {
                    0.0
                };
                let baseline = y + pad_y + mbox.ascent;
                mbox.shift_into(x, baseline, &mut ops);
                used_w = used_w.max(x + mbox.width);
                y += pad_y * 2.0 + mbox.ascent + mbox.descent;
            }
        }

        if idx < last_idx {
            y += para_gap * 0.5;
        }
    }

    RichDocLayout {
        size: Size::new(used_w.max(font_px), y.max(line_px)),
        ops,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_syntax_detector_skips_plain_prose_and_catches_markdown_and_latex() {
        assert!(!has_rich_syntax("Plain English text and 普通中文批注 123"));
        assert!(!has_rich_syntax("Price is $100 today"));
        assert!(has_rich_syntax("Inline **bold** text"));
        assert!(has_rich_syntax("Inline *italic* text"));
        assert!(has_rich_syntax("Inline ~~deleted~~ text"));
        assert!(has_rich_syntax("Use `cargo test` here"));
        assert!(has_rich_syntax("# Heading 1"));
        assert!(has_rich_syntax("- list item"));
        assert!(has_rich_syntax("> quoted note"));
        assert!(has_rich_syntax("Energy $E = mc^2$"));
        assert!(has_rich_syntax("$$\\frac{a}{b}$$"));
    }

    #[test]
    fn latex_fraction_sqrt_scripts_and_matrix_produce_vector_primitives() {
        let layout = layout_rich_text_cached(
            "$$x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$$\n\nMatrix: $\\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix}$",
            RichLayoutOptions {
                font_px: 14.0,
                max_width: 320.0,
                line_height: 1.5,
                paragraph_spacing: 2.0,
                font_family: FontChoice::DEFAULT,
                allow_bubble_pills: false,
            },
        );
        assert!(layout.size.width > 40.0 && layout.size.height > 40.0);
        // Must emit fraction horizontal bar (`Line`) and square-root radical + delimiters (`Polyline`).
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, RichOp::Line { .. }))
        );
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, RichOp::Polyline { .. }))
        );
        // Must resolve `\pm` into Unicode `±`.
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, RichOp::Text { text, .. } if text.contains('±')))
        );
    }

    #[test]
    fn markdown_blocks_and_inline_styles_layout_cleanly() {
        let md = "# 论文笔记\n- **核心结论**：`O(n log n)` 优于 ~~O(n^2)~~\n> 引用：$\\sum_{i=1}^{n} \\alpha_i \\le 1$\n---\n```rust\nlet x = 1;\n```";
        let layout = layout_rich_text_cached(
            md,
            RichLayoutOptions {
                font_px: 13.0,
                max_width: 260.0,
                line_height: 1.45,
                paragraph_spacing: 1.8,
                font_family: FontChoice::DEFAULT,
                allow_bubble_pills: false,
            },
        );
        assert!(layout.size.height > 100.0);
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, RichOp::Text { style, .. } if style.bold))
        );
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, RichOp::Text { style, .. } if style.mono))
        );
        assert!(layout.ops.iter().any(|op| matches!(
            op,
            RichOp::FillRoundedRect {
                tone: RichTone::CodeBg,
                ..
            }
        )));
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, RichOp::Text { text, .. } if text.contains('∑')))
        );
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, RichOp::Text { text, .. } if text.contains('α')))
        );
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, RichOp::Text { text, .. } if text.contains('≤')))
        );
    }

    #[test]
    fn malformed_partial_latex_never_panics_or_loops() {
        for broken in [
            "$\\frac{1}{",
            "$$\\sqrt[3]{x + \\left( a$",
            "$\\begin{pmatrix} 1 & 2 \\\\",
            "$x^^__ {{{{{{{{{{{{{{{{{{{{{{{{{{{{",
            "***unclosed **bold `code ~~strike",
        ] {
            let layout = layout_rich_text_cached(
                broken,
                RichLayoutOptions {
                    font_px: 12.0,
                    max_width: 200.0,
                    line_height: 1.4,
                    paragraph_spacing: 1.6,
                    font_family: FontChoice::DEFAULT,
                    allow_bubble_pills: true,
                },
            );
            assert!(layout.size.width > 0.0 && layout.size.height > 0.0);
        }
    }
}
