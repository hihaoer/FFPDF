//! Core annotation data types, decoupled from UI theme colors.

use std::collections::HashSet;
use std::fmt;
use std::num::NonZeroUsize;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use iced::Size;
use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{self as iced_text, Paragraph as _};
use lru::LruCache;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::bbox::ScaleTransform;
use super::bubble::{BubbleTail, layout_bubble_with_font};
pub use super::color::{PRESET_COLORS, rgba_with_opacity};
use super::geometry::{NormPoint, PageView, PaperFrame, VisPoint, VisRect};
use super::tool::ToolId;
use crate::engine::NormalizedCrop;

const TEXT_LAYOUT_CACHE_CAP: usize = 256;

static INTERNED_FONTS: LazyLock<Mutex<HashSet<&'static str>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// Pools a font family string into a process-lifetime `&'static str` so
/// [`AnnotationStyle`] stays `Copy` and feeds `iced::Font::with_name` directly.
pub fn intern_font_name(name: &str) -> &'static str {
    let trimmed = name.trim();
    if let Ok(mut set) = INTERNED_FONTS.lock() {
        if let Some(&existing) = set.get(trimmed) {
            return existing;
        }
        let leaked: &'static str = Box::leak(trimmed.to_owned().into_boxed_str());
        set.insert(leaked);
        leaked
    } else {
        Box::leak(trimmed.to_owned().into_boxed_str())
    }
}

/// Optional font family override for text/bubble/margin-note annotations.
/// `None` resolves to the platform's default UI font (`crate::ui::font()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FontChoice(pub Option<&'static str>);

impl FontChoice {
    pub const DEFAULT: Self = Self(None);

    pub fn custom(name: &str) -> Self {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            Self::DEFAULT
        } else {
            Self(Some(intern_font_name(trimmed)))
        }
    }

    pub const fn is_default(&self) -> bool {
        self.0.is_none()
    }

    #[allow(dead_code)]
    pub const fn family_name(self) -> Option<&'static str> {
        self.0
    }

    pub fn to_iced_font(self) -> iced::Font {
        match self.0 {
            Some(name) => iced::Font::with_name(name),
            None => crate::ui::font(),
        }
    }

    pub fn to_iced_strong(self) -> iced::Font {
        let base = self.to_iced_font();
        iced::Font {
            weight: if cfg!(target_os = "windows") {
                iced::font::Weight::Semibold
            } else {
                iced::font::Weight::Bold
            },
            ..base
        }
    }

    /// Friendly display label for UI dropdowns (localizes common Windows/macOS CJK font names).
    pub fn display_label(self) -> &'static str {
        match self.0 {
            None => "默认字体",
            Some("Microsoft YaHei UI") => "微软雅黑 UI",
            Some("Microsoft YaHei") => "微软雅黑",
            Some("SimSun") => "宋体 (SimSun)",
            Some("NSimSun") => "新宋体 (NSimSun)",
            Some("SimHei") => "黑体 (SimHei)",
            Some("KaiTi") => "楷体 (KaiTi)",
            Some("FangSong") => "仿宋 (FangSong)",
            Some("DengXian") => "等线 (DengXian)",
            Some("PingFang SC") => "苹方 (PingFang SC)",
            Some("Songti SC") => "宋体 (Songti SC)",
            Some("Heiti SC") => "黑体 (Heiti SC)",
            Some("Kaiti SC") => "楷体 (Kaiti SC)",
            Some(other) => other,
        }
    }
}

impl fmt::Display for FontChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_label())
    }
}

impl Serialize for FontChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Some(name) => serializer.serialize_some(name),
            None => serializer.serialize_none(),
        }
    }
}

impl<'de> Deserialize<'de> for FontChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Option::<String>::deserialize(deserializer)?;
        Ok(match raw {
            Some(name) => Self::custom(&name),
            None => Self::DEFAULT,
        })
    }
}

/// Discovers installed system fonts via `iced`'s cross-platform `cosmic_text::fontdb`,
/// prioritizing common CJK & Latin typography fonts at the top of the list.
pub fn available_font_choices() -> &'static [FontChoice] {
    static CHOICES: OnceLock<Vec<FontChoice>> = OnceLock::new();
    CHOICES.get_or_init(|| {
        const PREFERRED: &[&str] = &[
            "Microsoft YaHei",
            "Microsoft YaHei UI",
            "SimSun",
            "SimHei",
            "KaiTi",
            "FangSong",
            "DengXian",
            "PingFang SC",
            "Songti SC",
            "Heiti SC",
            "Kaiti SC",
            "Noto Sans SC",
            "Noto Serif SC",
            "Source Han Sans SC",
            "Arial",
            "Times New Roman",
            "Georgia",
            "Calibri",
            "Cambria",
            "Segoe UI",
            "Verdana",
            "Tahoma",
            "Helvetica",
            "Consolas",
            "Courier New",
        ];

        let mut installed = HashSet::<String>::new();
        if let Ok(mut fonts) = iced::advanced::graphics::text::font_system().write() {
            for face in fonts.raw().db().faces() {
                if let Some((name, _)) = face.families.first() {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with('.') {
                        installed.insert(trimmed.to_owned());
                    }
                }
            }
        }

        let mut list = vec![FontChoice::DEFAULT];
        let mut seen = HashSet::<&'static str>::new();
        for &pref in PREFERRED {
            if installed.contains(pref) && seen.insert(pref) {
                list.push(FontChoice(Some(pref)));
            }
        }
        let mut extras: Vec<String> = installed
            .into_iter()
            .filter(|n| !seen.contains(n.as_str()))
            .collect();
        extras.sort_unstable();
        for name in extras.into_iter().take(30) {
            list.push(FontChoice::custom(&name));
        }
        list
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TextLayoutKey {
    content: String,
    font_family: FontChoice,
    font_q: i32,
    max_w_q: Option<i32>,
    line_h_q: i32,
    para_q: i32,
}

#[derive(Debug, Clone)]
struct CachedTextLayout {
    /// `(byte_start, byte_end, y_offset)` for each `\n`-delimited paragraph slice.
    spans: Vec<(usize, usize, f32)>,
    total: Size,
}

static TEXT_LAYOUT_CACHE: LazyLock<Mutex<LruCache<TextLayoutKey, Arc<CachedTextLayout>>>> =
    LazyLock::new(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(TEXT_LAYOUT_CACHE_CAP).unwrap(),
        ))
    });

/// Stable page identifier (maps to `PageOrder` source IDs, independent of display slot).
pub type PageSourceId = u32;

/// Unique identifier for an annotation instance within the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AnnotationId(pub u64);

/// Default line spacing multiplier inside a text paragraph (`1.5` = 150%).
pub const DEFAULT_TEXT_LINE_HEIGHT: f32 = 1.5;
/// Default paragraph spacing multiplier across hard line breaks (`2.5` = 250%).
pub const DEFAULT_TEXT_PARAGRAPH_SPACING: f32 = 2.5;

fn default_text_line_height() -> f32 {
    DEFAULT_TEXT_LINE_HEIGHT
}

fn default_text_paragraph_spacing() -> f32 {
    DEFAULT_TEXT_PARAGRAPH_SPACING
}

fn default_dash_scale() -> f32 {
    1.0
}

fn default_end_cap() -> EndpointStyle {
    EndpointStyle::Triangle
}

/// Stroke dash pattern for geometric vector shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StrokePattern {
    #[default]
    Solid,
    Dashed,
    LongDash,
    Dotted,
    DashDot,
}

impl StrokePattern {
    pub const ALL: [Self; 5] = [
        Self::Solid,
        Self::Dashed,
        Self::LongDash,
        Self::Dotted,
        Self::DashDot,
    ];
}

/// Border style for `Shape::Rect`: standard (optionally rounded) or wavy frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RectBorderStyle {
    #[default]
    Normal,
    Wavy,
}

/// PPT-style start/end cap style for `Shape::Arrow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EndpointStyle {
    #[default]
    None,
    Triangle,
    Stealth,
    OpenArrow,
    Circle,
    Diamond,
    Bar,
}

impl EndpointStyle {
    pub const ALL: [Self; 7] = [
        Self::None,
        Self::Triangle,
        Self::Stealth,
        Self::OpenArrow,
        Self::Circle,
        Self::Diamond,
        Self::Bar,
    ];
}

/// Z-order layer rearrangement operations on the active page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerAction {
    BringToFront,
    BringForward,
    SendBackward,
    SendToBack,
}

/// Visual styling properties shared by annotation tools and created shapes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AnnotationStyle {
    /// Primary stroke / ink / text color (RGB + alpha=1; effective opacity is stored separately).
    pub color: [f32; 4],
    /// Logical stroke or brush width (in logical px at 100% zoom).
    pub stroke_width: f32,
    /// Effective opacity (`0.1..=1.0`).
    pub opacity: f32,
    /// Whether closed shapes (rect / ellipse) render an interior fill.
    pub fill_enabled: bool,
    /// Fill color for closed shapes.
    pub fill_color: [f32; 4],
    /// Font size (in logical pt) for text annotations.
    pub font_size: f32,
    /// Line spacing multiplier inside a paragraph (`1.5` = 150%).
    #[serde(default = "default_text_line_height")]
    pub line_height: f32,
    /// Paragraph spacing multiplier across hard line breaks (`2.5` = 250%).
    #[serde(default = "default_text_paragraph_spacing")]
    pub paragraph_spacing: f32,
    /// Corner radius (logical px at 100% zoom) for `Shape::Rect` (`0.0` = sharp corners).
    #[serde(default)]
    pub corner_radius: f32,
    /// Dash pattern for vector shapes (`Rect`, `Ellipse`, `Line`, `Arrow`, etc.).
    #[serde(default)]
    pub stroke_pattern: StrokePattern,
    /// Dash density scale multiplier (`0.5..=2.5`, default `1.0`).
    #[serde(default = "default_dash_scale")]
    pub dash_scale: f32,
    /// Border mode for `Shape::Rect` (`Normal` or `Wavy`).
    #[serde(default)]
    pub rect_border: RectBorderStyle,
    /// Start cap style for `Shape::Arrow` (`None` by default).
    #[serde(default)]
    pub start_cap: EndpointStyle,
    /// End cap style for `Shape::Arrow` (`Triangle` by default, keeping old JSON files compatible).
    #[serde(default = "default_end_cap")]
    pub end_cap: EndpointStyle,
    /// Optional font family override for Text, Bubble, and MarginNote annotations.
    #[serde(default, skip_serializing_if = "FontChoice::is_default")]
    pub font_family: FontChoice,
}

impl AnnotationStyle {
    pub fn default_shape() -> Self {
        Self {
            color: PRESET_COLORS[4], // Vermilion Red (#F44336)
            stroke_width: 2.5,
            opacity: 1.0,
            fill_enabled: false,
            fill_color: PRESET_COLORS[5], // Folio Gold (#FFC400)
            font_size: 16.0,
            line_height: DEFAULT_TEXT_LINE_HEIGHT,
            paragraph_spacing: DEFAULT_TEXT_PARAGRAPH_SPACING,
            corner_radius: 0.0,
            stroke_pattern: StrokePattern::Solid,
            dash_scale: 1.0,
            rect_border: RectBorderStyle::Normal,
            start_cap: EndpointStyle::None,
            end_cap: EndpointStyle::Triangle,
            font_family: FontChoice::DEFAULT,
        }
    }

    pub fn default_arrow() -> Self {
        Self {
            start_cap: EndpointStyle::None,
            end_cap: EndpointStyle::Triangle,
            ..Self::default_shape()
        }
    }

