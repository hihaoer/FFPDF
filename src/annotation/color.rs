//! Annotation color model, recent-color tracking, HSV custom picker, and
//! cross-platform screen eyedropper integration.

use iced::widget::canvas::{self, Action, Frame, Geometry, Path, Stroke};
use iced::widget::{button, column, container, row, space, text, text_input, tooltip};
use iced::{Border, Center, Color, Element, Event, Fill, Point, Rectangle, Size, border, mouse};

use crate::app::Message;
use crate::i18n::Language;
use crate::ui::icon::Icon;
use crate::ui::theme::{self, Palette};

use super::state::AnnotationMessage;

const SWATCH_SIZE: f32 = 22.0;
const SWATCHES_PER_ROW: usize = 6;
const MAX_RECENT_COLORS: usize = 6;

/// Preset annotation palette (2 rows x 6 columns = 12 swatches).
#[allow(clippy::approx_constant)]
pub const PRESET_COLORS: &[[f32; 4]] = &[
    // Row 1 — Vibrant accents + highlight gold
    [0.012, 0.663, 0.957, 1.0], // Sky Blue (#03A9F4)
    [0.247, 0.318, 0.710, 1.0], // Indigo (#3F51B5)
    [0.404, 0.227, 0.718, 1.0], // Deep Purple (#673AB7)
    [0.914, 0.118, 0.388, 1.0], // Magenta Rose (#E91E63)
    [0.957, 0.263, 0.212, 1.0], // Vermilion Red (#F44336)
    [1.000, 0.769, 0.000, 1.0], // Gold (#FFC400)
    // Row 2 — Monochrome scale (Obsidian -> Space Gray -> White)
    [0.125, 0.129, 0.137, 1.0], // Obsidian (#202123)
    [0.188, 0.192, 0.208, 1.0], // Space Gray (#303135)
    [0.384, 0.384, 0.408, 1.0], // Slate (#626268)
    [0.612, 0.616, 0.627, 1.0], // Silver (#9C9DA0)
    [0.847, 0.847, 0.863, 1.0], // Cloud (#D8D8DC)
    [1.000, 1.000, 1.000, 1.0], // Paper White (#FFFFFF)
];

/// Identifies which annotation color channel a picker interaction targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorTarget {
    #[default]
    Stroke,
    Fill,
}

/// Identifies which UI color slot receives the result of the screen eyedropper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EyedropperTarget {
    Annotation(ColorTarget),
    HighlightPreset(usize),
    TextColorPreset(usize),
}

/// Persistent UI state for the annotation color system (recent custom colors,
/// active Stroke/Fill channel, and expanded "More colors" HSV/HEX picker state).
#[derive(Debug, Clone, Default)]
pub struct ColorPaletteState {
    pub active_target: ColorTarget,
    pub recent: Vec<[f32; 4]>,
    pub custom_open: Option<ColorTarget>,
    pub hex_input: String,
    pub hue_override: Option<f32>,
}

impl ColorPaletteState {
    /// Records a chosen color into `recent` when it is not already in `PRESET_COLORS`.
    pub fn record_color(&mut self, rgba: [f32; 4]) {
        if PRESET_COLORS.iter().any(|&preset| same_rgb(preset, rgba)) {
            return;
        }
        self.recent.retain(|&existing| !same_rgb(existing, rgba));
        self.recent.insert(0, rgba);
        self.recent.truncate(MAX_RECENT_COLORS);
    }

    pub fn sync_hex_from(&mut self, rgba: [f32; 4]) {
        self.hex_input = rgba_to_hex(rgba);
    }
}

pub fn rgba_to_color(rgba: [f32; 4]) -> Color {
    Color::from_rgba(rgba[0], rgba[1], rgba[2], rgba[3])
}

pub fn rgba_with_opacity(rgba: [f32; 4], opacity: f32) -> Color {
    Color::from_rgba(
        rgba[0],
        rgba[1],
        rgba[2],
        (rgba[3] * opacity).clamp(0.0, 1.0),
    )
}

