//! Interactive page-widening (canvas expansion) overlay and floating action capsule.

use std::collections::BTreeSet;

use iced::advanced::graphics::geometry::Renderer as _;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad, Renderer as _};
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::mouse;
use iced::widget::{button, canvas, column, container, row, slider, space, text, text_input};
use iced::{Border, Center, Color, Element, Event, Fill, Length, Point, Rectangle, Size};

use crate::app::{App, Message};
use crate::engine::NormalizedCrop;
use crate::ui::theme::{self, Palette};

/// Minimum and maximum manual page expansion ratio (fraction of original page dimension).
pub const MIN_RATIO: f32 = 0.05;
pub const MAX_RATIO: f32 = 1.50;
pub const DEFAULT_RATIO: f32 = 0.40;

const PRESET_RATIOS: [f32; 4] = [0.25, 0.40, 0.60, 1.00];

/// Which pages a manual page-expansion operation applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpandScope {
    CurrentPage,
    SelectedPages,
    PageRange,
    AllPages,
}

/// Direction in which blank margin space is added to the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpandDirection {
    Right,
    Left,
    Bottom,
    AllSides,
}

/// Active interactive page-expansion session on a Reader page.
#[derive(Debug, Clone)]
pub struct ExpandSession {
    /// Viewer slot index of the page displaying the live expansion preview.
    pub page: u32,
    /// Multi-page selection captured from Sidebar / Organizer, if any.
    pub selected_slots: Vec<u32>,
    /// Target page scope.
    pub scope: ExpandScope,
    /// 1-based page range string when `scope == ExpandScope::PageRange` (e.g. `"1-5, 8"`).
    pub range_input: String,
    /// Side(s) where white margin is appended.
    pub direction: ExpandDirection,
    /// Expansion ratio relative to the current page width/height (`0.05..=1.50`).
    pub ratio: f32,
}

impl ExpandSession {
    pub fn new(page: u32, selected_slots: Vec<u32>) -> Self {
        let scope = if selected_slots.len() > 1 {
            ExpandScope::SelectedPages
        } else {
            ExpandScope::CurrentPage
        };
        Self {
            page,
            selected_slots,
            scope,
            range_input: format!("{}", page + 1),
            direction: ExpandDirection::Right,
            ratio: DEFAULT_RATIO,
        }
    }

    pub fn clamped_ratio(&self) -> f32 {
        if self.ratio.is_finite() {
            self.ratio.clamp(MIN_RATIO, MAX_RATIO)
        } else {
            DEFAULT_RATIO
        }
    }

    /// Converts `(direction, ratio)` into a visual-space [`NormalizedCrop`] beyond `[0, 1]`.
    pub fn to_visual_crop(&self) -> NormalizedCrop {
        let r = self.clamped_ratio();
        match self.direction {
            ExpandDirection::Right => NormalizedCrop::from_bounds(0.0, 0.0, 1.0 + r, 1.0),
            ExpandDirection::Left => NormalizedCrop::from_bounds(-r, 0.0, 1.0, 1.0),
            ExpandDirection::Bottom => NormalizedCrop::from_bounds(0.0, 0.0, 1.0, 1.0 + r),
            ExpandDirection::AllSides => {
                let half = r * 0.5;
                NormalizedCrop::from_bounds(-half, -half, 1.0 + half, 1.0 + half)
            }
        }
    }

    pub fn target_slots(&self, page_count: u32) -> Vec<u32> {
        match self.scope {
            ExpandScope::CurrentPage => {
                if self.page < page_count {
                    vec![self.page]
                } else {
                    Vec::new()
                }
            }
            ExpandScope::SelectedPages => self
                .selected_slots
                .iter()
                .copied()
                .filter(|&slot| slot < page_count)
                .collect(),
            ExpandScope::PageRange => parse_page_range(&self.range_input, page_count),
            ExpandScope::AllPages => (0..page_count).collect(),
        }
    }
}