    pub fn default_highlight() -> Self {
        Self {
            color: PRESET_COLORS[5], // Folio Gold (#FFC400)
            stroke_width: 18.0,
            opacity: 0.38,
            fill_enabled: false,
            fill_color: PRESET_COLORS[5],
            font_size: 16.0,
            line_height: DEFAULT_TEXT_LINE_HEIGHT,
            paragraph_spacing: DEFAULT_TEXT_PARAGRAPH_SPACING,
            corner_radius: 0.0,
            stroke_pattern: StrokePattern::Solid,
            dash_scale: 1.0,
            rect_border: RectBorderStyle::Normal,
            start_cap: EndpointStyle::None,
            end_cap: EndpointStyle::Triangle,
            font_family: FontChoice::DEFAULT,
        }
    }

    pub fn default_freehand() -> Self {
        Self {
            color: PRESET_COLORS[0], // Sky Blue (#03A9F4)
            stroke_width: 3.0,
            opacity: 1.0,
            fill_enabled: false,
            fill_color: PRESET_COLORS[0],
            font_size: 16.0,
            line_height: DEFAULT_TEXT_LINE_HEIGHT,
            paragraph_spacing: DEFAULT_TEXT_PARAGRAPH_SPACING,
            corner_radius: 0.0,
            stroke_pattern: StrokePattern::Solid,
            dash_scale: 1.0,
            rect_border: RectBorderStyle::Normal,
            start_cap: EndpointStyle::None,
            end_cap: EndpointStyle::Triangle,
            font_family: FontChoice::DEFAULT,
        }
    }

    pub fn default_text() -> Self {
        Self {
            color: PRESET_COLORS[4], // Vermilion Red (#F44336)
            stroke_width: 1.0,
            opacity: 1.0,
            fill_enabled: false,
            fill_color: PRESET_COLORS[11],
            font_size: 18.0,
            line_height: DEFAULT_TEXT_LINE_HEIGHT,
            paragraph_spacing: DEFAULT_TEXT_PARAGRAPH_SPACING,
            corner_radius: 0.0,
            stroke_pattern: StrokePattern::Solid,
            dash_scale: 1.0,
            rect_border: RectBorderStyle::Normal,
            start_cap: EndpointStyle::None,
            end_cap: EndpointStyle::Triangle,
            font_family: FontChoice::DEFAULT,
        }
    }

    pub fn default_bubble() -> Self {
        Self {
            color: PRESET_COLORS[6], // Folio Obsidian (#202123)
            stroke_width: 1.0,
            opacity: 1.0,
            fill_enabled: false,
            fill_color: PRESET_COLORS[11], // Folio Paper White (#FFFFFF)
            font_size: 14.0,
            line_height: DEFAULT_TEXT_LINE_HEIGHT,
            paragraph_spacing: DEFAULT_TEXT_PARAGRAPH_SPACING,
            corner_radius: 0.0,
            stroke_pattern: StrokePattern::Solid,
            dash_scale: 1.0,
            rect_border: RectBorderStyle::Normal,
            start_cap: EndpointStyle::None,
            end_cap: EndpointStyle::Triangle,
            font_family: FontChoice::DEFAULT,
        }
    }

    pub fn default_margin_note() -> Self {
        Self {
            color: [0.92, 0.58, 0.08, 1.0], // Warm Amber accent for leader + highlight + left bar
            stroke_width: 1.5,
            opacity: 1.0,
            fill_enabled: true,
            fill_color: [1.0, 0.985, 0.93, 1.0], // Soft warm note card surface
            font_size: 11.5,
            line_height: 1.4,
            paragraph_spacing: 1.8,
            corner_radius: 6.0,
            stroke_pattern: StrokePattern::Solid,
            dash_scale: 1.0,
            rect_border: RectBorderStyle::Normal,
            start_cap: EndpointStyle::None,
            end_cap: EndpointStyle::Triangle,
            font_family: FontChoice::DEFAULT,
        }
    }

    pub fn default_sticky_note() -> Self {
        Self {
            color: [0.97, 0.74, 0.12, 1.0], // Acrobat-style warm note gold
            stroke_width: 1.2,
            opacity: 1.0,
            fill_enabled: true,
            fill_color: [1.0, 0.985, 0.90, 1.0],
            font_size: 12.0,
            line_height: 1.4,
            paragraph_spacing: 1.8,
            corner_radius: 6.0,
            stroke_pattern: StrokePattern::Solid,
            dash_scale: 1.0,
            rect_border: RectBorderStyle::Normal,
            start_cap: EndpointStyle::None,
            end_cap: EndpointStyle::Triangle,
            font_family: FontChoice::DEFAULT,
        }
    }

    pub fn default_internal_link() -> Self {
        Self {
            color: [0.0, 0.0, 1.0, 1.0], // Pure hyperlink blue (#0000FF)
            stroke_width: 1.0,
            opacity: 1.0,
            fill_enabled: false,
            fill_color: [0.0, 0.0, 1.0, 1.0],
            font_size: 12.0,
            line_height: DEFAULT_TEXT_LINE_HEIGHT,
            paragraph_spacing: DEFAULT_TEXT_PARAGRAPH_SPACING,
            corner_radius: 0.0,
            stroke_pattern: StrokePattern::Solid,
            dash_scale: 1.0,
            rect_border: RectBorderStyle::Normal,
            start_cap: EndpointStyle::None,
            end_cap: EndpointStyle::Triangle,
            font_family: FontChoice::DEFAULT,
        }
    }
}

/// Illustrator / VectorCraft text object kind:
/// - [`TextKind::Point`]: placed by a click; grows freely horizontally & vertically.
/// - [`TextKind::Area`]: dragged out as a box; wraps text within the frame and
///   reflows live when its 8 bounding-box handles are resized.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum TextKind {
    #[default]
    Point,
    Area {
        /// Opposite corner of the text frame in unrotated page-normalized space.
        end: NormPoint,
    },
}

/// Text markup visual style for line-aligned PDF text selections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TextMarkupKind {
    #[default]
    Highlight,
    Underline,
    Squiggly,
    Strikeout,
    /// Lossless PDF text recoloring via Screen optical blending (white paper
    /// stays transparent while dark glyphs take on the chosen color).
    TextColor,
}

/// Geometry of a single vector annotation stored in unrotated page-normalized space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    /// Axis-aligned rectangle defined by two opposite corners (`a`, `b`).
    Rect { a: NormPoint, b: NormPoint },
    /// Axis-aligned ellipse inscribed in the box defined by (`a`, `b`).
    Ellipse { a: NormPoint, b: NormPoint },
    /// Straight or anchor-curved line segment from `start` to `end`.
    Line {
        start: NormPoint,
        end: NormPoint,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        control_points: Vec<NormPoint>,
    },
    /// Directional straight or anchor-curved arrow from `start` to `end`.
    Arrow {
        start: NormPoint,
        end: NormPoint,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        control_points: Vec<NormPoint>,
    },
    /// Multi-segment polyline or closed polygon (`closed = true` enables interior fill).
    Polygon {
        points: Vec<NormPoint>,
        #[serde(default)]
        closed: bool,
    },
    /// Multi-point smooth Centripetal Catmull-Rom open or closed curve.
    Curve {
        points: Vec<NormPoint>,
        #[serde(default)]
        closed: bool,
    },
    /// Line-aligned PDF text markup quads `(a, b)` in unrotated normalized space.
    Highlight {
        quads: Vec<(NormPoint, NormPoint)>,
        #[serde(default)]
        kind: TextMarkupKind,
    },
    /// Smooth freehand pen stroke; second tuple element reserves stylus pressure (`0.5` default).
    Freehand { points: Vec<(NormPoint, f32)> },
    /// Point Type or Area Type text annotation anchored at `anchor`.
    Text {
        anchor: NormPoint,
        #[serde(default)]
        kind: TextKind,
        content: String,
    },
    /// Apple/Linear-style modern speech bubble with concave beak and inline pills.
    Bubble {
        /// Top-left corner of the bubble card in unrotated page-normalized space.
        anchor: NormPoint,
        /// `Point` = auto-fit capsule/card; `Area { end }` = fixed-width wrapping card.
        #[serde(default)]
        kind: TextKind,
        /// Edge and normalized offset (`0.0..=1.0`) of the concave pointer beak.
        #[serde(default)]
        tail: BubbleTail,
        content: String,
    },
    /// Embedded raster image annotation bounded by opposite corners (`a`, `b`).
    Image {
        a: NormPoint,
        b: NormPoint,
        width: u32,
        height: u32,
        png: super::image_store::ImageBytes,
    },
    /// Word-style margin callout note: highlighted source text `quads` linked by a live
    /// leader curve to a draggable, resizable comment card (`box_a..box_b`).
    MarginNote {
        quads: Vec<(NormPoint, NormPoint)>,
        box_a: NormPoint,
        box_b: NormPoint,
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        control_points: Vec<NormPoint>,
        #[serde(default)]
        highlight_side: AnchorSide,
        #[serde(default)]
        box_side: AnchorSide,
    },
    /// Adobe Acrobat-style compact sticky note: softly highlights source `quads`
    /// and places a draggable note icon at `anchor` without widening the page.
    StickyNote {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        quads: Vec<(NormPoint, NormPoint)>,
        anchor: NormPoint,
        content: String,
    },
    /// In-document text hyperlink: tints and underlines source `quads` in link blue
    /// and smoothly jumps to `(target_source, target_top_norm)` on click.
    InternalLink {
        quads: Vec<(NormPoint, NormPoint)>,
        target_source: PageSourceId,
        target_top_norm: f32,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        target_label: String,
    },
}

/// Computes the screen-space icon rectangle for a collapsed [`Shape::StickyNote`] badge
/// centered around `anchor` (10.5pt × 10.5pt at 72 DPI, compact enough to sit cleanly
/// in inter-line whitespace without obscuring body text).
pub fn sticky_note_badge_rect(anchor: NormPoint, tf: PaperFrame) -> iced::Rectangle {
    let center = tf.norm_to_screen(anchor);
    let side = tf.stroke_px(10.5).max(8.5);
    iced::Rectangle::new(
        iced::Point::new(center.x - side * 0.5, center.y - side * 0.5),
        Size::new(side, side),
    )
}

/// Attachment side for a [`Shape::MarginNote`] leader line endpoint on either
/// its highlighted source region or its comment card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AnchorSide {
    #[default]
    Auto,
    Left,
    Right,
    Top,
    Bottom,
}

impl AnchorSide {
    pub const ALL_EXPLICIT: [Self; 4] = [Self::Left, Self::Right, Self::Top, Self::Bottom];

    pub fn outward_dir(self) -> (f32, f32) {
        match self {
            Self::Left => (-1.0, 0.0),
            Self::Right | Self::Auto => (1.0, 0.0),
            Self::Top => (0.0, -1.0),
            Self::Bottom => (0.0, 1.0),
        }
    }

    pub fn rotated_cw(self, turns: u8) -> Self {
        let mut s = self;
        for _ in 0..(turns % 4) {
            s = match s {
                Self::Auto => Self::Auto,
                Self::Top => Self::Right,
                Self::Right => Self::Bottom,
                Self::Bottom => Self::Left,
                Self::Left => Self::Top,
            };
        }
        s
    }
}

/// Complete resolved screen-space geometry for a [`Shape::MarginNote`] leader.
#[derive(Debug, Clone)]
pub struct MarginLeaderGeometry {
    pub highlight_bounds: iced::Rectangle,
    pub start: iced::Point,
    pub end: iced::Point,
    pub start_dir: (f32, f32),
    pub end_dir: (f32, f32),
    pub control_points: Vec<iced::Point>,
}

impl MarginLeaderGeometry {
    /// Full `[start, ..control_points, end]` screen-space polyline anchor list.
    pub fn anchors(&self) -> Vec<iced::Point> {
        let mut pts = Vec::with_capacity(self.control_points.len() + 2);
        pts.push(self.start);
        pts.extend(self.control_points.iter().copied());
        pts.push(self.end);
        pts
    }

