//! Iced `Widget` implementation for `Viewer`: input translation and two-layer draw.

use iced::advanced::graphics::geometry::Renderer as _;
use iced::advanced::image::{self, Renderer as _};
use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse::click;
use iced::advanced::renderer::{self, Quad, Renderer as _};
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::keyboard;
use iced::mouse;
use iced::widget::canvas;
use iced::window;
use iced::{Border, Color, Element, Event, Length, Point, Rectangle, Shadow, Size, Vector, border};

use crate::annotation::AnnotationState;
use crate::app::{EditAnimation, EditKind};
use crate::engine::{Granularity, TILE, TileKey, page_pixels};
use crate::trace;
use crate::ui::order::{EditState, PageOrder};
use crate::ui::theme::Palette;

use super::{CLICK_SLACK, SCROLLBAR_INSET, SCROLLBAR_WIDTH, Viewer, WHEEL_LINE};

/// Raw input from the page view, in viewport coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Interaction {
    Resized(Size),
    PresentationStep(i32),
    Scrolled {
        dx: f32,
        dy: f32,
    },
    TrackpadScrolled {
        dx: f32,
        dy: f32,
    },
    Panned {
        dx: f32,
        dy: f32,
    },
    Zoomed {
        factor: f32,
        at: Point,
    },
    Pressed {
        at: Point,
        granularity: Granularity,
        extend: bool,
    },
    Dragged {
        at: Point,
    },
    Released,
    /// Pressed and released in one place, once: after the [`Released`] of
    /// the same press.
    ///
    /// [`Released`]: Self::Released
    Clicked {
        at: Point,
    },
    ScrolledTo {
        fraction: f32,
    },
    ScrolledXTo {
        fraction: f32,
    },
    ContextMenu {
        at: Point,
        window_at: Point,
    },
    Hovered {
        at: Point,
    },
}

/// Read-only view of annotation state passed into the virtualized page widget.
#[derive(Clone, Copy)]
pub struct AnnotationOverlay<'a> {
    pub state: &'a AnnotationState,
    pub order: &'a PageOrder,
    pub edits: &'a EditState,
    pub hand_tool: bool,
    pub link_picking: bool,
}

#[cfg(test)]
pub fn view<'a, Message: 'a>(
    viewer: &'a Viewer,
    palette: Palette,
    animation: Option<&'a EditAnimation>,
    on_interaction: impl Fn(Interaction) -> Message + 'a,
) -> Element<'a, Message> {
    view_with_annotations(viewer, palette, animation, None, on_interaction)
}

pub fn view_with_annotations<'a, Message: 'a>(
    viewer: &'a Viewer,
    palette: Palette,
    animation: Option<&'a EditAnimation>,
    annotations: Option<AnnotationOverlay<'a>>,
    on_interaction: impl Fn(Interaction) -> Message + 'a,
) -> Element<'a, Message> {
    Element::new(View {
        viewer,
        palette,
        animation,
        annotations,
        on_interaction: Box::new(on_interaction),
    })
}

struct View<'a, Message> {
    viewer: &'a Viewer,
    palette: Palette,
    animation: Option<&'a EditAnimation>,
    annotations: Option<AnnotationOverlay<'a>>,
    on_interaction: Box<dyn Fn(Interaction) -> Message + 'a>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Drag {
    #[default]
    None,
    Select {
        /// Where the press fell, while a release would still make a click
        /// of it.
        click: Option<Point>,
    },
    /// Dragging the vertical scrollbar thumb, grabbed this far below its top.
    Scrollbar {
        grab: f32,
    },
    /// Dragging the bottom horizontal scrollbar thumb, grabbed this far from its left.
    HScrollbar {
        grab: f32,
    },
    Pan {
        last: Point,
        button: mouse::Button,
    },
}

#[derive(Default)]
struct State {
    size: Size,
    modifiers: keyboard::Modifiers,
    drag: Drag,
    last_click: Option<click::Click>,
}