pub fn same_rgb(a: [f32; 4], b: [f32; 4]) -> bool {
    (a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01 && (a[2] - b[2]).abs() < 0.01
}

/// Converts normalized RGB (`0..=1`) to `(hue_deg 0..360, sat 0..=1, val 0..=1)`.
pub fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let r = r.clamp(0.0, 1.0);
    let g = g.clamp(0.0, 1.0);
    let b = b.clamp(0.0, 1.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() <= 1e-6 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

/// Converts `(hue_deg 0..360, sat 0..=1, val 0..=1)` to `[r, g, b, 1.0]`.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 4] {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [
        (r + m).clamp(0.0, 1.0),
        (g + m).clamp(0.0, 1.0),
        (b + m).clamp(0.0, 1.0),
        1.0,
    ]
}

/// Formats `[r, g, b, a]` as uppercase `#RRGGBB`.
pub fn rgba_to_hex(rgba: [f32; 4]) -> String {
    let r = (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Parses `#RRGGBB`, `RRGGBB`, or `#RGB` into `[r, g, b, 1.0]`.
pub fn parse_hex_color(input: &str) -> Option<[f32; 4]> {
    let s = input.trim().trim_start_matches('#');
    match s.len() {
        6 => {
            let r = u8::from_str_radix(&s[0..2], 16).ok()?;
            let g = u8::from_str_radix(&s[2..4], 16).ok()?;
            let b = u8::from_str_radix(&s[4..6], 16).ok()?;
            Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0])
        }
        3 => {
            let r = u8::from_str_radix(&s[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&s[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&s[2..3], 16).ok()? * 17;
            Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0])
        }
        _ => None,
    }
}

/// Renders the full-width justified color swatch grid (2 x 6 presets + optional
/// recent custom colors row + "More colors" expandable HSV & eyedropper editor).
pub fn swatch_picker<'a>(
    palette: Palette,
    lang: Language,
    selected: [f32; 4],
    state: &'a ColorPaletteState,
    target: ColorTarget,
) -> Element<'a, Message> {
    let mut rows = column![].spacing(7).width(Fill);
    for chunk in PRESET_COLORS.chunks(SWATCHES_PER_ROW) {
        rows = rows.push(swatch_row(palette, selected, chunk, target));
    }

    if !state.recent.is_empty() {
        for chunk in state.recent.chunks(SWATCHES_PER_ROW) {
            rows = rows.push(swatch_row(palette, selected, chunk, target));
        }
    }

    let is_open = state.custom_open == Some(target);
    let more_label = lang.pick("更多颜色", "More colors");
    let rainbow_dot = canvas::Canvas::new(RainbowDotIcon).width(14).height(14);
    let chevron = if is_open {
        Icon::ChevronUp
    } else {
        Icon::ChevronDown
    };
    let more_btn = button(
        row![
            rainbow_dot,
            text(more_label).size(11.5).color(palette.text),
            space().width(Fill),
            chevron.view(12.0, palette.muted),
        ]
        .spacing(6)
        .align_y(Center),
    )
    .padding([4, 8])
    .width(Fill)
    .on_press(Message::Annotation(AnnotationMessage::ToggleCustomColor(
        target,
    )))
    .style(move |_, status| {
        let mut style = theme::ghost_button(palette, status, false);
        if is_open {
            style.background = Some(palette.hover.into());
            style.border = Border {
                color: palette.border,
                width: 1.0,
                radius: palette.radii().control.into(),
            };
        }
        style.text_color = palette.text;
        style
    });

    rows = rows.push(more_btn);

    if is_open {
        let hex_display = if state.hex_input.is_empty() {
            rgba_to_hex(selected)
        } else {
            state.hex_input.clone()
        };
        let editor = custom_color_editor(
            palette,
            lang,
            selected,
            state.hue_override,
            hex_display,
            EyedropperTarget::Annotation(target),
        );
        rows = rows.push(editor);
    }

    rows.into()
}