    /// Cubic Bezier control points `(c1, c2)` used when `control_points` is empty.
    pub fn auto_bezier_handles(&self) -> (iced::Point, iced::Point) {
        let dist = self.start.distance(self.end).max(18.0);
        let handle = (dist * 0.36).clamp(18.0, 84.0);
        let c1 = iced::Point::new(
            self.start.x + self.start_dir.0 * handle,
            self.start.y + self.start_dir.1 * handle,
        );
        let c2 = iced::Point::new(
            self.end.x + self.end_dir.0 * handle,
            self.end.y + self.end_dir.1 * handle,
        );
        (c1, c2)
    }

    /// Midpoints of each leader segment for rendering & hit-testing `+` insert handles.
    pub fn segment_midpoints(&self) -> Vec<iced::Point> {
        if self.control_points.is_empty() {
            let (c1, c2) = self.auto_bezier_handles();
            vec![iced::Point::new(
                (self.start.x + 3.0 * c1.x + 3.0 * c2.x + self.end.x) * 0.125,
                (self.start.y + 3.0 * c1.y + 3.0 * c2.y + self.end.y) * 0.125,
            )]
        } else {
            let pts = self.anchors();
            super::paths::catmull_rom_segment_midpoints(&pts, false)
        }
    }
}

/// Returns the midpoint of the requested side of `rect`.
pub fn anchor_point_on_rect(rect: iced::Rectangle, side: AnchorSide) -> iced::Point {
    match side {
        AnchorSide::Left => iced::Point::new(rect.x, rect.y + rect.height * 0.5),
        AnchorSide::Right | AnchorSide::Auto => {
            iced::Point::new(rect.x + rect.width, rect.y + rect.height * 0.5)
        }
        AnchorSide::Top => iced::Point::new(rect.x + rect.width * 0.5, rect.y),
        AnchorSide::Bottom => iced::Point::new(rect.x + rect.width * 0.5, rect.y + rect.height),
    }
}

/// Finds the nearest explicit edge (`Left` / `Right` / `Top` / `Bottom`) of `rect` to `point`.
pub fn nearest_anchor_side(rect: iced::Rectangle, point: iced::Point) -> AnchorSide {
    AnchorSide::ALL_EXPLICIT
        .into_iter()
        .min_by(|&a, &b| {
            let da = anchor_point_on_rect(rect, a).distance(point);
            let db = anchor_point_on_rect(rect, b).distance(point);
            da.total_cmp(&db)
        })
        .unwrap_or(AnchorSide::Right)
}

/// Returns the screen-space `(start_bar_top, start_bar_bottom, end_bar_top, end_bar_bottom)`
/// for dragging the leading and trailing edges of a [`Shape::MarginNote`]'s highlighted quads.
pub fn margin_note_highlight_handles(
    quads: &[(NormPoint, NormPoint)],
    tf: PaperFrame,
) -> Option<(iced::Point, iced::Point, iced::Point, iced::Point)> {
    let &(first_a, first_b) = quads.first()?;
    let &(last_a, last_b) = quads.last()?;
    let unit_px = tf.stroke_px(1.0);
    let (first_r, _) = super::paths::highlight_quad_screen(first_a, first_b, tf, unit_px);
    let (last_r, _) = super::paths::highlight_quad_screen(last_a, last_b, tf, unit_px);
    Some((
        iced::Point::new(first_r.x, first_r.y),
        iced::Point::new(first_r.x, first_r.y + first_r.height),
        iced::Point::new(last_r.x + last_r.width, last_r.y),
        iced::Point::new(last_r.x + last_r.width, last_r.y + last_r.height),
    ))
}

/// Shared visual layout metrics for a [`Shape::MarginNote`] card.
#[derive(Debug, Clone, Copy)]
pub struct MarginNoteMetrics {
    pub font_px: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub accent_bar: f32,
    pub radius: f32,
    pub line_height: f32,
}

impl MarginNoteMetrics {
    pub fn for_font(font_px: f32) -> Self {
        let font_px = font_px.max(6.0);
        Self {
            font_px,
            pad_x: (font_px * 0.65).clamp(6.0, 14.0),
            pad_y: (font_px * 0.50).clamp(5.0, 11.0),
            accent_bar: (font_px * 0.28).clamp(2.5, 4.5),
            radius: (font_px * 0.45).clamp(4.0, 9.0),
            line_height: 1.4,
        }
    }
}

/// Computes the screen-space `(card_rect, text_rect, metrics)` for a [`Shape::MarginNote`].
/// Shared between `model.rs`, `render.rs`, `rasterize.rs`, and the inline IME editor.
pub fn margin_note_card_layout(
    box_a: NormPoint,
    box_b: NormPoint,
    content: &str,
    style: AnnotationStyle,
    tf: PaperFrame,
) -> (iced::Rectangle, iced::Rectangle, MarginNoteMetrics) {
    margin_note_card_layout_inner(box_a, box_b, content, style, tf, false)
}

/// Computes `(card_rect, text_rect, metrics)` while inline-editing raw Markdown/LaTeX
/// source inside a [`Shape::MarginNote`], guaranteeing the card expands to fit the
/// full raw source height without clipping.
pub fn margin_note_card_layout_for_edit(
    box_a: NormPoint,
    box_b: NormPoint,
    content: &str,
    style: AnnotationStyle,
    tf: PaperFrame,
) -> (iced::Rectangle, iced::Rectangle, MarginNoteMetrics) {
    margin_note_card_layout_inner(box_a, box_b, content, style, tf, true)
}

fn margin_note_card_layout_inner(
    box_a: NormPoint,
    box_b: NormPoint,
    content: &str,
    style: AnnotationStyle,
    tf: PaperFrame,
    plain_source: bool,
) -> (iced::Rectangle, iced::Rectangle, MarginNoteMetrics) {
    let font_px = tf.stroke_px(style.font_size).max(6.0);
    let m = MarginNoteMetrics::for_font(font_px);
    let p0 = tf.norm_to_screen(box_a);
    let p1 = tf.norm_to_screen(box_b);
    let tl = iced::Point::new(p0.x.min(p1.x), p0.y.min(p1.y));
    let min_w = m.font_px * 5.0 + m.pad_x * 2.0 + m.accent_bar;
    let card_w = (p1.x - p0.x).abs().max(min_w);
    let inner_w = (card_w - m.pad_x * 2.0 - m.accent_bar).max(m.font_px * 3.0);
    let measured = if plain_source {
        let plain = measure_plain_text_px_with_font(
            content,
            m.font_px,
            inner_w,
            1.4,
            1.4,
            style.font_family,
        );
        let rich = measure_text_px_with_font(
            content,
            m.font_px,
            inner_w,
            m.line_height,
            style.paragraph_spacing,
            style.font_family,
        );
        Size::new(plain.width.max(rich.width), plain.height.max(rich.height))
    } else {
        measure_text_px_with_font(
            content,
            m.font_px,
            inner_w,
            m.line_height,
            style.paragraph_spacing,
            style.font_family,
        )
    };
    let min_h = (m.font_px * m.line_height * 2.0) + m.pad_y * 2.0;
    let card_h = (p1.y - p0.y)
        .abs()
        .max(measured.height + m.pad_y * 2.0)
        .max(min_h);
    let card = iced::Rectangle::new(tl, Size::new(card_w, card_h));
    let text_rect = iced::Rectangle::new(
        iced::Point::new(card.x + m.accent_bar + m.pad_x, card.y + m.pad_y),
        Size::new(
            inner_w,
            (card.height - m.pad_y * 2.0).max(m.font_px * m.line_height),
        ),
    );
    (card, text_rect, m)
}

/// Computes the full leader geometry (4-way anchor sides + optional curve control points)
/// linking highlighted source text `quads` to the margin note `card` in screen space.
pub fn margin_note_leader_geometry(
    quads: &[(NormPoint, NormPoint)],
    card: iced::Rectangle,
    control_points: &[NormPoint],
    highlight_side: AnchorSide,
    box_side: AnchorSide,
    tf: PaperFrame,
) -> Option<MarginLeaderGeometry> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut first_rect: Option<iced::Rectangle> = None;
    for &(a, b) in quads {
        let p0 = tf.norm_to_screen(a);
        let p1 = tf.norm_to_screen(b);
        let r = iced::Rectangle::new(
            iced::Point::new(p0.x.min(p1.x), p0.y.min(p1.y)),
            Size::new((p1.x - p0.x).abs(), (p1.y - p0.y).abs()),
        );
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
        max_x = max_x.max(r.x + r.width);
        max_y = max_y.max(r.y + r.height);
        if first_rect.is_none() {
            first_rect = Some(r);
        }
    }
    let first = first_rect?;
    let highlight_bounds = iced::Rectangle::new(
        iced::Point::new(min_x, min_y),
        Size::new((max_x - min_x).max(1.0), (max_y - min_y).max(1.0)),
    );
    let card_on_right = card.center_x() >= highlight_bounds.center_x();
    let attach_y = (card.y + 14.0).clamp(card.y + card.height * 0.20, card.y + card.height * 0.80);

    let (start, start_dir) = match highlight_side {
        AnchorSide::Auto => {
            if card_on_right {
                (
                    iced::Point::new(first.x + first.width, first.center_y()),
                    (1.0, 0.0),
                )
            } else {
                (iced::Point::new(first.x, first.center_y()), (-1.0, 0.0))
            }
        }
        explicit => (
            anchor_point_on_rect(highlight_bounds, explicit),
            explicit.outward_dir(),
        ),
    };

    let (end, end_dir) = match box_side {
        AnchorSide::Auto => {
            if card_on_right {
                (iced::Point::new(card.x, attach_y), (-1.0, 0.0))
            } else {
                (iced::Point::new(card.x + card.width, attach_y), (1.0, 0.0))
            }
        }
        explicit => (anchor_point_on_rect(card, explicit), explicit.outward_dir()),
    };

    let control_pts = control_points
        .iter()
        .map(|p| tf.norm_to_screen(*p))
        .collect();

    Some(MarginLeaderGeometry {
        highlight_bounds,
        start,
        end,
        start_dir,
        end_dir,
        control_points: control_pts,
    })
}

/// Computes the default cubic Bezier leader curve `(start, c1, c2, end)` linking highlighted
/// source text `quads` to the margin note `card` in screen space.
#[allow(dead_code)]
pub fn margin_note_leader(
    quads: &[(NormPoint, NormPoint)],
    card: iced::Rectangle,
    tf: PaperFrame,
) -> Option<(iced::Point, iced::Point, iced::Point, iced::Point)> {
    let g = margin_note_leader_geometry(quads, card, &[], AnchorSide::Auto, AnchorSide::Auto, tf)?;
    let (c1, c2) = g.auto_bezier_handles();
    Some((g.start, c1, c2, g.end))
}

/// Positioned paragraph slice produced by [`layout_text_paragraphs`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionedParagraph<'a> {
    pub text: &'a str,
    pub y_offset: f32,
}

/// Splits `content` into `\n`-delimited paragraphs and lays them out with
/// `line_height` (default `1.5` = 150%) within wrapped lines and
/// `paragraph_spacing` (default `2.5` = 250%) baseline-to-baseline across paragraphs.
#[allow(dead_code)]
pub fn layout_text_paragraphs<'a>(
    content: &'a str,
    font_px: f32,
    max_width: f32,
    line_height: f32,
    paragraph_spacing: f32,
) -> (Vec<PositionedParagraph<'a>>, Size) {
    layout_text_paragraphs_with_font(
        content,
        font_px,
        max_width,
        line_height,
        paragraph_spacing,
        FontChoice::DEFAULT,
    )
}