/// Parses a 1-based page range specification like `"1, 3-6, 10"` into sorted,
/// deduplicated 0-based page slot indices within `0..page_count`.
pub fn parse_page_range(raw: &str, page_count: u32) -> Vec<u32> {
    if page_count == 0 {
        return Vec::new();
    }
    let mut set = BTreeSet::new();
    for token in raw.split([',', '，', ';', '；', ' ']) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        if let Some((start_s, end_s)) = token.split_once(['-', '–', '—', '~']) {
            let start = start_s.trim().parse::<u32>().ok();
            let end = end_s.trim().parse::<u32>().ok();
            if let (Some(a), Some(b)) = (start, end)
                && a >= 1
                && b >= 1
            {
                let lo = a.min(b).min(page_count);
                let hi = a.max(b).min(page_count);
                for page_1 in lo..=hi {
                    set.insert(page_1 - 1);
                }
            }
        } else if let Ok(page_1) = token.parse::<u32>()
            && page_1 >= 1
            && page_1 <= page_count
        {
            set.insert(page_1 - 1);
        }
    }
    set.into_iter().collect()
}

/// Formats sorted 0-based page slots back into a compact 1-based range string
/// (e.g. `[0, 1, 2, 4, 6, 7]` -> `"1-3, 5, 7-8"`).
pub fn format_page_range(slots: &[u32]) -> String {
    if slots.is_empty() {
        return String::new();
    }
    let sorted: BTreeSet<u32> = slots.iter().copied().collect();
    let list: Vec<u32> = sorted.into_iter().collect();
    let mut parts = Vec::new();
    let mut start = list[0];
    let mut end = list[0];
    for &p in &list[1..] {
        if p == end + 1 {
            end = p;
        } else {
            parts.push(if start == end {
                format!("{}", start + 1)
            } else {
                format!("{}-{}", start + 1, end + 1)
            });
            start = p;
            end = p;
        }
    }
    parts.push(if start == end {
        format!("{}", start + 1)
    } else {
        format!("{}-{}", start + 1, end + 1)
    });
    parts.join(", ")
}

/// Renders the direct-manipulation expansion preview and edge drag handle over the page.
pub fn overlay_view(app: &App) -> Option<Element<'_, Message>> {
    let session = app.tab.expand.as_ref()?;
    if session.page >= app.tab.viewer.page_count() {
        return None;
    }
    let page_rect = app.tab.viewer.page_rect(session.page);
    if page_rect.width <= 1.0 || page_rect.height <= 1.0 {
        return None;
    }
    Some(Element::new(ExpandOverlay {
        page_rect,
        direction: session.direction,
        ratio: session.clamped_ratio(),
        palette: app.palette,
    }))
}