/// Reusable inline "More colors" editor (2D SV gradient + Hue bar + HEX input +
/// screen eyedropper button), shared by the annotation popover and Settings dialog.
pub fn custom_color_editor<'a>(
    palette: Palette,
    lang: Language,
    selected: [f32; 4],
    hue_override: Option<f32>,
    hex_value: String,
    target: EyedropperTarget,
) -> Element<'a, Message> {
    let (detected_h, sat, val) = rgb_to_hsv(selected[0], selected[1], selected[2]);
    let hue = hue_override.unwrap_or(detected_h);

    let sv_canvas = canvas::Canvas::new(SvSquareProgram {
        hue,
        sat,
        val,
        target,
    })
    .width(Fill)
    .height(92);

    let hue_canvas = canvas::Canvas::new(HueBarProgram {
        hue,
        sat,
        val,
        target,
    })
    .width(Fill)
    .height(14);

    let preview_color = rgba_to_color(selected);
    let ring = theme::swatch_ring(palette);
    let preview = container(space().width(22).height(22)).style(move |_| container::Style {
        background: Some(preview_color.into()),
        border: Border {
            color: ring,
            width: 1.0,
            radius: border::radius(5.0),
        },
        ..container::Style::default()
    });

    let hex_field = text_input("#RRGGBB", &hex_value)
        .on_input(move |hex| match target {
            EyedropperTarget::Annotation(color_target) => {
                Message::Annotation(AnnotationMessage::CustomHexInput {
                    target: color_target,
                    hex,
                })
            }
            EyedropperTarget::HighlightPreset(index) => {
                Message::HighlightPresetHexInput { index, hex }
            }
            EyedropperTarget::TextColorPreset(index) => {
                Message::TextColorPresetHexInput { index, hex }
            }
        })
        .size(11.5)
        .padding([4, 6])
        .width(Fill)
        .style(move |_, status| theme::input(palette, status));

    let pipette_btn = crate::ui::tip(
        palette,
        button(container(Icon::Pipette.view(14.0, palette.text)).center(24.0))
            .width(26)
            .height(26)
            .padding(0)
            .on_press(Message::StartEyedropper(target))
            .style(move |_, status| theme::ghost_button(palette, status, false)),
        lang.pick("屏幕取色（移动鼠标左键拾取）", "Screen eyedropper"),
        tooltip::Position::Top,
    );

    let controls = row![preview, hex_field, pipette_btn]
        .spacing(6)
        .align_y(Center);

    container(
        column![sv_canvas, hue_canvas, controls]
            .spacing(7)
            .width(Fill),
    )
    .padding(8)
    .width(Fill)
    .style(move |_| container::Style {
        background: Some(palette.raised.into()),
        border: Border {
            color: palette.border,
            width: 1.0,
            radius: border::radius(8.0),
        },
        ..container::Style::default()
    })
    .into()
}

fn emit_hsv_message(target: EyedropperTarget, h: f32, s: f32, v: f32) -> Message {
    match target {
        EyedropperTarget::Annotation(color_target) => {
            Message::Annotation(AnnotationMessage::SetColorHsv {
                target: color_target,
                h,
                s,
                v,
            })
        }
        EyedropperTarget::HighlightPreset(index) => {
            Message::SetHighlightPresetHsv { index, h, s, v }
        }
        EyedropperTarget::TextColorPreset(index) => {
            Message::SetTextColorPresetHsv { index, h, s, v }
        }
    }
}

struct SvSquareProgram {
    hue: f32,
    sat: f32,
    val: f32,
    target: EyedropperTarget,
}

impl canvas::Program<Message> for SvSquareProgram {
    type State = bool;