pub fn layout_text_paragraphs_with_font<'a>(
    content: &'a str,
    font_px: f32,
    max_width: f32,
    line_height: f32,
    paragraph_spacing: f32,
    font_family: FontChoice,
) -> (Vec<PositionedParagraph<'a>>, Size) {
    let font_px = font_px.max(1.0);
    let line_h = line_height.max(1.0);
    let key = TextLayoutKey {
        content: content.to_owned(),
        font_family,
        font_q: (font_px * 32.0).round() as i32,
        max_w_q: max_width
            .is_finite()
            .then(|| (max_width * 16.0).round() as i32),
        line_h_q: (line_h * 100.0).round() as i32,
        para_q: (paragraph_spacing * 100.0).round() as i32,
    };

    let cached = if let Ok(mut cache) = TEXT_LAYOUT_CACHE.lock()
        && let Some(hit) = cache.get(&key)
    {
        hit.clone()
    } else {
        let line_px = font_px * line_h;
        let para_extra = (paragraph_spacing - line_h).max(0.0) * font_px;
        let resolved_font = font_family.to_iced_font();

        let mut spans = Vec::new();
        let mut y = 0.0_f32;
        let mut max_w = 0.0_f32;

        if content.is_empty() {
            spans.push((0, 0, 0.0));
            y = line_px;
        } else {
            let bytes = content.as_bytes();
            let mut seg_start = 0usize;
            let mut parts_ranges = Vec::new();
            for (i, &b) in bytes.iter().enumerate() {
                if b == b'\n' {
                    parts_ranges.push((seg_start, i));
                    seg_start = i + 1;
                }
            }
            parts_ranges.push((seg_start, content.len()));
            let last_idx = parts_ranges.len().saturating_sub(1);

            for (idx, (s, e)) in parts_ranges.into_iter().enumerate() {
                let part = &content[s..e];
                spans.push((s, e, y));
                let para_size = if part.is_empty() {
                    Size::new(0.0, line_px)
                } else {
                    let paragraph = Paragraph::with_text(iced_text::Text {
                        content: part,
                        bounds: Size::new(max_width.max(font_px), f32::INFINITY),
                        size: font_px.into(),
                        line_height: iced_text::LineHeight::Relative(line_h),
                        font: resolved_font,
                        align_x: iced_text::Alignment::Default,
                        align_y: iced::alignment::Vertical::Top,
                        shaping: iced_text::Shaping::Advanced,
                        wrapping: if max_width.is_finite() {
                            iced_text::Wrapping::WordOrGlyph
                        } else {
                            iced_text::Wrapping::None
                        },
                    });
                    let sz = paragraph.min_bounds();
                    Size::new(sz.width, sz.height.max(line_px))
                };
                max_w = max_w.max(para_size.width);
                y += para_size.height;
                if idx < last_idx {
                    y += para_extra;
                }
            }
        }

        let built = Arc::new(CachedTextLayout {
            spans,
            total: Size::new(max_w.max(font_px), y.max(line_px)),
        });
        if let Ok(mut cache) = TEXT_LAYOUT_CACHE.lock() {
            cache.put(key, built.clone());
        }
        built
    };

    let paragraphs = cached
        .spans
        .iter()
        .map(|&(s, e, y_offset)| PositionedParagraph {
            text: &content[s..e],
            y_offset,
        })
        .collect();
    (paragraphs, cached.total)
}

/// Measures rendered text size in logical pixels using the exact platform font,
/// wrapping, line spacing, and paragraph spacing rules used by `render.rs`.
#[allow(dead_code)]
pub fn measure_text_px(
    content: &str,
    font_px: f32,
    max_width: f32,
    line_height: f32,
    paragraph_spacing: f32,
) -> Size {
    measure_text_px_with_font(
        content,
        font_px,
        max_width,
        line_height,
        paragraph_spacing,
        FontChoice::DEFAULT,
    )
}

/// Measures raw plain-text source dimensions without Markdown/LaTeX folding.
/// Always used by inline `text_editor` overlays so raw formulas and Markdown
/// syntax never clip while being edited.
pub fn measure_plain_text_px_with_font(
    content: &str,
    font_px: f32,
    max_width: f32,
    line_height: f32,
    paragraph_spacing: f32,
    font_family: FontChoice,
) -> Size {
    layout_text_paragraphs_with_font(
        content,
        font_px,
        max_width,
        line_height,
        paragraph_spacing,
        font_family,
    )
    .1
}

pub fn measure_text_px_with_font(
    content: &str,
    font_px: f32,
    max_width: f32,
    line_height: f32,
    paragraph_spacing: f32,
    font_family: FontChoice,
) -> Size {
    if super::rich_text::has_rich_syntax(content) {
        return super::rich_text::layout_rich_text_cached(
            content,
            super::rich_text::RichLayoutOptions {
                font_px,
                max_width,
                line_height,
                paragraph_spacing,
                font_family,
                allow_bubble_pills: false,
            },
        )
        .size;
    }
    layout_text_paragraphs_with_font(
        content,
        font_px,
        max_width,
        line_height,
        paragraph_spacing,
        font_family,
    )
    .1
}

/// A single committed or preview annotation on a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: AnnotationId,
    pub shape: Shape,
    pub style: AnnotationStyle,
    /// Clockwise rotation in radians around the annotation's visual bounding-box center.
    #[serde(default)]
    pub rotation: f32,
}

impl Annotation {
    /// Whether this annotation supports interactive corner rotation (Figma-style).
    pub fn supports_rotation(&self) -> bool {
        !matches!(
            self.shape,
            Shape::Line { .. }
                | Shape::Arrow { .. }
                | Shape::Highlight { .. }
                | Shape::MarginNote { .. }
                | Shape::StickyNote { .. }
                | Shape::InternalLink { .. }
        )
    }

    /// Axis-aligned bounding box in visual page space that encloses this
    /// annotation after applying [`Self::rotation`] around its unrotated center.
    pub fn rotated_visual_bounds(&self, tf: PaperFrame, page_points: Size) -> VisRect {
        let local = self.visual_bounds(tf, page_points);
        if self.rotation.abs() <= 1e-5 || !self.supports_rotation() {
            return local;
        }
        let center = local.center();
        let corners = [
            super::geometry::rotate_vis(VisPoint::new(local.x0, local.y0), center, self.rotation),
            super::geometry::rotate_vis(VisPoint::new(local.x1, local.y0), center, self.rotation),
            super::geometry::rotate_vis(VisPoint::new(local.x1, local.y1), center, self.rotation),
            super::geometry::rotate_vis(VisPoint::new(local.x0, local.y1), center, self.rotation),
        ];
        let mut r = VisRect::new(corners[0].x, corners[0].y, corners[0].x, corners[0].y);
        for c in &corners[1..] {
            r.x0 = r.x0.min(c.x);
            r.y0 = r.y0.min(c.y);
            r.x1 = r.x1.max(c.x);
            r.y1 = r.y1.max(c.y);
        }
        r
    }
    pub fn tool_id(&self) -> ToolId {
        match &self.shape {
            Shape::Rect { .. } => ToolId::Rect,
            Shape::Ellipse { .. } => ToolId::Ellipse,
            Shape::Line { .. } => ToolId::Line,
            Shape::Arrow { .. } => ToolId::Arrow,
            Shape::Polygon { .. } => ToolId::Polygon,
            Shape::Curve { .. } => ToolId::Curve,
            Shape::Highlight { .. } => ToolId::Highlight,
            Shape::Freehand { .. } => ToolId::Freehand,
            Shape::Text { .. } => ToolId::Text,
            Shape::Bubble { .. } => ToolId::Bubble,
            Shape::MarginNote { .. } => ToolId::Bubble,
            Shape::StickyNote { .. } => ToolId::Bubble,
            Shape::InternalLink { .. } => ToolId::Highlight,
            Shape::Image { .. } => ToolId::Select,
        }
    }

    /// Bounding box in visual page space (`[0, aspect] x [0, 1]`).
    pub fn visual_bounds(&self, tf: PaperFrame, page_points: Size) -> VisRect {
        let _ = page_points;
        match &self.shape {
            Shape::Rect { a, b } | Shape::Ellipse { a, b } | Shape::Image { a, b, .. } => {
                VisRect::from_points(tf.norm_to_vis(*a), tf.norm_to_vis(*b))
            }
            Shape::Line {
                start,
                end,
                control_points,
            }
            | Shape::Arrow {
                start,
                end,
                control_points,
            } => {
                let first = tf.norm_to_vis(*start);
                let mut r = VisRect::new(first.x, first.y, first.x, first.y);
                for pt in control_points
                    .iter()
                    .chain(std::iter::once(end))
                    .map(|p| tf.norm_to_vis(*p))
                {
                    r.x0 = r.x0.min(pt.x);
                    r.y0 = r.y0.min(pt.y);
                    r.x1 = r.x1.max(pt.x);
                    r.y1 = r.y1.max(pt.y);
                }
                r
            }
            Shape::Highlight { quads, .. } => {
                let mut iter = quads
                    .iter()
                    .flat_map(|(a, b)| [tf.norm_to_vis(*a), tf.norm_to_vis(*b)]);
                let Some(first) = iter.next() else {
                    return VisRect::default();
                };
                let mut r = VisRect::new(first.x, first.y, first.x, first.y);
                for pt in iter {
                    r.x0 = r.x0.min(pt.x);
                    r.y0 = r.y0.min(pt.y);
                    r.x1 = r.x1.max(pt.x);
                    r.y1 = r.y1.max(pt.y);
                }
                r
            }
            Shape::Freehand { points } => {
                let mut iter = points.iter().map(|(p, _)| tf.norm_to_vis(*p));
                let Some(first) = iter.next() else {
                    return VisRect::default();
                };
                let mut r = VisRect::new(first.x, first.y, first.x, first.y);
                for pt in iter {
                    r.x0 = r.x0.min(pt.x);
                    r.y0 = r.y0.min(pt.y);
                    r.x1 = r.x1.max(pt.x);
                    r.y1 = r.y1.max(pt.y);
                }
                r
            }
            Shape::Polygon { points, .. } | Shape::Curve { points, .. } => {
                let mut iter = points.iter().map(|p| tf.norm_to_vis(*p));
                let Some(first) = iter.next() else {
                    return VisRect::default();
                };
                let mut r = VisRect::new(first.x, first.y, first.x, first.y);
                for pt in iter {
                    r.x0 = r.x0.min(pt.x);
                    r.y0 = r.y0.min(pt.y);
                    r.x1 = r.x1.max(pt.x);
                    r.y1 = r.y1.max(pt.y);
                }
                r
            }
            Shape::Text {
                anchor,
                kind,
                content,
            } => match *kind {
                TextKind::Area { end } => {
                    let raw = VisRect::from_points(tf.norm_to_vis(*anchor), tf.norm_to_vis(end));
                    let font_px = tf.stroke_px(self.style.font_size).max(1.0);
                    let w_px = (raw.width() * tf.px_per_unit()).max(font_px);
                    let measured = measure_text_px_with_font(
                        content,
                        font_px,
                        w_px,
                        self.style.line_height,
                        self.style.paragraph_spacing,
                        self.style.font_family,
                    );
                    let eff_h = raw.height().max(tf.px_to_vis(measured.height));
                    VisRect::new(raw.x0, raw.y0, raw.x1, raw.y0 + eff_h)
                }
                TextKind::Point => {
                    let tl = tf.norm_to_vis(*anchor);
                    let font_px = tf.stroke_px(self.style.font_size);
                    let measured = measure_text_px_with_font(
                        content,
                        font_px,
                        f32::INFINITY,
                        self.style.line_height,
                        self.style.paragraph_spacing,
                        self.style.font_family,
                    );
                    VisRect::new(
                        tl.x,
                        tl.y,
                        tl.x + tf.px_to_vis(measured.width),
                        tl.y + tf.px_to_vis(measured.height),
                    )
                }
            },
            Shape::Bubble {
                anchor,
                kind,
                content,
                ..
            } => {
                let font_px = tf.stroke_px(self.style.font_size).max(1.0);
                match *kind {
                    TextKind::Point => {
                        let tl = tf.norm_to_vis(*anchor);
                        let layout = layout_bubble_with_font(
                            content,
                            font_px,
                            None,
                            0.0,
                            self.style.font_family,
                        );
                        VisRect::new(
                            tl.x,
                            tl.y,
                            tl.x + tf.px_to_vis(layout.body_size.width),
                            tl.y + tf.px_to_vis(layout.body_size.height),
                        )
                    }
                    TextKind::Area { end } => {
                        let raw =
                            VisRect::from_points(tf.norm_to_vis(*anchor), tf.norm_to_vis(end));
                        let w_px = raw.width() * tf.px_per_unit();
                        let h_px = raw.height() * tf.px_per_unit();
                        let layout = layout_bubble_with_font(
                            content,
                            font_px,
                            Some(w_px),
                            h_px,
                            self.style.font_family,
                        );
                        VisRect::new(
                            raw.x0,
                            raw.y0,
                            raw.x0 + tf.px_to_vis(layout.body_size.width),
                            raw.y0 + tf.px_to_vis(layout.body_size.height),
                        )
                    }
                }
            }
            Shape::MarginNote {
                box_a,
                box_b,
                content,
                ..
            } => {
                let (card, _, _) = margin_note_card_layout(*box_a, *box_b, content, self.style, tf);
                let tl = tf.screen_to_vis(card.position());
                let br =
                    tf.screen_to_vis(iced::Point::new(card.x + card.width, card.y + card.height));
                VisRect::from_points(tl, br)
            }
            Shape::StickyNote { anchor, .. } => {
                let badge = sticky_note_badge_rect(*anchor, tf);
                let tl = tf.screen_to_vis(badge.position());
                let br = tf.screen_to_vis(iced::Point::new(
                    badge.x + badge.width,
                    badge.y + badge.height,
                ));
                VisRect::from_points(tl, br)
            }
            Shape::InternalLink { quads, .. } => {
                let mut iter = quads
                    .iter()
                    .flat_map(|(a, b)| [tf.norm_to_vis(*a), tf.norm_to_vis(*b)]);
                let Some(first) = iter.next() else {
                    return VisRect::default();
                };
                let mut r = VisRect::new(first.x, first.y, first.x, first.y);
                for pt in iter {
                    r.x0 = r.x0.min(pt.x);
                    r.y0 = r.y0.min(pt.y);
                    r.x1 = r.x1.max(pt.x);
                    r.y1 = r.y1.max(pt.y);
                }
                r
            }
        }
    }