/// Renders the floating bottom-center page-expansion control capsule.
pub fn action_bar(app: &App) -> Option<Element<'_, Message>> {
    let session = app.tab.expand.as_ref()?;
    let doc = app.tab.viewer.document()?;
    let page_count = app.tab.viewer.page_count();
    let palette = app.palette;
    let lang = app.language;

    let size = doc
        .pages
        .get(session.page as usize)
        .copied()
        .unwrap_or(crate::engine::PageSize {
            width: 595.0,
            height: 842.0,
        });
    let ratio = session.clamped_ratio();
    let added_pt = match session.direction {
        ExpandDirection::Bottom => size.height * ratio,
        ExpandDirection::Right | ExpandDirection::Left | ExpandDirection::AllSides => {
            size.width * ratio
        }
    };
    let added_mm = added_pt * 25.4 / 72.0;
    let pct = (ratio * 100.0).round() as u32;
    let dims_label = format!("+{pct}%  (+{:.0} pt / {:.0} mm)", added_pt, added_mm);

    let target_slots = session.target_slots(page_count);
    let has_existing_crop = target_slots.iter().any(|&slot| {
        app.tab
            .edits
            .current()
            .crop_of(app.tab.edits.current().order.source_at(slot))
            .is_some()
    });

    let divider =
        || container(space().width(1).height(18)).style(move |_| theme::toolbar_divider(palette));

    let scope_btn = |label: String, scope: ExpandScope| {
        let active = session.scope == scope;
        crate::ui::tactile::press_bounce(
            button(text(label).size(12).color(if active {
                palette.on_accent
            } else {
                palette.muted
            }))
            .padding([5, 9])
            .on_press(Message::ExpandScope(scope))
            .style(move |_, status| theme::ghost_button(palette, status, active)),
        )
    };

    let mut scope_row = row![scope_btn(
        lang.pick("当前页", "Current").into(),
        ExpandScope::CurrentPage,
    )]
    .spacing(2)
    .align_y(Center);

    if session.selected_slots.len() > 1 {
        let count = session.selected_slots.len();
        let label = match lang {
            crate::i18n::Language::Zh => format!("已选 {count} 页"),
            crate::i18n::Language::En => format!("{count} selected"),
        };
        scope_row = scope_row.push(scope_btn(label, ExpandScope::SelectedPages));
    }

    if page_count > 1 {
        scope_row = scope_row.push(scope_btn(
            lang.pick("指定页", "Range").into(),
            ExpandScope::PageRange,
        ));
        if session.scope == ExpandScope::PageRange {
            let placeholder = match lang {
                crate::i18n::Language::Zh => format!("如 1-{page_count}"),
                crate::i18n::Language::En => format!("e.g. 1-{page_count}"),
            };
            scope_row = scope_row.push(
                text_input(&placeholder, &session.range_input)
                    .on_input(Message::ExpandRangeInput)
                    .on_submit(Message::ExpandApply)
                    .size(12)
                    .padding([4, 8])
                    .width(96)
                    .style(move |_, status| theme::input(palette, status)),
            );
        }
        scope_row = scope_row.push(scope_btn(
            lang.pick("全部页", "All").into(),
            ExpandScope::AllPages,
        ));
    }

    let dir_btn = |label: &'static str, dir: ExpandDirection| {
        let active = session.direction == dir;
        crate::ui::tactile::press_bounce(
            button(text(label).size(12).color(if active {
                palette.on_accent
            } else {
                palette.muted
            }))
            .padding([5, 8])
            .on_press(Message::ExpandDirection(dir))
            .style(move |_, status| theme::ghost_button(palette, status, active)),
        )
    };

    let dir_row = row![
        dir_btn(lang.pick("向右", "Right"), ExpandDirection::Right),
        dir_btn(lang.pick("向左", "Left"), ExpandDirection::Left),
        dir_btn(lang.pick("向下", "Bottom"), ExpandDirection::Bottom),
        dir_btn(lang.pick("四周", "All sides"), ExpandDirection::AllSides),
    ]
    .spacing(2)
    .align_y(Center);

    let mut presets_row = row![].spacing(3).align_y(Center);
    for preset in PRESET_RATIOS {
        let active = (ratio - preset).abs() < 0.015;
        let label = format!("+{}%", (preset * 100.0).round() as u32);
        presets_row = presets_row.push(crate::ui::tactile::press_bounce(
            button(text(label).size(11).color(if active {
                palette.on_accent
            } else {
                palette.muted
            }))
            .padding([4, 7])
            .on_press(Message::ExpandRatio(preset))
            .style(move |_, status| theme::ghost_button(palette, status, active)),
        ));
    }

    let width_slider = slider(MIN_RATIO..=MAX_RATIO, ratio, Message::ExpandRatio)
        .step(0.01_f32)
        .default(DEFAULT_RATIO)
        .width(120)
        .height(22);

    let can_apply = !target_slots.is_empty();

    let top_row = row![scope_row, divider(), dir_row]
        .spacing(8)
        .align_y(Center);

    let bottom_row =
        row![
            presets_row,
            width_slider,
            text(dims_label)
                .size(11)
                .color(palette.muted)
                .wrapping(text::Wrapping::None),
            divider(),
            crate::ui::tactile::press_bounce(
                button(text(lang.pick("还原原宽", "Restore")).size(12).color(
                    if has_existing_crop {
                        palette.text
                    } else {
                        palette.faint
                    }
                ),)
                .padding([5, 9])
                .on_press_maybe(has_existing_crop.then_some(Message::ExpandReset))
                .style(move |_, status| theme::ghost_button(palette, status, false)),
            ),
            crate::ui::tactile::press_bounce(
                button(
                    text(lang.pick("取消", "Cancel"))
                        .size(12)
                        .color(palette.muted),
                )
                .padding([5, 9])
                .on_press(Message::ExpandCancel)
                .style(move |_, status| theme::ghost_button(palette, status, false)),
            ),
            crate::ui::tactile::press_bounce(
                button(
                    text(lang.pick("应用加宽", "Apply"))
                        .size(12)
                        .font(crate::ui::strong()),
                )
                .padding([5, 13])
                .on_press_maybe(can_apply.then_some(Message::ExpandApply))
                .style(move |_, status| theme::primary_button(palette, status)),
            ),
        ]
        .spacing(8)
        .align_y(Center);

    let capsule = container(column![top_row, bottom_row].spacing(6).align_x(Center))
        .padding([8, 12])
        .style(move |_| theme::solid_capsule(palette));

    Some(
        container(crate::ui::tactile::pop_in(
            iced::Vector::new(0.0, 12.0),
            capsule,
        ))
        .width(Fill)
        .height(Fill)
        .align_x(Center)
        .align_bottom(Fill)
        .padding(iced::Padding {
            bottom: 22.0,
            ..iced::Padding::ZERO
        })
        .into(),
    )
}