impl<Message> View<'_, Message> {
    fn hand_mode(&self) -> bool {
        !self.viewer.presenting && self.annotations.is_some_and(|o| o.hand_tool)
    }

    fn scroll_fraction(&self, thumb: Rectangle, y: f32, grab: f32) -> f32 {
        let track = self.viewer.viewport.height - 2.0 * SCROLLBAR_INSET - thumb.height;

        if track <= 0.0 {
            0.0
        } else {
            (y - grab - SCROLLBAR_INSET) / track
        }
    }

    fn scroll_x_fraction(&self, thumb: Rectangle, x: f32, grab: f32) -> f32 {
        let right_reserve = if self.viewer.scrollbar().is_some() {
            SCROLLBAR_WIDTH + 2.0 * SCROLLBAR_INSET
        } else {
            SCROLLBAR_INSET
        };
        let track = self.viewer.viewport.width - SCROLLBAR_INSET - right_reserve - thumb.width;

        if track <= 0.0 {
            0.0
        } else {
            (x - grab - SCROLLBAR_INSET) / track
        }
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for View<'_, Message> {
    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<State>()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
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
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let local = |point: Point| Point::new(point.x - bounds.x, point.y - bounds.y);
        let mut publish = |interaction| shell.publish((self.on_interaction)(interaction));

        match event {
            Event::Window(window::Event::RedrawRequested(_)) => {
                trace::mark("first redraw of the page view");

                if state.size != bounds.size() {
                    state.size = bounds.size();
                    publish(Interaction::Resized(bounds.size()));
                }
            }
            Event::Window(window::Event::Unfocused) => {
                if matches!(state.drag, Drag::Pan { .. }) {
                    crate::app::native_window::set_grabbing_cursor(false);
                }
                if state.drag != Drag::None {
                    shell.request_redraw();
                }
                state.drag = Drag::None;
                state.last_click = None;
                state.modifiers = keyboard::Modifiers::default();
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                if state.modifiers != *modifiers {
                    state.modifiers = *modifiers;
                    if self.annotations.is_some_and(|o| o.state.mode_open) {
                        shell.request_redraw();
                    }
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if self.viewer.presenting => {
                state.drag = Drag::None;
                let dy = match *delta {
                    mouse::ScrollDelta::Lines { y, .. } => y * WHEEL_LINE,
                    mouse::ScrollDelta::Pixels { y, .. } => y,
                };
                if dy != 0.0 {
                    publish(Interaction::PresentationStep(if dy < 0.0 { 1 } else { -1 }));
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if matches!(state.drag, Drag::Pan { .. }) {
                    shell.capture_event();
                    return;
                }
                let Some(position) = cursor.position_in(bounds) else {
                    return;
                };

                let is_lines = matches!(delta, mouse::ScrollDelta::Lines { .. });
                let single_page_wheel = self.viewer.page_count() == 1
                    && state.modifiers.is_empty()
                    && matches!(delta, mouse::ScrollDelta::Lines { y, .. } if *y != 0.0);
                let should_zoom = if self.viewer.wheel_zoom_default && is_lines {
                    !state.modifiers.command()
                } else {
                    state.modifiers.command() || single_page_wheel
                };
                if should_zoom {
                    let dy = match *delta {
                        mouse::ScrollDelta::Lines { y, .. } => y * WHEEL_LINE,
                        mouse::ScrollDelta::Pixels { y, .. } => y,
                    };
                    publish(Interaction::Zoomed {
                        factor: (dy / WHEEL_LINE * 0.12).exp(),
                        at: position,
                    });
                } else {
                    let (dx, dy) = match *delta {
                        mouse::ScrollDelta::Lines { x, y } => (
                            x * crate::ui::content_wheel_step(bounds.width),
                            y * crate::ui::content_wheel_step(bounds.height),
                        ),
                        mouse::ScrollDelta::Pixels { x, y } => (x, y),
                    };
                    let (scroll_dx, scroll_dy) = if state.modifiers.shift() {
                        let horizontal = if dx != 0.0 { dx } else { dy };
                        (-horizontal, 0.0)
                    } else {
                        (-dx, -dy)
                    };
                    if is_lines {
                        publish(Interaction::Scrolled {
                            dx: scroll_dx,
                            dy: scroll_dy,
                        });
                    } else {
                        publish(Interaction::TrackpadScrolled {
                            dx: scroll_dx,
                            dy: scroll_dy,
                        });
                    }
                }

                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle))
                if self.viewer.presenting =>
            {
                state.drag = Drag::None;
                state.last_click = None;
                if self.viewer.page_count() > 0 {
                    publish(Interaction::PresentationStep(1));
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle)) => {
                if state.drag != Drag::None || self.viewer.page_count() == 0 {
                    return;
                }
                let Some(position) = cursor.position_over(bounds) else {
                    return;
                };
                state.drag = Drag::Pan {
                    last: position,
                    button: mouse::Button::Middle,
                };
                state.last_click = None;
                crate::app::native_window::set_grabbing_cursor(true);
                publish(Interaction::Panned { dx: 0.0, dy: 0.0 });
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Middle))
                if self.viewer.presenting =>
            {
                state.drag = Drag::None;
                crate::app::native_window::set_grabbing_cursor(false);
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Middle))
                if matches!(
                    state.drag,
                    Drag::Pan {
                        button: mouse::Button::Middle,
                        ..
                    }
                ) =>
            {
                state.drag = Drag::None;
                crate::app::native_window::set_grabbing_cursor(false);
                shell.request_redraw();
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
                if !self.viewer.presenting =>
            {
                let Some(position) = cursor.position_in(bounds) else {
                    return;
                };
                let window_at = cursor
                    .position()
                    .unwrap_or_else(|| Point::new(bounds.x + position.x, bounds.y + position.y));
                publish(Interaction::ContextMenu {
                    at: position,
                    window_at,
                });
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if matches!(state.drag, Drag::Pan { .. }) {
                    shell.capture_event();
                    return;
                }
                let Some(position) = cursor.position_in(bounds) else {
                    return;
                };

                let thumb = self.viewer.scrollbar();
                let in_gutter =
                    position.x >= bounds.width - SCROLLBAR_WIDTH - 2.0 * SCROLLBAR_INSET;
                let hthumb = self.viewer.horizontal_scrollbar();
                let in_h_gutter =
                    position.y >= bounds.height - SCROLLBAR_WIDTH - 2.0 * SCROLLBAR_INSET;

                match (thumb, hthumb) {
                    (Some(thumb), _) if in_gutter => {
                        let grab = if position.y >= thumb.y && position.y <= thumb.y + thumb.height
                        {
                            position.y - thumb.y
                        } else {
                            // Clicking the track jumps the thumb under the cursor.
                            let grab = thumb.height / 2.0;
                            publish(Interaction::ScrolledTo {
                                fraction: self.scroll_fraction(thumb, position.y, grab),
                            });
                            grab
                        };

                        state.drag = Drag::Scrollbar { grab };
                    }
                    (_, Some(hthumb)) if in_h_gutter => {
                        let grab =
                            if position.x >= hthumb.x && position.x <= hthumb.x + hthumb.width {
                                position.x - hthumb.x
                            } else {
                                let grab = hthumb.width / 2.0;
                                publish(Interaction::ScrolledXTo {
                                    fraction: self.scroll_x_fraction(hthumb, position.x, grab),
                                });
                                grab
                            };

                        state.drag = Drag::HScrollbar { grab };
                    }
                    _ if self.hand_mode() => {
                        if self.viewer.page_count() > 0
                            && let Some(win_pos) = cursor.position_over(bounds)
                        {
                            state.drag = Drag::Pan {
                                last: win_pos,
                                button: mouse::Button::Left,
                            };
                            state.last_click = None;
                            crate::app::native_window::set_grabbing_cursor(true);
                            publish(Interaction::Panned { dx: 0.0, dy: 0.0 });
                        }
                    }
                    _ => {
                        let click =
                            click::Click::new(position, mouse::Button::Left, state.last_click);

                        state.last_click = Some(click);
                        state.drag = Drag::Select {
                            click: (click.kind() == click::Kind::Single
                                && !state.modifiers.shift())
                            .then_some(position),
                        };

                        publish(Interaction::Pressed {
                            at: position,
                            granularity: match click.kind() {
                                click::Kind::Single => Granularity::Char,
                                click::Kind::Double => Granularity::Word,
                                click::Kind::Triple => Granularity::Line,
                            },
                            extend: state.modifiers.shift(),
                        });
                    }
                }

                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => match &mut state.drag {
                Drag::Pan { last, .. } => {
                    publish(Interaction::Panned {
                        dx: last.x - position.x,
                        dy: last.y - position.y,
                    });
                    *last = *position;
                    shell.capture_event();
                }
                Drag::Select { click } => {
                    let at = local(*position);

                    if click.is_some_and(|from| from.distance(at) > CLICK_SLACK) {
                        *click = None;
                    }

                    publish(Interaction::Dragged { at });
                }
                Drag::Scrollbar { grab } => {
                    if let Some(thumb) = self.viewer.scrollbar() {
                        publish(Interaction::ScrolledTo {
                            fraction: self.scroll_fraction(thumb, local(*position).y, *grab),
                        });
                    }
                }
                Drag::HScrollbar { grab } => {
                    if let Some(hthumb) = self.viewer.horizontal_scrollbar() {
                        publish(Interaction::ScrolledXTo {
                            fraction: self.scroll_x_fraction(hthumb, local(*position).x, *grab),
                        });
                    }
                }
                Drag::None => {
                    if !self.viewer.presenting
                        && self.annotations.is_some_and(|o| {
                            o.state.is_multipoint_drawing() || o.state.has_hover_targets()
                        })
                        && bounds.contains(*position)
                    {
                        publish(Interaction::Hovered {
                            at: local(*position),
                        });
                    }
                }
            },
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if matches!(
                    state.drag,
                    Drag::Pan {
                        button: mouse::Button::Left,
                        ..
                    }
                ) =>
            {
                state.drag = Drag::None;
                crate::app::native_window::set_grabbing_cursor(false);
                shell.request_redraw();
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if matches!(
                    state.drag,
                    Drag::Select { .. } | Drag::Scrollbar { .. } | Drag::HScrollbar { .. }
                ) =>
            {
                let drag = std::mem::take(&mut state.drag);

                publish(Interaction::Released);

                if let Drag::Select { click: Some(at) } = drag {
                    publish(Interaction::Clicked { at });
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.viewer.cursor_hidden {
            return mouse::Interaction::Hidden;
        }
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();

        match state.drag {
            Drag::Pan { .. } => {
                crate::app::native_window::request_tool_cursor(
                    crate::app::native_window::CustomCursor::Grabbing,
                );
                return mouse::Interaction::Grabbing;
            }
            Drag::Select { click: None } => {
                if let Some(overlay) = self.annotations
                    && !self.viewer.presenting
                    && overlay.state.is_dragging()
                    && let Some(resolved) =
                        overlay.state.hover_cursor_with_mods(None, state.modifiers)
                {
                    crate::app::native_window::request_tool_cursor(resolved.custom);
                    return resolved.interaction;
                }
                return mouse::Interaction::Text;
            }
            Drag::Scrollbar { .. } | Drag::HScrollbar { .. } => return mouse::Interaction::Idle,
            // A press that may yet be a click shows what is under it.
            Drag::Select { click: Some(_) } | Drag::None => {}
        }

        let Some(position) = cursor.position_in(bounds) else {
            return mouse::Interaction::None;
        };

        let in_gutter = self.viewer.scrollbar().is_some()
            && position.x >= bounds.width - SCROLLBAR_WIDTH - 2.0 * SCROLLBAR_INSET;
        let in_h_gutter = self.viewer.horizontal_scrollbar().is_some()
            && position.y >= bounds.height - SCROLLBAR_WIDTH - 2.0 * SCROLLBAR_INSET;

        if in_gutter || in_h_gutter {
            return mouse::Interaction::Idle;
        }

        if self.hand_mode() {
            crate::app::native_window::request_tool_cursor(
                crate::app::native_window::CustomCursor::Grab,
            );
            return mouse::Interaction::Grab;
        }

        if let Some(overlay) = self.annotations
            && !self.viewer.presenting
            && overlay.link_picking
        {
            if self.viewer.is_over_text(position) {
                return mouse::Interaction::Text;
            }
            if self.viewer.page_at_screen(position).is_some() {
                return mouse::Interaction::Pointer;
            }
            return mouse::Interaction::Idle;
        }

        let make_hit = |overlay: &AnnotationOverlay<'_>| {
            self.viewer
                .page_at_screen(position)
                .map(|(page, rect, page_size)| {
                    let source = overlay.order.source_at(page);
                    let rotation = overlay.edits.rotation_of(source);
                    let crop = overlay
                        .edits
                        .crop_of(source)
                        .unwrap_or(crate::engine::NormalizedCrop::FULL);
                    let view = crate::annotation::geometry::PageView::new(
                        rect,
                        Size::new(page_size.width, page_size.height),
                        rotation,
                        crop,
                    );
                    crate::annotation::state::make_page_hit(source, view, position)
                })
        };

        if let Some(overlay) = self.annotations
            && !self.viewer.presenting
            && overlay.state.mode_open
        {
            let hit = make_hit(&overlay);
            let over_text = self.viewer.is_over_text(position);
            if let Some(resolved) = overlay
                .state
                .hover_cursor_for(hit, state.modifiers, over_text)
            {
                crate::app::native_window::request_tool_cursor(resolved.custom);
                return resolved.interaction;
            }
        }

        if let Some(overlay) = self.annotations
            && !self.viewer.presenting
            && let Some(hit) = make_hit(&overlay)
            && (overlay.state.sticky_note_badge_at(hit).is_some()
                || overlay.state.internal_link_at(hit).is_some())
        {
            return mouse::Interaction::Pointer;
        }

        if self.viewer.link_at(position).is_some() {
            mouse::Interaction::Pointer
        } else if self.viewer.is_over_text(position) {
            mouse::Interaction::Text
        } else {
            // In annotation mode, empty canvas/paper uses our dedicated VectorCraft
            // `SelectionArrow` so it matches `SelectionMove`/`SelectionCopy` size
            // identically and gives a clear visual cue that annotation mode is active.
            if let Some(overlay) = self.annotations
                && !self.viewer.presenting
                && overlay.state.mode_open
            {
                crate::app::native_window::request_tool_cursor(
                    crate::app::native_window::CustomCursor::SelectionArrow,
                );
            }
            mouse::Interaction::Idle
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let viewer = self.viewer;
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();

        if viewer.doc.is_none() || viewer.viewport.height <= 0.0 {
            return;
        }

        let origin = Vector::new(bounds.x, bounds.y);
        let scale = viewer.device_scale();
        let device = viewer.scale_factor;
        let top = viewer.scroll_y;
        let bottom = top + viewer.viewport.height as f64;
        let pages = viewer.visible_pages();

        let snapped_bounds = {
            let left = (bounds.x * device).ceil();
            let top = (bounds.y * device).ceil();
            let right = ((bounds.x + bounds.width) * device).floor().max(left);
            let bottom = ((bounds.y + bounds.height) * device).floor().max(top);
            Rectangle {
                x: left / device,
                y: top / device,
                width: (right - left) / device,
                height: (bottom - top) / device,
            }
        };

        renderer.with_layer(bounds, |renderer| {
            for page in pages.clone() {
                let rotating = self
                    .animation
                    .and_then(|animation| animation.rotation(page))
                    .filter(|page| page.has_image());
                if rotating.is_some() {
                    continue;
                }
                let target = viewer.page_rect(page);
                let raw_rect = self
                    .animation
                    .map_or(target, |animation| animation.reader_rect(page, target))
                    + origin;
                let rect_x_px = (raw_rect.x * device).round();
                let rect_y_px = (raw_rect.y * device).round();
                let rect = Rectangle {
                    x: rect_x_px / device,
                    y: rect_y_px / device,
                    width: raw_rect.width,
                    height: raw_rect.height,
                };
                let (cols, rows) = viewer.tile_range(page, scale, top, bottom);
                let tile_at = |col, row, scale: f32| {
                    viewer.tiles.peek(&TileKey {
                        page,
                        scale: scale.to_bits(),
                        col,
                        row,
                    })
                };

                let complete = rows
                    .clone()
                    .all(|row| cols.clone().all(|col| tile_at(col, row, scale).is_some()));

                renderer.fill_quad(
                    Quad {
                        bounds: rect,
                        border: Border::default(),
                        shadow: Shadow {
                            color: self.palette.shadow,
                            offset: Vector::new(0.0, 1.0),
                            blur_radius: 10.0,
                        },
                        snap: true,
                    },
                    Color::WHITE,
                );

                let fallback = if complete {
                    None
                } else {
                    viewer.fallback_scale(page)
                };

                if complete {
                    let (page_width, page_height) = page_pixels(viewer.size(page), scale);
                    let exact_pixel_fit = (rect.width * device - page_width as f32).abs() < 0.5
                        && (rect.height * device - page_height as f32).abs() < 0.5;
                    let filter = if exact_pixel_fit {
                        image::FilterMethod::Nearest
                    } else {
                        image::FilterMethod::Linear
                    };
                    let clip = if exact_pixel_fit {
                        snapped_bounds
                    } else {
                        bounds
                    };

                    for row in rows {
                        for col in cols.clone() {
                            if let Some(tile) = tile_at(col, row, scale) {
                                let x = col as u32 * TILE;
                                let y = row as u32 * TILE;

                                renderer.draw_image(
                                    image::Image::new(tile.handle.clone())
                                        .filter_method(filter)
                                        .snap(true),
                                    Rectangle {
                                        x: (rect_x_px + x as f32) / device,
                                        y: (rect_y_px + y as f32) / device,
                                        width: (page_width - x).min(TILE) as f32 / device,
                                        height: (page_height - y).min(TILE) as f32 / device,
                                    },
                                    clip,
                                );
                            }
                        }
                    }

                    if let Some(overlay) = self.annotations
                        && overlay.state.visible
                    {
                        draw_internal_link_recolors(
                            renderer,
                            viewer,
                            overlay,
                            page,
                            scale,
                            device,
                            rect_x_px,
                            rect_y_px,
                            page_width,
                            page_height,
                            filter,
                            clip,
                        );
                    }
                } else {
                    // Until every visible tile arrives, paint one old page
                    // rather than interleaving old and new tile resolutions.
                    if let Some(thumbnail) = viewer.thumbnails.peek(&page) {
                        renderer.draw_image(image::Image::new(thumbnail.clone()), rect, bounds);
                    }

                    if let Some(stale) = fallback {
                        let (stale_cols, stale_rows) = viewer.tile_range(page, stale, top, bottom);
                        let (stale_width, stale_height) = page_pixels(viewer.size(page), stale);
                        let step_x = rect.width / stale_width as f32;
                        let step_y = rect.height / stale_height as f32;

                        for row in stale_rows {
                            for col in stale_cols.clone() {
                                if let Some(tile) = tile_at(col, row, stale) {
                                    let x = (col as u32 * TILE) as f32;
                                    let y = (row as u32 * TILE) as f32;
                                    let width = (stale_width as f32 - x).min(TILE as f32);
                                    let height = (stale_height as f32 - y).min(TILE as f32);

                                    renderer.draw_image(
                                        image::Image::new(tile.handle.clone()),
                                        Rectangle {
                                            x: rect.x + x * step_x,
                                            y: rect.y + y * step_y,
                                            width: width * step_x,
                                            height: height * step_y,
                                        },
                                        bounds,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        });

        if let Some(animation) = self.animation {
            renderer.with_translation(origin, |renderer| {
                let mut frame = canvas::Frame::new(renderer, bounds.size());
                for page in &animation.pages {
                    if !page.has_image() {
                        continue;
                    }
                    let target = match animation.kind {
                        EditKind::Rotate => {
                            let Some(slot) = page.to_slot.filter(|slot| pages.contains(slot))
                            else {
                                continue;
                            };
                            viewer.page_rect(slot)
                        }
                        EditKind::Delete => page.snapshot.rect,
                    };
                    let transform = animation.transform(page, target);
                    let old = page.snapshot.rect;

                    frame.with_save(|frame| {
                        frame.translate(Vector::new(transform.center.x, transform.center.y));
                        frame.rotate(iced::Radians(transform.angle));
                        frame.scale(transform.scale);
                        frame.translate(Vector::new(-old.center_x(), -old.center_y()));

                        if let Some(thumbnail) = &page.snapshot.thumbnail {
                            frame.draw_image(
                                old,
                                image::Image::new(thumbnail.clone()).opacity(transform.opacity),
                            );
                        }
                        for (bounds, handle) in &page.snapshot.tiles {
                            frame.draw_image(
                                *bounds,
                                image::Image::new(handle.clone())
                                    .opacity(transform.opacity)
                                    .snap(true),
                            );
                        }
                    });
                }
                renderer.draw_geometry(frame.into_geometry());
            });
        }

        // A second layer, so these paint above the page images.
        renderer.with_layer(bounds, |renderer| {
            for page in pages.clone() {
                let target = viewer.page_rect(page);
                let rect = self
                    .animation
                    .map_or(target, |animation| animation.reader_rect(page, target))
                    + origin;
                let size = viewer.size(page);
                let (sx, sy) = (rect.width / size.width, rect.height / size.height);

                let (first, matches) = viewer.matches_on(page);

                for (index, found) in matches.iter().enumerate() {
                    let current = viewer.current == Some(first + index);

                    for highlight in &found.rects {
                        renderer.fill_quad(
                            Quad {
                                bounds: Rectangle {
                                    x: rect.x + highlight.x0 * sx,
                                    y: rect.y + highlight.y0 * sy,
                                    width: highlight.width() * sx,
                                    height: highlight.height() * sy,
                                },
                                border: border::rounded(2.0),
                                ..Quad::default()
                            },
                            if current {
                                self.palette.found_current
                            } else {
                                self.palette.found
                            },
                        );
                    }
                }

                for highlight in viewer.selection_rects(page) {
                    renderer.fill_quad(
                        Quad {
                            bounds: Rectangle {
                                x: rect.x + highlight.x0 * sx,
                                y: rect.y + highlight.y0 * sy,
                                width: highlight.width() * sx,
                                height: highlight.height() * sy,
                            },
                            ..Quad::default()
                        },
                        self.palette.selection,
                    );
                }
            }

            if let Some(overlay) = self.annotations
                && overlay.state.visible
            {
                let mut selected_to_draw = None;
                let show_selection = overlay.state.mode_open && !viewer.presenting;
                let viewport_local = Rectangle::with_size(bounds.size());

                renderer.with_translation(origin, |renderer| {
                    if let Some(animation) = self.animation {
                        for page in &animation.pages {
                            if !page.has_image()
                                || !crate::annotation::render::page_has_content(
                                    overlay.state,
                                    page.source,
                                )
                            {
                                continue;
                            }
                            let target = match animation.kind {
                                EditKind::Rotate => {
                                    let Some(slot) =
                                        page.to_slot.filter(|slot| pages.contains(slot))
                                    else {
                                        continue;
                                    };
                                    viewer.page_rect(slot)
                                }
                                EditKind::Delete => page.snapshot.rect,
                            };
                            let transform = animation.transform(page, target);
                            let old = page.snapshot.rect;
                            let mut frame = canvas::Frame::new(renderer, bounds.size());
                            frame.with_save(|frame| {
                                frame
                                    .translate(Vector::new(transform.center.x, transform.center.y));
                                frame.rotate(iced::Radians(transform.angle));
                                frame.scale(transform.scale);
                                frame.translate(Vector::new(-old.center_x(), -old.center_y()));
                                let old_view = crate::annotation::geometry::PageView::new(
                                    old,
                                    page.old_page_points,
                                    page.old_rotation,
                                    page.old_crop,
                                );
                                crate::annotation::render::draw_page_annotations_unclipped(
                                    frame,
                                    overlay.state,
                                    page.source,
                                    old_view,
                                    false,
                                );
                            });
                            renderer.draw_geometry(frame.into_geometry());
                        }
                    }

                    for page in pages.clone() {
                        if self
                            .animation
                            .and_then(|animation| animation.rotation(page))
                            .is_some_and(crate::app::PageEditAnimation::has_image)
                        {
                            continue;
                        }
                        let target = viewer.page_rect(page);
                        let rect = self
                            .animation
                            .map_or(target, |animation| animation.reader_rect(page, target));
                        // Skip pages outside the viewport (e.g. the previous page sitting
                        // flush at `y + height == 0` after `go_to_page`, or an off-screen
                        // column when zoomed horizontally). Submitting each visible page
                        // and the selection overlay in its own `canvas::Frame` also isolates
                        // their `triangle::Item::Group`s so a sub-pixel clipped mesh can
                        // never hit `iced_wgpu 0.14.0`'s `index_offset` desync bug.
                        if rect.intersection(&viewport_local).is_none() {
                            continue;
                        }
                        let source = overlay.order.source_at(page);
                        if !crate::annotation::render::page_has_content(overlay.state, source) {
                            continue;
                        }
                        let rotation = overlay.edits.rotation_of(source);
                        let crop = overlay
                            .edits
                            .crop_of(source)
                            .unwrap_or(crate::engine::NormalizedCrop::FULL);
                        let size = viewer.size(page);
                        let page_points = Size::new(size.width, size.height);
                        let view = crate::annotation::geometry::PageView::new(
                            rect,
                            page_points,
                            rotation,
                            crop,
                        );
                        let mut page_frame = canvas::Frame::new(renderer, bounds.size());
                        if let Some(selected) = crate::annotation::render::draw_page_annotations(
                            &mut page_frame,
                            overlay.state,
                            source,
                            view,
                            show_selection,
                        ) {
                            selected_to_draw = Some((selected, view));
                        }
                        renderer.draw_geometry(page_frame.into_geometry());
                    }

                    if let Some((selected, view)) = selected_to_draw {
                        let mut selection_frame = canvas::Frame::new(renderer, bounds.size());
                        crate::annotation::render::draw_selection_overlay(
                            &mut selection_frame,
                            selected,
                            view,
                            overlay.state.active_tool == crate::annotation::tool::ToolId::Scale,
                        );
                        renderer.draw_geometry(selection_frame.into_geometry());
                    }
                });
            }

            if let Some(thumb) = viewer.scrollbar() {
                let engaged = matches!(state.drag, Drag::Scrollbar { .. })
                    || cursor.position_in(bounds).is_some_and(|position| {
                        position.x >= bounds.width - SCROLLBAR_WIDTH - 2.0 * SCROLLBAR_INSET
                    });

                renderer.fill_quad(
                    Quad {
                        bounds: thumb + origin,
                        border: border::rounded(SCROLLBAR_WIDTH / 2.0),
                        ..Quad::default()
                    },
                    Color {
                        a: self.palette.scrollbar.a * if engaged { 1.7 } else { 1.0 },
                        ..self.palette.scrollbar
                    },
                );
            }

            if let Some(hthumb) = viewer.horizontal_scrollbar() {
                let engaged = matches!(state.drag, Drag::HScrollbar { .. })
                    || cursor.position_in(bounds).is_some_and(|position| {
                        position.y >= bounds.height - SCROLLBAR_WIDTH - 2.0 * SCROLLBAR_INSET
                    });

                renderer.fill_quad(
                    Quad {
                        bounds: hthumb + origin,
                        border: border::rounded(SCROLLBAR_WIDTH / 2.0),
                        ..Quad::default()
                    },
                    Color {
                        a: self.palette.scrollbar.a * if engaged { 1.7 } else { 1.0 },
                        ..self.palette.scrollbar
                    },
                );
            }
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct LinkRecolorKey {
    doc_id: u64,
    page: u32,
    scale_bits: u32,
    ann_id: u64,
    quad_idx: usize,
    px0: u32,
    py0: u32,
    px1: u32,
    py1: u32,
    color_rgb: [u8; 3],
    opacity_u8: u8,
}

static LINK_RECOLOR_CACHE: std::sync::LazyLock<
    std::sync::Mutex<lru::LruCache<LinkRecolorKey, image::Handle>>,
> = std::sync::LazyLock::new(|| {
    std::sync::Mutex::new(lru::LruCache::new(std::num::NonZeroUsize::new(64).unwrap()))
});

/// Composites Screen-blended text recolor patches (`InternalLink` and
/// `TextMarkupKind::TextColor`) directly over the rendered page tiles:
/// white paper stays 100% transparent while dark glyphs take on the chosen color.
#[allow(clippy::too_many_arguments)]
fn draw_internal_link_recolors(
    renderer: &mut iced::Renderer,
    viewer: &Viewer,
    overlay: AnnotationOverlay<'_>,
    page: u32,
    scale: f32,
    device: f32,
    rect_x_px: f32,
    rect_y_px: f32,
    page_width: u32,
    page_height: u32,
    filter: image::FilterMethod,
    clip: Rectangle,
) {
    use crate::annotation::model::{Shape, TextMarkupKind};

    let source = overlay.order.source_at(page);
    let Some(list) = overlay.state.page_annotations(source) else {
        return;
    };
    let has_recolors = list.iter().any(|ann| {
        matches!(
            ann.shape,
            Shape::InternalLink { .. }
                | Shape::Highlight {
                    kind: TextMarkupKind::TextColor,
                    ..
                }
        )
    });
    if !has_recolors || page_width == 0 || page_height == 0 {
        return;
    }

    let doc_id = viewer.doc.as_ref().map_or(0, |d| d.id);
    let rotation = overlay.edits.rotation_of(source);
    let crop = overlay
        .edits
        .crop_of(source)
        .unwrap_or(crate::engine::NormalizedCrop::FULL);
    let page_size = viewer.size(page);
    let pixel_rect = Rectangle::new(
        Point::ORIGIN,
        Size::new(page_width as f32, page_height as f32),
    );
    let pixel_view = crate::annotation::geometry::PageView::new(
        pixel_rect,
        Size::new(page_size.width, page_size.height),
        rotation,
        crop,
    );
    let scale_bits = scale.to_bits();

    let screen_u8 = |base: u8, blend: u8, op_u8: u8| -> u8 {
        let screened =
            255 - (((255 - u32::from(base)) * (255 - u32::from(blend)) + 127) / 255) as u8;
        if op_u8 == 255 {
            screened
        } else {
            let b = u32::from(base);
            let s = u32::from(screened);
            (b + ((s - b) * u32::from(op_u8) + 127) / 255) as u8
        }
    };

    for ann in list {
        let quads = match &ann.shape {
            Shape::InternalLink { quads, .. }
            | Shape::Highlight {
                quads,
                kind: TextMarkupKind::TextColor,
            } => quads,
            _ => continue,
        };
        let cr = (ann.style.color[0].clamp(0.0, 1.0) * 255.0).round() as u8;
        let cg = (ann.style.color[1].clamp(0.0, 1.0) * 255.0).round() as u8;
        let cb = (ann.style.color[2].clamp(0.0, 1.0) * 255.0).round() as u8;
        let op_u8 = (ann.style.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;

        for (quad_idx, &(qa, qb)) in quads.iter().enumerate() {
            let p0 = pixel_view.paper_norm_to_screen(qa);
            let p1 = pixel_view.paper_norm_to_screen(qb);
            let px0 = (p0.x.min(p1.x).floor().max(0.0) as u32).min(page_width);
            let py0 = (p0.y.min(p1.y).floor().max(0.0) as u32).min(page_height);
            let px1 = (p0.x.max(p1.x).ceil().max(0.0) as u32).min(page_width);
            let py1 = (p0.y.max(p1.y).ceil().max(0.0) as u32).min(page_height);
            if px1 <= px0 || py1 <= py0 {
                continue;
            }
            let w = px1 - px0;
            let h = py1 - py0;
            if w > 4096 || h > 4096 {
                continue;
            }

            let key = LinkRecolorKey {
                doc_id,
                page,
                scale_bits,
                ann_id: ann.id.0,
                quad_idx,
                px0,
                py0,
                px1,
                py1,
                color_rgb: [cr, cg, cb],
                opacity_u8: op_u8,
            };

            let cached_handle = LINK_RECOLOR_CACHE
                .lock()
                .ok()
                .and_then(|mut cache| cache.get(&key).cloned());

            let handle = if let Some(h) = cached_handle {
                h
            } else {
                let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
                let mut sampled_any = false;

                let c0 = (px0 / TILE) as u16;
                let c1 = ((px1 - 1) / TILE) as u16;
                let r0 = (py0 / TILE) as u16;
                let r1 = ((py1 - 1) / TILE) as u16;

                for trow in r0..=r1 {
                    let ty0 = u32::from(trow) * TILE;
                    for tcol in c0..=c1 {
                        let tx0 = u32::from(tcol) * TILE;
                        let Some(tile) = viewer.tiles.peek(&TileKey {
                            page,
                            scale: scale_bits,
                            col: tcol,
                            row: trow,
                        }) else {
                            continue;
                        };
                        let image::Handle::Rgba {
                            width: tw,
                            height: th,
                            pixels,
                            ..
                        } = &tile.handle
                        else {
                            continue;
                        };
                        let ix0 = px0.max(tx0);
                        let iy0 = py0.max(ty0);
                        let ix1 = px1.min(tx0 + *tw);
                        let iy1 = py1.min(ty0 + *th);
                        if ix1 <= ix0 || iy1 <= iy0 {
                            continue;
                        }
                        sampled_any = true;
                        let src_bytes: &[u8] = pixels.as_ref();
                        for py in iy0..iy1 {
                            let sy = (py - ty0) as usize;
                            let dy = (py - py0) as usize;
                            for px in ix0..ix1 {
                                let sx = (px - tx0) as usize;
                                let dx = (px - px0) as usize;
                                let si = (sy * (*tw as usize) + sx) * 4;
                                let di = (dy * (w as usize) + dx) * 4;
                                if si + 3 < src_bytes.len() && di + 3 < rgba.len() {
                                    rgba[di] = screen_u8(src_bytes[si], cr, op_u8);
                                    rgba[di + 1] = screen_u8(src_bytes[si + 1], cg, op_u8);
                                    rgba[di + 2] = screen_u8(src_bytes[si + 2], cb, op_u8);
                                    rgba[di + 3] = src_bytes[si + 3];
                                }
                            }
                        }
                    }
                }

                if !sampled_any {
                    continue;
                }
                let built = image::Handle::from_rgba(w, h, rgba);
                if let Ok(mut cache) = LINK_RECOLOR_CACHE.lock() {
                    cache.put(key, built.clone());
                }
                built
            };

            renderer.draw_image(
                image::Image::new(handle).filter_method(filter).snap(true),
                Rectangle {
                    x: (rect_x_px + px0 as f32) / device,
                    y: (rect_y_px + py0 as f32) / device,
                    width: w as f32 / device,
                    height: h as f32 / device,
                },
                clip,
            );
        }
    }
}