    /// Returns a translated copy shifted by `(dx, dy)` in visual page space.
    pub fn translated(&self, tf: PaperFrame, dx: f32, dy: f32) -> Self {
        self.map_norm_points(|norm| {
            let v = tf.norm_to_vis(norm);
            tf.vis_to_norm(VisPoint::new(v.x + dx, v.y + dy))
        })
    }

    /// Re-projects this annotation from `src` onto `dst` after shifting by
    /// `(screen_dx, screen_dy)` in viewport-local logical pixels.
    /// Keeps exact visual size, pointer lock, and screen orientation even across
    /// pages with different dimensions, crops, or rotations.
    pub fn moved_across_views(
        &self,
        src: PageView,
        dst: PageView,
        screen_dx: f32,
        screen_dy: f32,
    ) -> Self {
        if !self.supports_rotation() {
            return self.map_norm_points(|norm| {
                let p = src.paper_norm_to_screen(norm);
                let moved = iced::Point::new(p.x + screen_dx, p.y + screen_dy);
                dst.screen_to_paper_norm(moved)
            });
        }

        let src_paper = src.paper_frame();
        let dst_paper = dst.paper_frame();
        let local = self.visual_bounds(src_paper, src_paper.page_points);
        let old_center_screen = src.paper_vis_to_screen(local.center());
        let new_center_screen = iced::Point::new(
            old_center_screen.x + screen_dx,
            old_center_screen.y + screen_dy,
        );
        let new_center_dst = dst.screen_to_paper_vis(new_center_screen);

        let w_px = local.width() * src_paper.px_per_unit();
        let h_px = local.height() * src_paper.px_per_unit();
        let w_dst = dst_paper.px_to_vis(w_px);
        let h_dst = dst_paper.px_to_vis(h_px);

        let a_new = dst_paper.vis_to_norm(VisPoint::new(
            new_center_dst.x - w_dst * 0.5,
            new_center_dst.y - h_dst * 0.5,
        ));
        let b_new = dst_paper.vis_to_norm(VisPoint::new(
            new_center_dst.x + w_dst * 0.5,
            new_center_dst.y + h_dst * 0.5,
        ));
        let delta_turns = ((src.rotation as i8) - (dst.rotation as i8)).rem_euclid(4);
        let new_rotation = super::geometry::wrap_radians(
            self.rotation + (delta_turns as f32) * std::f32::consts::FRAC_PI_2,
        );

        let shape = match &self.shape {
            Shape::Rect { .. } => Shape::Rect { a: a_new, b: b_new },
            Shape::Ellipse { .. } => Shape::Ellipse { a: a_new, b: b_new },
            Shape::Image {
                width, height, png, ..
            } => Shape::Image {
                a: a_new,
                b: b_new,
                width: *width,
                height: *height,
                png: png.clone(),
            },
            Shape::Text { kind, content, .. } => match *kind {
                TextKind::Point => Shape::Text {
                    anchor: a_new,
                    kind: TextKind::Point,
                    content: content.clone(),
                },
                TextKind::Area { .. } => Shape::Text {
                    anchor: a_new,
                    kind: TextKind::Area { end: b_new },
                    content: content.clone(),
                },
            },
            Shape::Bubble {
                kind,
                tail,
                content,
                ..
            } => match *kind {
                TextKind::Point => Shape::Bubble {
                    anchor: a_new,
                    kind: TextKind::Point,
                    tail: *tail,
                    content: content.clone(),
                },
                TextKind::Area { .. } => Shape::Bubble {
                    anchor: a_new,
                    kind: TextKind::Area { end: b_new },
                    tail: *tail,
                    content: content.clone(),
                },
            },
            Shape::Freehand { points } => {
                let local_c = local.center();
                let src_unit = src_paper.px_per_unit();
                let moved_points = points
                    .iter()
                    .map(|(p, pr)| {
                        let v = src_paper.norm_to_vis(*p);
                        let ox = (v.x - local_c.x) * src_unit;
                        let oy = (v.y - local_c.y) * src_unit;
                        let next = dst_paper.vis_to_norm(VisPoint::new(
                            new_center_dst.x + dst_paper.px_to_vis(ox),
                            new_center_dst.y + dst_paper.px_to_vis(oy),
                        ));
                        (next, *pr)
                    })
                    .collect();
                Shape::Freehand {
                    points: moved_points,
                }
            }
            Shape::Polygon { points, closed } | Shape::Curve { points, closed } => {
                let local_c = local.center();
                let src_unit = src_paper.px_per_unit();
                let moved_points = points
                    .iter()
                    .map(|p| {
                        let v = src_paper.norm_to_vis(*p);
                        let ox = (v.x - local_c.x) * src_unit;
                        let oy = (v.y - local_c.y) * src_unit;
                        dst_paper.vis_to_norm(VisPoint::new(
                            new_center_dst.x + dst_paper.px_to_vis(ox),
                            new_center_dst.y + dst_paper.px_to_vis(oy),
                        ))
                    })
                    .collect();
                if matches!(self.shape, Shape::Polygon { .. }) {
                    Shape::Polygon {
                        points: moved_points,
                        closed: *closed,
                    }
                } else {
                    Shape::Curve {
                        points: moved_points,
                        closed: *closed,
                    }
                }
            }
            Shape::Line { .. }
            | Shape::Arrow { .. }
            | Shape::Highlight { .. }
            | Shape::MarginNote { .. }
            | Shape::StickyNote { .. }
            | Shape::InternalLink { .. } => unreachable!(),
        };

        Self {
            id: self.id,
            shape,
            style: self.style,
            rotation: new_rotation,
        }
    }

    /// Ensures at least a grabbable portion of this annotation stays inside the
    /// visible (cropped or expanded) page bounds so it can never be lost off-page.
    pub fn clamped_visible_on_page(&self, view: PageView) -> Self {
        let tf = view.paper_frame();
        let bounds = self.rotated_visual_bounds(tf, tf.page_points);
        let aspect = tf.aspect();
        let vis_x0 = view.crop.x0 * aspect;
        let vis_x1 = view.crop.x1 * aspect;
        let vis_y0 = view.crop.y0;
        let vis_y1 = view.crop.y1;
        let span_x = (vis_x1 - vis_x0).max(1e-4);
        let span_y = (vis_y1 - vis_y0).max(1e-4);

        let min_x = tf
            .px_to_vis(16.0)
            .min(bounds.width().max(tf.px_to_vis(8.0)) * 0.5)
            .min(span_x * 0.5);
        let min_y = tf
            .px_to_vis(16.0)
            .min(bounds.height().max(tf.px_to_vis(8.0)) * 0.5)
            .min(span_y * 0.5);

        let dx = if matches!(self.shape, Shape::MarginNote { .. }) {
            // Margin note cards are allowed to overflow horizontally so releasing
            // outside the page triggers on-demand page widening.
            0.0
        } else if bounds.x1 < vis_x0 + min_x {
            (vis_x0 + min_x) - bounds.x1
        } else if bounds.x0 > vis_x1 - min_x {
            (vis_x1 - min_x) - bounds.x0
        } else {
            0.0
        };
        let dy = if bounds.y1 < vis_y0 + min_y {
            (vis_y0 + min_y) - bounds.y1
        } else if bounds.y0 > vis_y1 - min_y {
            (vis_y1 - min_y) - bounds.y0
        } else {
            0.0
        };

        if dx.abs() < 1e-6 && dy.abs() < 1e-6 {
            self.clone()
        } else {
            self.translated(tf, dx, dy)
        }
    }

    fn map_norm_points(&self, map: impl Fn(NormPoint) -> NormPoint) -> Self {
        let shape = match &self.shape {
            Shape::Rect { a, b } => Shape::Rect {
                a: map(*a),
                b: map(*b),
            },
            Shape::Ellipse { a, b } => Shape::Ellipse {
                a: map(*a),
                b: map(*b),
            },
            Shape::Line {
                start,
                end,
                control_points,
            } => Shape::Line {
                start: map(*start),
                end: map(*end),
                control_points: control_points.iter().map(|p| map(*p)).collect(),
            },
            Shape::Arrow {
                start,
                end,
                control_points,
            } => Shape::Arrow {
                start: map(*start),
                end: map(*end),
                control_points: control_points.iter().map(|p| map(*p)).collect(),
            },
            Shape::Highlight { quads, kind } => Shape::Highlight {
                quads: quads.iter().map(|(a, b)| (map(*a), map(*b))).collect(),
                kind: *kind,
            },
            Shape::Freehand { points } => Shape::Freehand {
                points: points.iter().map(|(p, pr)| (map(*p), *pr)).collect(),
            },
            Shape::Polygon { points, closed } => Shape::Polygon {
                points: points.iter().map(|p| map(*p)).collect(),
                closed: *closed,
            },
            Shape::Curve { points, closed } => Shape::Curve {
                points: points.iter().map(|p| map(*p)).collect(),
                closed: *closed,
            },
            Shape::Text {
                anchor,
                kind,
                content,
            } => Shape::Text {
                anchor: map(*anchor),
                kind: match *kind {
                    TextKind::Point => TextKind::Point,
                    TextKind::Area { end } => TextKind::Area { end: map(end) },
                },
                content: content.clone(),
            },
            Shape::Bubble {
                anchor,
                kind,
                tail,
                content,
            } => Shape::Bubble {
                anchor: map(*anchor),
                kind: match *kind {
                    TextKind::Point => TextKind::Point,
                    TextKind::Area { end } => TextKind::Area { end: map(end) },
                },
                tail: *tail,
                content: content.clone(),
            },
            Shape::Image {
                a,
                b,
                width,
                height,
                png,
            } => Shape::Image {
                a: map(*a),
                b: map(*b),
                width: *width,
                height: *height,
                png: png.clone(),
            },
            // Interactive translation moves the comment card while source `quads`
            // stay anchored and manual leader control points remap elastically
            // along the chord between the highlight anchor and the moved card
            // (matching the natural behavior of an un-anchored leader line).
            Shape::MarginNote {
                quads,
                box_a,
                box_b,
                content,
                control_points,
                highlight_side,
                box_side,
            } => {
                let new_box_a = map(*box_a);
                let new_box_b = map(*box_b);
                let remapped_cps = remap_margin_note_control_points(
                    quads,
                    (*box_a, *box_b),
                    (new_box_a, new_box_b),
                    control_points,
                    *highlight_side,
                    *box_side,
                );
                Shape::MarginNote {
                    quads: quads.clone(),
                    box_a: new_box_a,
                    box_b: new_box_b,
                    content: content.clone(),
                    control_points: remapped_cps,
                    highlight_side: *highlight_side,
                    box_side: *box_side,
                }
            }
            Shape::StickyNote {
                quads,
                anchor,
                content,
            } => Shape::StickyNote {
                quads: quads.clone(),
                anchor: map(*anchor),
                content: content.clone(),
            },
            Shape::InternalLink {
                quads,
                target_source,
                target_top_norm,
                target_label,
            } => Shape::InternalLink {
                quads: quads.iter().map(|(a, b)| (map(*a), map(*b))).collect(),
                target_source: *target_source,
                target_top_norm: *target_top_norm,
                target_label: target_label.clone(),
            },
        };
        Self {
            id: self.id,
            shape,
            style: self.style,
            rotation: self.rotation,
        }
    }