#[derive(Default)]
struct OverlayState {
    dragging: Option<(Point, f32)>,
    hovering_handle: bool,
}

struct ExpandOverlay {
    page_rect: Rectangle,
    direction: ExpandDirection,
    ratio: f32,
    palette: Palette,
}

impl ExpandOverlay {
    /// Computes the preview rectangle of the newly added blank margin(s) in viewport px.
    fn expanded_bounds(&self) -> Rectangle {
        let p = self.page_rect;
        let dx = p.width * self.ratio;
        let dy = p.height * self.ratio;
        match self.direction {
            ExpandDirection::Right => {
                Rectangle::new(p.position(), Size::new(p.width + dx, p.height))
            }
            ExpandDirection::Left => {
                Rectangle::new(Point::new(p.x - dx, p.y), Size::new(p.width + dx, p.height))
            }
            ExpandDirection::Bottom => {
                Rectangle::new(p.position(), Size::new(p.width, p.height + dy))
            }
            ExpandDirection::AllSides => {
                let hx = dx * 0.5;
                let hy = dy * 0.5;
                Rectangle::new(
                    Point::new(p.x - hx, p.y - hy),
                    Size::new(p.width + dx, p.height + dy),
                )
            }
        }
    }

    fn handle_rect(&self) -> Rectangle {
        let exp = self.expanded_bounds();
        match self.direction {
            ExpandDirection::Right | ExpandDirection::AllSides => Rectangle::new(
                Point::new(exp.x + exp.width - 10.0, exp.center_y() - 28.0),
                Size::new(20.0, 56.0),
            ),
            ExpandDirection::Left => Rectangle::new(
                Point::new(exp.x - 10.0, exp.center_y() - 28.0),
                Size::new(20.0, 56.0),
            ),
            ExpandDirection::Bottom => Rectangle::new(
                Point::new(exp.center_x() - 28.0, exp.y + exp.height - 10.0),
                Size::new(56.0, 20.0),
            ),
        }
    }

    fn is_horizontal(&self) -> bool {
        !matches!(self.direction, ExpandDirection::Bottom)
    }
}