    fn update(
        &self,
        dragging: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        let pick = |pos: Point| {
            let s = ((pos.x - bounds.x) / bounds.width.max(1.0)).clamp(0.0, 1.0);
            let v = (1.0 - (pos.y - bounds.y) / bounds.height.max(1.0)).clamp(0.0, 1.0);
            emit_hsv_message(self.target, self.hue, s, v)
        };
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    *dragging = true;
                    return Some(
                        Action::publish(pick(Point::new(bounds.x + pos.x, bounds.y + pos.y)))
                            .and_capture(),
                    );
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if *dragging => {
                return Some(Action::publish(pick(*position)).and_capture());
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if *dragging => {
                *dragging = false;
                return Some(Action::capture());
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        _dragging: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        const COLS: usize = 20;
        const ROWS: usize = 12;
        let cw = bounds.width / COLS as f32;
        let ch = bounds.height / ROWS as f32;
        for row_i in 0..ROWS {
            let v = 1.0 - (row_i as f32 + 0.5) / ROWS as f32;
            for col_i in 0..COLS {
                let s = (col_i as f32 + 0.5) / COLS as f32;
                let rgb = hsv_to_rgb(self.hue, s, v);
                frame.fill_rectangle(
                    Point::new(col_i as f32 * cw, row_i as f32 * ch),
                    Size::new(cw + 0.75, ch + 0.75),
                    Color::from_rgb(rgb[0], rgb[1], rgb[2]),
                );
            }
        }
        frame.stroke(
            &Path::rectangle(Point::ORIGIN, bounds.size()),
            Stroke::default()
                .with_color(Color::from_rgba(0.0, 0.0, 0.0, 0.22))
                .with_width(1.0),
        );
        let cx = self.sat.clamp(0.0, 1.0) * bounds.width;
        let cy = (1.0 - self.val.clamp(0.0, 1.0)) * bounds.height;
        let marker = Path::circle(Point::new(cx, cy), 5.0);
        frame.stroke(
            &marker,
            Stroke::default().with_color(Color::BLACK).with_width(2.5),
        );
        frame.stroke(
            &marker,
            Stroke::default().with_color(Color::WHITE).with_width(1.4),
        );
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        dragging: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if *dragging || cursor.is_over(bounds) {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::default()
        }
    }
}

struct HueBarProgram {
    hue: f32,
    sat: f32,
    val: f32,
    target: EyedropperTarget,
}

impl canvas::Program<Message> for HueBarProgram {
    type State = bool;

    fn update(
        &self,
        dragging: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        let pick = |pos: Point| {
            let t = ((pos.x - bounds.x) / bounds.width.max(1.0)).clamp(0.0, 1.0);
            let h = t * 359.5;
            // If the current color is pure gray/white/black, nudge saturation/value so
            // dragging the hue bar produces visible feedback immediately.
            let s = if self.sat < 0.05 { 0.85 } else { self.sat };
            let v = if self.val < 0.05 { 0.90 } else { self.val };
            emit_hsv_message(self.target, h, s, v)
        };
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    *dragging = true;
                    return Some(
                        Action::publish(pick(Point::new(bounds.x + pos.x, bounds.y + pos.y)))
                            .and_capture(),
                    );
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if *dragging => {
                return Some(Action::publish(pick(*position)).and_capture());
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if *dragging => {
                *dragging = false;
                return Some(Action::capture());
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        _dragging: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        const STEPS: usize = 36;
        let sw = bounds.width / STEPS as f32;
        for i in 0..STEPS {
            let h = (i as f32 + 0.5) / STEPS as f32 * 360.0;
            let rgb = hsv_to_rgb(h, 1.0, 1.0);
            frame.fill_rectangle(
                Point::new(i as f32 * sw, 0.0),
                Size::new(sw + 0.75, bounds.height),
                Color::from_rgb(rgb[0], rgb[1], rgb[2]),
            );
        }
        let x = (self.hue.rem_euclid(360.0) / 360.0) * bounds.width;
        let thumb = Path::circle(Point::new(x, bounds.height * 0.5), 5.5);
        frame.fill(&thumb, Color::WHITE);
        frame.stroke(
            &thumb,
            Stroke::default().with_color(Color::BLACK).with_width(1.4),
        );
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        dragging: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if *dragging || cursor.is_over(bounds) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

struct RainbowDotIcon;

impl canvas::Program<Message> for RainbowDotIcon {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let cx = bounds.width * 0.5;
        let cy = bounds.height * 0.5;
        let r = (bounds.width.min(bounds.height) * 0.5 - 1.0).max(3.0);
        const SLICES: usize = 12;
        for i in 0..SLICES {
            let a0 = (i as f32 / SLICES as f32) * std::f32::consts::TAU;
            let a1 = ((i + 1) as f32 / SLICES as f32) * std::f32::consts::TAU;
            let rgb = hsv_to_rgb(i as f32 / SLICES as f32 * 360.0, 0.9, 0.95);
            let wedge = Path::new(|b| {
                b.move_to(Point::new(cx, cy));
                b.line_to(Point::new(cx + r * a0.cos(), cy + r * a0.sin()));
                b.line_to(Point::new(cx + r * a1.cos(), cy + r * a1.sin()));
                b.close();
            });
            frame.fill(&wedge, Color::from_rgb(rgb[0], rgb[1], rgb[2]));
        }
        vec![frame.into_geometry()]
    }
}

fn swatch_row<'a>(
    palette: Palette,
    selected: [f32; 4],
    chunk: &[[f32; 4]],
    target: ColorTarget,
) -> Element<'a, Message> {
    let mut line = row![].width(Fill).align_y(Center);
    for col in 0..SWATCHES_PER_ROW {
        if col > 0 {
            line = line.push(space().width(Fill));
        }
        if let Some(&rgba) = chunk.get(col) {
            let active = same_rgb(selected, rgba);
            line = line.push(color_swatch(
                palette,
                rgba,
                active,
                AnnotationMessage::SetColorFor { target, rgba },
            ));
        } else {
            line = line.push(space().width(SWATCH_SIZE).height(SWATCH_SIZE));
        }
    }
    line.into()
}

fn color_swatch<'a>(
    palette: Palette,
    rgba: [f32; 4],
    selected: bool,
    message: AnnotationMessage,
) -> Element<'a, Message> {
    let fill = rgba_to_color(rgba);
    let inner_border = crate::ui::theme::swatch_ring(palette);
    let inner =
        container(space().width(SWATCH_SIZE - 6.0).height(SWATCH_SIZE - 6.0)).style(move |_| {
            container::Style {
                background: Some(fill.into()),
                border: Border {
                    color: inner_border,
                    width: 0.75,
                    radius: border::radius((SWATCH_SIZE - 6.0) / 2.0),
                },
                ..container::Style::default()
            }
        });

    let btn = button(container(inner).center(SWATCH_SIZE))
        .width(SWATCH_SIZE)
        .height(SWATCH_SIZE)
        .padding(0)
        .on_press(Message::Annotation(message))
        .style(move |_, status| {
            let ring = if selected {
                palette.accent
            } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                palette.muted
            } else {
                Color::TRANSPARENT
            };
            button::Style {
                background: None,
                border: Border {
                    color: ring,
                    width: if selected { 1.75 } else { 1.0 },
                    radius: border::radius(SWATCH_SIZE / 2.0),
                },
                ..button::Style::default()
            }
        });
    crate::ui::tactile::press_bounce(btn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_colors_deduplicate_and_skip_presets() {
        let mut state = ColorPaletteState::default();
        state.record_color(PRESET_COLORS[0]);
        assert!(state.recent.is_empty());

        let custom_a = [0.05, 0.65, 0.90, 1.0];
        let custom_b = [0.92, 0.12, 0.45, 1.0];
        state.record_color(custom_a);
        state.record_color(custom_b);
        state.record_color(custom_a);
        assert_eq!(state.recent.len(), 2);
        assert!(same_rgb(state.recent[0], custom_a));
        assert!(same_rgb(state.recent[1], custom_b));
    }

    #[test]
    fn hsv_and_hex_roundtrip_accurately() {
        let samples = [
            [1.0, 0.0, 0.0, 1.0],
            [0.2, 0.6, 0.9, 1.0],
            [0.992, 0.878, 0.278, 1.0],
            [0.15, 0.15, 0.15, 1.0],
        ];
        for rgb in samples {
            let (h, s, v) = rgb_to_hsv(rgb[0], rgb[1], rgb[2]);
            let back = hsv_to_rgb(h, s, v);
            assert!(same_rgb(rgb, back), "{rgb:?} -> ({h},{s},{v}) -> {back:?}");
            let hex = rgba_to_hex(rgb);
            let parsed = parse_hex_color(&hex).unwrap();
            assert!(same_rgb(rgb, parsed), "{hex} -> {parsed:?}");
        }
        assert!(parse_hex_color("#0F8").is_some());
        assert!(parse_hex_color("invalid").is_none());
    }
}