    /// Returns a scaled copy transformed by `scale` in visual page space.
    /// For [`TextKind::Area`], this resizes the text frame so wrapped text
    /// reflows live without distorting `style.font_size` (exact VectorCraft rule).
    pub fn scaled(&self, tf: PaperFrame, scale: ScaleTransform) -> Self {
        let map_pt = |norm: NormPoint| tf.vis_to_norm(scale.apply(tf.norm_to_vis(norm)));
        let shape = match &self.shape {
            Shape::Rect { a, b } => Shape::Rect {
                a: map_pt(*a),
                b: map_pt(*b),
            },
            Shape::Ellipse { a, b } => Shape::Ellipse {
                a: map_pt(*a),
                b: map_pt(*b),
            },
            Shape::Line {
                start,
                end,
                control_points,
            } => Shape::Line {
                start: map_pt(*start),
                end: map_pt(*end),
                control_points: control_points.iter().map(|p| map_pt(*p)).collect(),
            },
            Shape::Arrow {
                start,
                end,
                control_points,
            } => Shape::Arrow {
                start: map_pt(*start),
                end: map_pt(*end),
                control_points: control_points.iter().map(|p| map_pt(*p)).collect(),
            },
            Shape::Highlight { quads, kind } => Shape::Highlight {
                quads: quads
                    .iter()
                    .map(|(a, b)| (map_pt(*a), map_pt(*b)))
                    .collect(),
                kind: *kind,
            },
            Shape::Freehand { points } => Shape::Freehand {
                points: points.iter().map(|(p, pr)| (map_pt(*p), *pr)).collect(),
            },
            Shape::Polygon { points, closed } => Shape::Polygon {
                points: points.iter().map(|p| map_pt(*p)).collect(),
                closed: *closed,
            },
            Shape::Curve { points, closed } => Shape::Curve {
                points: points.iter().map(|p| map_pt(*p)).collect(),
                closed: *closed,
            },
            Shape::Text {
                anchor,
                kind,
                content,
            } => match *kind {
                TextKind::Point => Shape::Text {
                    anchor: map_pt(*anchor),
                    kind: TextKind::Point,
                    content: content.clone(),
                },
                TextKind::Area { end } => {
                    let p0 = scale.apply(tf.norm_to_vis(*anchor));
                    let p1 = scale.apply(tf.norm_to_vis(end));
                    let r = VisRect::from_points(p0, p1);
                    Shape::Text {
                        anchor: tf.vis_to_norm(VisPoint::new(r.x0, r.y0)),
                        kind: TextKind::Area {
                            end: tf.vis_to_norm(VisPoint::new(r.x1, r.y1)),
                        },
                        content: content.clone(),
                    }
                }
            },
            Shape::Bubble {
                anchor,
                kind,
                tail,
                content,
            } => match *kind {
                TextKind::Point => Shape::Bubble {
                    anchor: map_pt(*anchor),
                    kind: TextKind::Point,
                    tail: *tail,
                    content: content.clone(),
                },
                TextKind::Area { end } => {
                    let p0 = scale.apply(tf.norm_to_vis(*anchor));
                    let p1 = scale.apply(tf.norm_to_vis(end));
                    let r = VisRect::from_points(p0, p1);
                    Shape::Bubble {
                        anchor: tf.vis_to_norm(VisPoint::new(r.x0, r.y0)),
                        kind: TextKind::Area {
                            end: tf.vis_to_norm(VisPoint::new(r.x1, r.y1)),
                        },
                        tail: *tail,
                        content: content.clone(),
                    }
                }
            },
            Shape::Image {
                a,
                b,
                width,
                height,
                png,
            } => Shape::Image {
                a: map_pt(*a),
                b: map_pt(*b),
                width: *width,
                height: *height,
                png: png.clone(),
            },
            // Resizing scales ONLY the comment card; source `quads` stay anchored!
            Shape::MarginNote {
                quads,
                box_a,
                box_b,
                content,
                control_points,
                highlight_side,
                box_side,
            } => {
                let p0 = scale.apply(tf.norm_to_vis(*box_a));
                let p1 = scale.apply(tf.norm_to_vis(*box_b));
                let r = VisRect::from_points(p0, p1);
                Shape::MarginNote {
                    quads: quads.clone(),
                    box_a: tf.vis_to_norm(VisPoint::new(r.x0, r.y0)),
                    box_b: tf.vis_to_norm(VisPoint::new(r.x1, r.y1)),
                    content: content.clone(),
                    control_points: control_points.clone(),
                    highlight_side: *highlight_side,
                    box_side: *box_side,
                }
            }
            Shape::StickyNote {
                quads,
                anchor,
                content,
            } => Shape::StickyNote {
                quads: quads.clone(),
                anchor: map_pt(*anchor),
                content: content.clone(),
            },
            Shape::InternalLink {
                quads,
                target_source,
                target_top_norm,
                target_label,
            } => Shape::InternalLink {
                quads: quads
                    .iter()
                    .map(|(a, b)| (map_pt(*a), map_pt(*b)))
                    .collect(),
                target_source: *target_source,
                target_top_norm: *target_top_norm,
                target_label: target_label.clone(),
            },
        };
        Self {
            id: self.id,
            shape,
            style: self.style,
            rotation: self.rotation,
        }
    }

    /// Returns a scaled copy transformed by `scale` in visual page space that
    /// also scales dimensional style properties (`stroke_width`, `corner_radius`,
    /// `font_size`) by `factor` (used by `ToolId::Scale`).
    pub fn scaled_with_properties(
        &self,
        tf: PaperFrame,
        scale: ScaleTransform,
        orig_bounds: VisRect,
        factor: f32,
    ) -> Self {
        let mut out = self.scaled(tf, scale);
        match &mut out.shape {
            Shape::Text {
                anchor,
                kind: TextKind::Point,
                ..
            }
            | Shape::Bubble {
                anchor,
                kind: TextKind::Point,
                ..
            } => {
                let p0 = scale.apply(VisPoint::new(orig_bounds.x0, orig_bounds.y0));
                let p1 = scale.apply(VisPoint::new(orig_bounds.x1, orig_bounds.y1));
                let r = VisRect::from_points(p0, p1);
                *anchor = tf.vis_to_norm(VisPoint::new(r.x0, r.y0));
            }
            _ => {}
        }

        let factor = factor.abs();
        if factor.is_finite() && factor > 1e-4 {
            match &out.shape {
                Shape::Rect { .. } => {
                    if out.style.stroke_width > 0.0 {
                        out.style.stroke_width = (out.style.stroke_width * factor).clamp(0.5, 64.0);
                    }
                    if out.style.corner_radius > 0.0 {
                        out.style.corner_radius =
                            (out.style.corner_radius * factor).clamp(0.0, 256.0);
                    }
                }
                Shape::Ellipse { .. }
                | Shape::Line { .. }
                | Shape::Arrow { .. }
                | Shape::Polygon { .. }
                | Shape::Curve { .. }
                | Shape::Freehand { .. } => {
                    if out.style.stroke_width > 0.0 {
                        out.style.stroke_width = (out.style.stroke_width * factor).clamp(0.5, 64.0);
                    }
                }
                Shape::Text { .. } | Shape::Bubble { .. } | Shape::MarginNote { .. } => {
                    out.style.font_size = (out.style.font_size * factor).clamp(6.0, 240.0);
                }
                Shape::Highlight { .. }
                | Shape::Image { .. }
                | Shape::StickyNote { .. }
                | Shape::InternalLink { .. } => {}
            }
        }
        out
    }