impl Widget<Message, iced::Theme, iced::Renderer> for ExpandOverlay {
    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<OverlayState>()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(OverlayState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Fill, Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<OverlayState>();
        let origin = layout.bounds().position();
        let local_cursor = cursor
            .position()
            .map(|p| Point::new(p.x - origin.x, p.y - origin.y));
        let handle = self.handle_rect();

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = local_cursor
                    && handle.contains(pos)
                {
                    state.dragging = Some((pos, self.ratio));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some((start_pos, start_ratio)) = state.dragging {
                    if let Some(pos) = local_cursor {
                        let delta = match self.direction {
                            ExpandDirection::Right => {
                                (pos.x - start_pos.x) / self.page_rect.width.max(1.0)
                            }
                            ExpandDirection::Left => {
                                (start_pos.x - pos.x) / self.page_rect.width.max(1.0)
                            }
                            ExpandDirection::Bottom => {
                                (pos.y - start_pos.y) / self.page_rect.height.max(1.0)
                            }
                            ExpandDirection::AllSides => {
                                (pos.x - start_pos.x) * 2.0 / self.page_rect.width.max(1.0)
                            }
                        };
                        let next = (start_ratio + delta).clamp(MIN_RATIO, MAX_RATIO);
                        shell.publish(Message::ExpandRatio(next));
                    }
                    shell.capture_event();
                } else {
                    let over = local_cursor.is_some_and(|p| handle.contains(p));
                    if over != state.hovering_handle {
                        state.hovering_handle = over;
                        shell.request_redraw();
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.dragging.take().is_some() =>
            {
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<OverlayState>();
        if state.dragging.is_some() || state.hovering_handle {
            if self.is_horizontal() {
                mouse::Interaction::ResizingHorizontally
            } else {
                mouse::Interaction::ResizingVertically
            }
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<OverlayState>();
        let bounds = layout.bounds();
        let origin = bounds.position();
        let p = self.page_rect;
        let exp = self.expanded_bounds();
        let accent = if self.palette.is_dark {
            theme::SYSTEM_BLUE_DARK
        } else {
            theme::SYSTEM_BLUE_LIGHT
        };

        let to_win =
            |r: Rectangle| Rectangle::new(Point::new(origin.x + r.x, origin.y + r.y), r.size());

        let margin_fill = Color { a: 0.16, ..accent };

        // Paint only the newly added margin strip(s) outside the original page.
        let mut strips = Vec::new();
        if exp.x + exp.width > p.x + p.width + 0.5 {
            strips.push(Rectangle::new(
                Point::new(p.x + p.width, exp.y),
                Size::new((exp.x + exp.width) - (p.x + p.width), exp.height),
            ));
        }
        if exp.x < p.x - 0.5 {
            strips.push(Rectangle::new(
                Point::new(exp.x, exp.y),
                Size::new(p.x - exp.x, exp.height),
            ));
        }
        if exp.y + exp.height > p.y + p.height + 0.5 {
            strips.push(Rectangle::new(
                Point::new(p.x, p.y + p.height),
                Size::new(p.width, (exp.y + exp.height) - (p.y + p.height)),
            ));
        }
        if exp.y < p.y - 0.5 {
            strips.push(Rectangle::new(
                Point::new(p.x, exp.y),
                Size::new(p.width, p.y - exp.y),
            ));
        }

        for strip in strips {
            renderer.fill_quad(
                Quad {
                    bounds: to_win(strip),
                    border: Border::default(),
                    ..Quad::default()
                },
                margin_fill,
            );
        }

        // Dashed outline of the expanded target canvas + draggable edge pill.
        // Translate the canvas geometry into the widget's window origin so it
        // aligns pixel-for-pixel with `to_win(strip)` and the PDF page.
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let border_path = canvas::Path::rectangle(exp.position(), exp.size());
        frame.stroke(
            &border_path,
            canvas::Stroke {
                width: 1.75,
                style: canvas::Style::Solid(accent),
                line_dash: canvas::LineDash {
                    segments: &[6.0, 4.0],
                    offset: 0,
                },
                ..canvas::Stroke::default()
            },
        );
        renderer.with_translation(iced::Vector::new(origin.x, origin.y), |renderer| {
            renderer.draw_geometry(frame.into_geometry());
        });

        // Interactive outer edge drag handle pill.
        let handle = self.handle_rect();
        let active = state.dragging.is_some() || state.hovering_handle;
        let pill = if self.is_horizontal() {
            Rectangle::new(
                Point::new(handle.center_x() - 4.0, handle.y + 8.0),
                Size::new(8.0, (handle.height - 16.0).max(16.0)),
            )
        } else {
            Rectangle::new(
                Point::new(handle.x + 8.0, handle.center_y() - 4.0),
                Size::new((handle.width - 16.0).max(16.0), 8.0),
            )
        };
        renderer.fill_quad(
            Quad {
                bounds: to_win(pill),
                border: Border {
                    color: Color::WHITE,
                    width: 1.5,
                    radius: 4.0.into(),
                },
                ..Quad::default()
            },
            if active {
                accent
            } else {
                Color { a: 0.9, ..accent }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_page_range_handles_single_ranges_reversed_and_chinese_commas() {
        assert_eq!(
            parse_page_range("1, 3-5，8-6, 99, 0", 10),
            vec![0, 2, 3, 4, 5, 6, 7]
        );
        assert_eq!(format_page_range(&[0, 2, 3, 4, 5, 6, 7]), "1, 3-8");
        assert_eq!(parse_page_range("", 5), Vec::<u32>::new());
    }

    #[test]
    fn expand_session_maps_directions_to_expanded_crop_bounds() {
        let mut s = ExpandSession::new(0, vec![0]);
        s.ratio = 0.40;
        s.direction = ExpandDirection::Right;
        assert_eq!(
            s.to_visual_crop(),
            NormalizedCrop::from_bounds(0.0, 0.0, 1.4, 1.0)
        );
        s.direction = ExpandDirection::Left;
        assert_eq!(
            s.to_visual_crop(),
            NormalizedCrop::from_bounds(-0.4, 0.0, 1.0, 1.0)
        );
        s.direction = ExpandDirection::Bottom;
        assert_eq!(
            s.to_visual_crop(),
            NormalizedCrop::from_bounds(0.0, 0.0, 1.0, 1.4)
        );
        s.direction = ExpandDirection::AllSides;
        assert_eq!(
            s.to_visual_crop(),
            NormalizedCrop::from_bounds(-0.2, -0.2, 1.2, 1.2)
        );
    }
}