    /// Returns a copy whose normalized coordinates are baked into a page rotated
    /// clockwise by `turns` quarter-turns (`0..4`) and cropped by `crop`, used
    /// when saving or exporting.
    pub fn baked(&self, turns: u8, crop: NormalizedCrop, baked_page_points: Size) -> Self {
        let turns = turns % 4;
        if turns == 0 && crop.is_full() {
            return self.clone();
        }
        let src_view = PageView::new(
            iced::Rectangle::new(iced::Point::ORIGIN, baked_page_points),
            baked_page_points,
            turns,
            crop,
        );
        let dst_paper = PaperFrame::identity(
            iced::Rectangle::new(iced::Point::ORIGIN, baked_page_points),
            baked_page_points,
        );
        let map_norm = |p: NormPoint| dst_paper.screen_to_norm(src_view.paper_norm_to_screen(p));

        let has_self_rotation = self.rotation.abs() > 1e-5;
        let use_rigid_box = matches!(self.shape, Shape::Text { .. } | Shape::Bubble { .. })
            || (has_self_rotation
                && matches!(
                    self.shape,
                    Shape::Rect { .. }
                        | Shape::Ellipse { .. }
                        | Shape::Image { .. }
                        | Shape::Polygon { .. }
                        | Shape::Curve { .. }
                        | Shape::Freehand { .. }
                ));

        if !use_rigid_box {
            let shape = match &self.shape {
                Shape::Rect { a, b } => Shape::Rect {
                    a: map_norm(*a),
                    b: map_norm(*b),
                },
                Shape::Ellipse { a, b } => Shape::Ellipse {
                    a: map_norm(*a),
                    b: map_norm(*b),
                },
                Shape::Line {
                    start,
                    end,
                    control_points,
                } => Shape::Line {
                    start: map_norm(*start),
                    end: map_norm(*end),
                    control_points: control_points.iter().map(|p| map_norm(*p)).collect(),
                },
                Shape::Arrow {
                    start,
                    end,
                    control_points,
                } => Shape::Arrow {
                    start: map_norm(*start),
                    end: map_norm(*end),
                    control_points: control_points.iter().map(|p| map_norm(*p)).collect(),
                },
                Shape::Highlight { quads, kind } => Shape::Highlight {
                    quads: quads
                        .iter()
                        .map(|(a, b)| (map_norm(*a), map_norm(*b)))
                        .collect(),
                    kind: *kind,
                },
                Shape::Freehand { points } => Shape::Freehand {
                    points: points.iter().map(|(p, pr)| (map_norm(*p), *pr)).collect(),
                },
                Shape::Polygon { points, closed } => Shape::Polygon {
                    points: points.iter().map(|p| map_norm(*p)).collect(),
                    closed: *closed,
                },
                Shape::Curve { points, closed } => Shape::Curve {
                    points: points.iter().map(|p| map_norm(*p)).collect(),
                    closed: *closed,
                },
                Shape::Image {
                    a,
                    b,
                    width,
                    height,
                    png,
                } => {
                    let (rw, rh, rpng) = super::image_store::rotate_png_bytes(png, turns)
                        .unwrap_or((*width, *height, png.clone()));
                    Shape::Image {
                        a: map_norm(*a),
                        b: map_norm(*b),
                        width: rw,
                        height: rh,
                        png: rpng,
                    }
                }
                Shape::MarginNote {
                    quads,
                    box_a,
                    box_b,
                    content,
                    control_points,
                    highlight_side,
                    box_side,
                } => Shape::MarginNote {
                    quads: quads
                        .iter()
                        .map(|(a, b)| (map_norm(*a), map_norm(*b)))
                        .collect(),
                    box_a: map_norm(*box_a),
                    box_b: map_norm(*box_b),
                    content: content.clone(),
                    control_points: control_points.iter().map(|p| map_norm(*p)).collect(),
                    highlight_side: highlight_side.rotated_cw(turns),
                    box_side: box_side.rotated_cw(turns),
                },
                Shape::StickyNote {
                    quads,
                    anchor,
                    content,
                } => Shape::StickyNote {
                    quads: quads
                        .iter()
                        .map(|(a, b)| (map_norm(*a), map_norm(*b)))
                        .collect(),
                    anchor: map_norm(*anchor),
                    content: content.clone(),
                },
                Shape::InternalLink {
                    quads,
                    target_source,
                    target_top_norm,
                    target_label,
                } => Shape::InternalLink {
                    quads: quads
                        .iter()
                        .map(|(a, b)| (map_norm(*a), map_norm(*b)))
                        .collect(),
                    target_source: *target_source,
                    target_top_norm: *target_top_norm,
                    target_label: target_label.clone(),
                },
                Shape::Text { .. } | Shape::Bubble { .. } => unreachable!(),
            };
            return Self {
                id: self.id,
                shape,
                style: self.style,
                rotation: 0.0,
            };
        }

        // Rigid box baking: preserve unrotated local (w_pt, h_pt) around transformed center
        // and compose `self.rotation + turns * 90°`.
        let src_paper = src_view.paper_frame();
        let local = self.visual_bounds(src_paper, src_paper.page_points);
        let w_pt = local.width() * src_paper.px_per_unit();
        let h_pt = local.height() * src_paper.px_per_unit();
        let new_center = src_view.paper_vis_to_screen(local.center());
        let a_new = dst_paper.screen_to_norm(iced::Point::new(
            new_center.x - w_pt * 0.5,
            new_center.y - h_pt * 0.5,
        ));
        let b_new = dst_paper.screen_to_norm(iced::Point::new(
            new_center.x + w_pt * 0.5,
            new_center.y + h_pt * 0.5,
        ));
        let new_rotation = super::geometry::wrap_radians(
            self.rotation + turns as f32 * std::f32::consts::FRAC_PI_2,
        );

        let shape = match &self.shape {
            Shape::Rect { .. } => Shape::Rect { a: a_new, b: b_new },
            Shape::Ellipse { .. } => Shape::Ellipse { a: a_new, b: b_new },
            Shape::Image {
                width, height, png, ..
            } => Shape::Image {
                a: a_new,
                b: b_new,
                width: *width,
                height: *height,
                png: png.clone(),
            },
            Shape::Text { kind, content, .. } => match *kind {
                TextKind::Point => Shape::Text {
                    anchor: a_new,
                    kind: TextKind::Point,
                    content: content.clone(),
                },
                TextKind::Area { .. } => Shape::Text {
                    anchor: a_new,
                    kind: TextKind::Area { end: b_new },
                    content: content.clone(),
                },
            },
            Shape::Bubble {
                kind,
                tail,
                content,
                ..
            } => match *kind {
                TextKind::Point => Shape::Bubble {
                    anchor: a_new,
                    kind: TextKind::Point,
                    tail: *tail,
                    content: content.clone(),
                },
                TextKind::Area { .. } => Shape::Bubble {
                    anchor: a_new,
                    kind: TextKind::Area { end: b_new },
                    tail: *tail,
                    content: content.clone(),
                },
            },
            Shape::Freehand { points } => {
                let local_c = local.center();
                let src_unit = src_paper.px_per_unit();
                let baked_points = points
                    .iter()
                    .map(|(p, pr)| {
                        let v = src_paper.norm_to_vis(*p);
                        let ox = (v.x - local_c.x) * src_unit;
                        let oy = (v.y - local_c.y) * src_unit;
                        let next = dst_paper
                            .screen_to_norm(iced::Point::new(new_center.x + ox, new_center.y + oy));
                        (next, *pr)
                    })
                    .collect();
                Shape::Freehand {
                    points: baked_points,
                }
            }
            Shape::Polygon { points, closed } | Shape::Curve { points, closed } => {
                let local_c = local.center();
                let src_unit = src_paper.px_per_unit();
                let baked_points = points
                    .iter()
                    .map(|p| {
                        let v = src_paper.norm_to_vis(*p);
                        let ox = (v.x - local_c.x) * src_unit;
                        let oy = (v.y - local_c.y) * src_unit;
                        dst_paper
                            .screen_to_norm(iced::Point::new(new_center.x + ox, new_center.y + oy))
                    })
                    .collect();
                if matches!(self.shape, Shape::Polygon { .. }) {
                    Shape::Polygon {
                        points: baked_points,
                        closed: *closed,
                    }
                } else {
                    Shape::Curve {
                        points: baked_points,
                        closed: *closed,
                    }
                }
            }
            Shape::Line { .. }
            | Shape::Arrow { .. }
            | Shape::Highlight { .. }
            | Shape::MarginNote { .. }
            | Shape::StickyNote { .. }
            | Shape::InternalLink { .. } => unreachable!(),
        };

        Self {
            id: self.id,
            shape,
            style: self.style,
            rotation: new_rotation,
        }
    }
}

/// Remaps a margin note's manual leader control points elastically in the local
/// chord frame `(highlight_anchor -> card_anchor)` when the card moves, so the
/// curved leader tracks naturally in all directions (including dragging across
/// the highlighted text to the left margin) without ever whipping off-page.
fn remap_margin_note_control_points(
    quads: &[(NormPoint, NormPoint)],
    old_box: (NormPoint, NormPoint),
    new_box: (NormPoint, NormPoint),
    control_points: &[NormPoint],
    highlight_side: AnchorSide,
    box_side: AnchorSide,
) -> Vec<NormPoint> {
    if control_points.is_empty() {
        return Vec::new();
    }

    let mut hx0 = f32::INFINITY;
    let mut hy0 = f32::INFINITY;
    let mut hx1 = f32::NEG_INFINITY;
    let mut hy1 = f32::NEG_INFINITY;
    for &(a, b) in quads {
        hx0 = hx0.min(a.x.min(b.x));
        hy0 = hy0.min(a.y.min(b.y));
        hx1 = hx1.max(a.x.max(b.x));
        hy1 = hy1.max(a.y.max(b.y));
    }
    if !hx0.is_finite() {
        let dx = new_box.0.x - old_box.0.x;
        let dy = new_box.0.y - old_box.0.y;
        return control_points
            .iter()
            .map(|p| NormPoint::new(p.x + dx, p.y + dy))
            .collect();
    }
    let h_rect = (hx0, hy0, hx1, hy1);
    let h_cx = (hx0 + hx1) * 0.5;
    let h_cy = (hy0 + hy1) * 0.5;

    let norm_anchor = |rect: (f32, f32, f32, f32), side: AnchorSide| -> (f32, f32) {
        let cx = (rect.0 + rect.2) * 0.5;
        let cy = (rect.1 + rect.3) * 0.5;
        match side {
            AnchorSide::Left => (rect.0, cy),
            AnchorSide::Right | AnchorSide::Auto => (rect.2, cy),
            AnchorSide::Top => (cx, rect.1),
            AnchorSide::Bottom => (cx, rect.3),
        }
    };

    let endpoints_for = |box_pair: (NormPoint, NormPoint)| -> ((f32, f32), (f32, f32)) {
        let b_rect = (
            box_pair.0.x.min(box_pair.1.x),
            box_pair.0.y.min(box_pair.1.y),
            box_pair.0.x.max(box_pair.1.x),
            box_pair.0.y.max(box_pair.1.y),
        );
        let b_cx = (b_rect.0 + b_rect.2) * 0.5;
        let b_cy = (b_rect.1 + b_rect.3) * 0.5;
        let card_on_right = b_cx >= h_cx;
        let s = match highlight_side {
            AnchorSide::Auto => {
                if card_on_right {
                    (h_rect.2, h_cy)
                } else {
                    (h_rect.0, h_cy)
                }
            }
            explicit => norm_anchor(h_rect, explicit),
        };
        let e = match box_side {
            AnchorSide::Auto => {
                let attach_y = b_cy.clamp(b_rect.1, b_rect.3);
                if card_on_right {
                    (b_rect.0, attach_y)
                } else {
                    (b_rect.2, attach_y)
                }
            }
            explicit => norm_anchor(b_rect, explicit),
        };
        (s, e)
    };

    let (s0, e0) = endpoints_for(old_box);
    let (s1, e1) = endpoints_for(new_box);
    let v0 = (e0.0 - s0.0, e0.1 - s0.1);
    let v1 = (e1.0 - s1.0, e1.1 - s1.1);
    let len0 = v0.0.hypot(v0.1);
    let len1 = v1.0.hypot(v1.1);

    let count = control_points.len();
    control_points
        .iter()
        .enumerate()
        .map(|(idx, cp)| {
            if len0 < 1e-4 {
                let t = (idx + 1) as f32 / (count + 1) as f32;
                return NormPoint::new(s1.0 + v1.0 * t, s1.1 + v1.1 * t);
            }
            let t0 = (v0.0 / len0, v0.1 / len0);
            let n0 = (-t0.1, t0.0);
            let rel = (cp.x - s0.0, cp.y - s0.1);
            let u = ((rel.0 * t0.0 + rel.1 * t0.1) / len0).clamp(0.05, 0.95);
            let h = rel.0 * n0.0 + rel.1 * n0.1;

            if len1 < 1e-4 {
                return NormPoint::new(s1.0 + v1.0 * u, s1.1 + v1.1 * u);
            }
            let t1 = (v1.0 / len1, v1.1 / len1);
            let mut n1 = (-t1.1, t1.0);
            // Keep arc orientation consistent vertically when flipping sides across text.
            if n0.1 * n1.1 < 0.0 || (n0.1.abs() < 1e-4 && n0.0 * n1.0 < 0.0) {
                n1 = (-n1.0, -n1.1);
            }
            let h_new = h * (len1 / len0).clamp(0.0, 1.0);
            NormPoint::new(
                s1.0 + t1.0 * (u * len1) + n1.0 * h_new,
                s1.1 + t1.1 * (u * len1) + n1.1 * h_new,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_text_spacing_uses_150_line_height_and_250_paragraph_spacing() {
        let style = AnnotationStyle::default_text();
        assert!((style.line_height - 1.5).abs() < 1e-6);
        assert!((style.paragraph_spacing - 2.5).abs() < 1e-6);

        let font_px = 20.0;
        let (paras, total) = layout_text_paragraphs(
            "第一段\n第二段",
            font_px,
            f32::INFINITY,
            style.line_height,
            style.paragraph_spacing,
        );
        assert_eq!(paras.len(), 2);
        assert!((paras[0].y_offset - 0.0).abs() < 0.01);
        // 250% baseline-to-baseline across paragraphs (20 * 2.5 = 50px).
        assert!((paras[1].y_offset - font_px * 2.5).abs() < 0.5);
        // Total height: para 1 (30px) + extra gap (20px) + para 2 (30px) = 80px.
        assert!((total.height - font_px * 4.0).abs() < 0.5);
    }

    #[test]
    fn rotated_annotations_match_live_rotated_page_transform_across_all_shapes() {
        use iced::{Point, Rectangle};

        let samples = [
            Annotation {
                id: AnnotationId(1),
                shape: Shape::Rect {
                    a: NormPoint::new(0.12, 0.18),
                    b: NormPoint::new(0.45, 0.42),
                },
                style: AnnotationStyle::default_shape(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(2),
                shape: Shape::Ellipse {
                    a: NormPoint::new(0.20, 0.25),
                    b: NormPoint::new(0.55, 0.60),
                },
                style: AnnotationStyle::default_shape(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(3),
                shape: Shape::Arrow {
                    start: NormPoint::new(0.15, 0.20),
                    end: NormPoint::new(0.65, 0.70),
                    control_points: Vec::new(),
                },
                style: AnnotationStyle::default_shape(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(4),
                shape: Shape::Highlight {
                    quads: vec![(NormPoint::new(0.10, 0.30), NormPoint::new(0.60, 0.34))],
                    kind: TextMarkupKind::Highlight,
                },
                style: AnnotationStyle::default_highlight(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(5),
                shape: Shape::Freehand {
                    points: vec![
                        (NormPoint::new(0.15, 0.15), 0.5),
                        (NormPoint::new(0.35, 0.40), 0.5),
                        (NormPoint::new(0.50, 0.30), 0.5),
                    ],
                },
                style: AnnotationStyle::default_freehand(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(6),
                shape: Shape::Text {
                    anchor: NormPoint::new(0.22, 0.28),
                    kind: TextKind::Point,
                    content: "旋转对齐测试".into(),
                },
                style: AnnotationStyle::default_text(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(7),
                shape: Shape::Text {
                    anchor: NormPoint::new(0.18, 0.24),
                    kind: TextKind::Area {
                        end: NormPoint::new(0.58, 0.48),
                    },
                    content: "区域文字旋转后仍与实时预览一致".into(),
                },
                style: AnnotationStyle::default_text(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(8),
                shape: Shape::Bubble {
                    anchor: NormPoint::new(0.25, 0.32),
                    kind: TextKind::Point,
                    tail: BubbleTail::default(),
                    content: "气泡批注 [标签] [[重点]]".into(),
                },
                style: AnnotationStyle::default_bubble(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(9),
                shape: Shape::Rect {
                    a: NormPoint::new(0.20, 0.25),
                    b: NormPoint::new(0.55, 0.50),
                },
                style: AnnotationStyle::default_shape(),
                rotation: 0.5,
            },
            Annotation {
                id: AnnotationId(10),
                shape: Shape::Text {
                    anchor: NormPoint::new(0.24, 0.30),
                    kind: TextKind::Point,
                    content: "自转文字".into(),
                },
                style: AnnotationStyle::default_text(),
                rotation: 0.5,
            },
            Annotation {
                id: AnnotationId(11),
                shape: Shape::Bubble {
                    anchor: NormPoint::new(0.28, 0.34),
                    kind: TextKind::Point,
                    tail: BubbleTail::default(),
                    content: "自转气泡".into(),
                },
                style: AnnotationStyle::default_bubble(),
                rotation: 0.5,
            },
        ];

        let screen_aabb = |bounds: VisRect, tf: PaperFrame, angle: f32, pivot: Option<Point>| {
            let corners = [
                tf.vis_to_screen(VisPoint::new(bounds.x0, bounds.y0)),
                tf.vis_to_screen(VisPoint::new(bounds.x1, bounds.y0)),
                tf.vis_to_screen(VisPoint::new(bounds.x1, bounds.y1)),
                tf.vis_to_screen(VisPoint::new(bounds.x0, bounds.y1)),
            ];
            let c = pivot.unwrap_or_else(|| tf.vis_to_screen(bounds.center()));
            let (sin, cos) = angle.sin_cos();
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for p in corners {
                let dx = p.x - c.x;
                let dy = p.y - c.y;
                let rx = c.x + dx * cos - dy * sin;
                let ry = c.y + dx * sin + dy * cos;
                min_x = min_x.min(rx);
                min_y = min_y.min(ry);
                max_x = max_x.max(rx);
                max_y = max_y.max(ry);
            }
            (min_x, min_y, max_x, max_y)
        };

        let crops = [
            NormalizedCrop::FULL,
            NormalizedCrop {
                x0: 0.1,
                y0: 0.15,
                x1: 0.85,
                y1: 0.9,
            },
        ];

        for crop in crops {
            for turns in 0..4u8 {
                let uncropped_pts = if turns % 2 == 0 {
                    Size::new(612.0, 792.0)
                } else {
                    Size::new(792.0, 612.0)
                };
                let page_pts = Size::new(
                    uncropped_pts.width * (crop.x1 - crop.x0),
                    uncropped_pts.height * (crop.y1 - crop.y0),
                );
                let rect = Rectangle::new(Point::new(40.0, 30.0), page_pts);
                let live_view = PageView::new(rect, page_pts, turns, crop);
                let paper = live_view.paper_frame();
                let baked_tf = PaperFrame::identity(rect, page_pts);

                for ann in &samples {
                    let local_live = ann.visual_bounds(paper, paper.page_points);
                    let local_center = paper.vis_to_screen(local_live.center());
                    let corners = [
                        paper.vis_to_screen(VisPoint::new(local_live.x0, local_live.y0)),
                        paper.vis_to_screen(VisPoint::new(local_live.x1, local_live.y0)),
                        paper.vis_to_screen(VisPoint::new(local_live.x1, local_live.y1)),
                        paper.vis_to_screen(VisPoint::new(local_live.x0, local_live.y1)),
                    ];
                    let (s_ann, c_ann) = ann.rotation.sin_cos();
                    let mut live_min_x = f32::INFINITY;
                    let mut live_min_y = f32::INFINITY;
                    let mut live_max_x = f32::NEG_INFINITY;
                    let mut live_max_y = f32::NEG_INFINITY;
                    for p in corners {
                        let dx = p.x - local_center.x;
                        let dy = p.y - local_center.y;
                        let p_self = Point::new(
                            local_center.x + dx * c_ann - dy * s_ann,
                            local_center.y + dx * s_ann + dy * c_ann,
                        );
                        let p_screen = live_view.paper_screen_to_screen(p_self);
                        live_min_x = live_min_x.min(p_screen.x);
                        live_min_y = live_min_y.min(p_screen.y);
                        live_max_x = live_max_x.max(p_screen.x);
                        live_max_y = live_max_y.max(p_screen.y);
                    }

                    let baked = ann.baked(turns, crop, page_pts);
                    let b_baked = baked.visual_bounds(baked_tf, page_pts);
                    let (baked_min_x, baked_min_y, baked_max_x, baked_max_y) =
                        screen_aabb(b_baked, baked_tf, baked.rotation, None);

                    assert!(
                        (live_min_x - baked_min_x).abs() < 1e-2
                            && (live_min_y - baked_min_y).abs() < 1e-2
                            && (live_max_x - baked_max_x).abs() < 1e-2
                            && (live_max_y - baked_max_y).abs() < 1e-2,
                        "crop={crop:?} turns={turns} ann={:?} live=({live_min_x},{live_min_y},{live_max_x},{live_max_y}) baked=({baked_min_x},{baked_min_y},{baked_max_x},{baked_max_y})",
                        ann.id
                    );

                    if matches!(ann.shape, Shape::Text { .. } | Shape::Bubble { .. })
                        || ann.rotation.abs() > 1e-5
                    {
                        let expected_rot = crate::annotation::geometry::wrap_radians(
                            ann.rotation + turns as f32 * std::f32::consts::FRAC_PI_2,
                        );
                        assert!(
                            (baked.rotation - expected_rot).abs() < 1e-4,
                            "crop={crop:?} turns={turns} ann={:?} baked.rotation={} expected={expected_rot}",
                            ann.id,
                            baked.rotation
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn freehand_moved_across_views_and_baked_preserves_rotation_without_panic() {
        use iced::{Point, Rectangle};

        let points = vec![
            (NormPoint::new(0.20, 0.25), 0.5),
            (NormPoint::new(0.28, 0.34), 0.5),
            (NormPoint::new(0.23, 0.42), 0.5),
        ];
        let ann = Annotation {
            id: AnnotationId(42),
            shape: Shape::Freehand {
                points: points.clone(),
            },
            style: AnnotationStyle::default_freehand(),
            rotation: 0.4,
        };

        // Same-page drag on a +90° page: the visual center follows the screen
        // delta 1:1 and the hand-drawn self-rotation is kept.
        let p1_pts = Size::new(792.0, 612.0);
        let v1 = PageView::new(
            Rectangle::new(Point::new(40.0, 30.0), p1_pts),
            p1_pts,
            1,
            NormalizedCrop::FULL,
        );
        let paper1 = v1.paper_frame();
        let center_before =
            v1.paper_vis_to_screen(ann.visual_bounds(paper1, paper1.page_points).center());
        let moved = ann.moved_across_views(v1, v1, 50.0, -20.0);
        let center_after =
            v1.paper_vis_to_screen(moved.visual_bounds(paper1, paper1.page_points).center());
        assert!((center_after.x - center_before.x - 50.0).abs() < 0.5);
        assert!((center_after.y - center_before.y + 20.0).abs() < 0.5);
        assert!((moved.rotation - 0.4).abs() < 1e-4);

        // Cross-page drag 0° -> +90°: visual orientation must not flip.
        let p0_pts = Size::new(612.0, 792.0);
        let v0 = PageView::new(
            Rectangle::new(Point::new(40.0, 30.0), p0_pts),
            p0_pts,
            0,
            NormalizedCrop::FULL,
        );
        let crossed = ann.moved_across_views(v0, v1, 120.0, 60.0);
        assert!((v1.screen_angle(crossed.rotation) - v0.screen_angle(ann.rotation)).abs() < 1e-4);

        // Baked + cropped + rotated page: every rigid-box corner must land
        // exactly where the live page shows it, with the composed rotation.
        let crop = NormalizedCrop {
            x0: 0.1,
            y0: 0.15,
            x1: 0.85,
            y1: 0.9,
        };
        let uncropped = Size::new(612.0, 792.0);
        let baked_pts = Size::new(
            uncropped.height * (crop.x1 - crop.x0),
            uncropped.width * (crop.y1 - crop.y0),
        );
        let rect = Rectangle::new(Point::ORIGIN, baked_pts);
        let live_view = PageView::new(rect, baked_pts, 1, crop);
        let live_paper = live_view.paper_frame();
        let live_local = ann.visual_bounds(live_paper, live_paper.page_points);

        let baked = ann.baked(1, crop, baked_pts);
        let baked_paper = PaperFrame::identity(rect, baked_pts);
        let baked_local = baked.visual_bounds(baked_paper, baked_pts);
        let expected_rot =
            crate::annotation::geometry::wrap_radians(ann.rotation + std::f32::consts::FRAC_PI_2);
        assert!((baked.rotation - expected_rot).abs() < 1e-4);

        let corners = |r: VisRect| {
            [
                VisPoint::new(r.x0, r.y0),
                VisPoint::new(r.x1, r.y0),
                VisPoint::new(r.x1, r.y1),
                VisPoint::new(r.x0, r.y1),
            ]
        };
        let live_corners = corners(live_local);
        let baked_corners = corners(baked_local);
        for (live_corner, baked_corner) in live_corners.iter().zip(baked_corners.iter()) {
            let rotated = crate::annotation::geometry::rotate_vis(
                *live_corner,
                live_local.center(),
                ann.rotation,
            );
            let live_screen = live_view.paper_screen_to_screen(live_paper.vis_to_screen(rotated));

            let rotated_baked = crate::annotation::geometry::rotate_vis(
                *baked_corner,
                baked_local.center(),
                baked.rotation,
            );
            let baked_screen = baked_paper.vis_to_screen(rotated_baked);

            assert!(
                (live_screen.x - baked_screen.x).abs() < 0.05
                    && (live_screen.y - baked_screen.y).abs() < 0.05,
                "live=({:?}) baked=({:?})",
                live_screen,
                baked_screen
            );
        }
    }
}
