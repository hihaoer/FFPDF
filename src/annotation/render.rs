//! Vector annotation renderer drawn onto an `iced::widget::canvas::Frame`.
//!
//! Renders committed annotations per visible page, live in-flight draw previews,
//! Area Type box previews, and Illustrator-style selection bounding boxes, 8 handles,
//! and VectorCraft's Point/Area Type conversion widget circle.

use iced::widget::canvas::{Frame, LineCap, LineDash, LineJoin, Path, Stroke, Text as CanvasText};
use iced::{Color, Point, Rectangle, Size};

use super::bbox::Handle;
use super::bubble;
use super::geometry::{PageView, PaperFrame, VisPoint};
use super::interaction::{TextEditTarget, bubble_tail_info, live_bubble_edit_rect};
use super::model::{
    AnchorSide, Annotation, PageSourceId, RectBorderStyle, Shape, TextKind, TextMarkupKind,
    anchor_point_on_rect, margin_note_card_layout, margin_note_highlight_handles,
    margin_note_leader_geometry, rgba_with_opacity, sticky_note_badge_rect,
};
use super::paths;
use super::state::AnnotationState;

/// Canonical PDF-canvas selection blue (`#007AFF`), shared with the UI theme.
const SELECTION_BLUE: Color = crate::ui::theme::SYSTEM_BLUE_LIGHT;
/// Keynote/Figma-style callout tail handle amber (`#F59E0B`).
const TAIL_HANDLE_AMBER: Color = Color::from_rgb(0.961, 0.620, 0.043);
const HANDLE_SIZE: f32 = 6.5;

/// Returns `true` when `source` has at least one annotation, live preview, or
/// active bubble backdrop to render on screen.
pub fn page_has_content(state: &AnnotationState, source: PageSourceId) -> bool {
    if !state.visible {
        return false;
    }
    state
        .page_annotations(source)
        .is_some_and(|list| !list.is_empty())
        || state.preview_on(source).is_some()
        || state.multipoint_draft_on(source).is_some()
        || state.area_text_preview_on(source).is_some()
        || state
            .active_text_edit()
            .is_some_and(|edit| edit.source == source)
}

/// Draws all visible annotations for a single page inside `frame` without
/// installing an inner `with_clip`, so callers driving a rotation/delete
/// animation can inherit their outer transform matrix intact.
pub fn draw_page_annotations_unclipped<'a>(
    frame: &mut Frame,
    state: &'a AnnotationState,
    source: PageSourceId,
    view: PageView,
    show_selection: bool,
) -> Option<&'a Annotation> {
    if !state.visible {
        return None;
    }

    let editing_text_id = state.active_text_edit().and_then(|e| e.editing_id);
    let selected_id = show_selection.then(|| state.selected_on(source)).flatten();
    let mut selected_ann = None;

    view.with_canvas_transform(frame, |frame, paper| {
        if let Some(list) = state.page_annotations(source) {
            for ann in list {
                // Skip static text currently shadowed by the live inline IME editor.
                if editing_text_id == Some(ann.id) {
                    continue;
                }
                draw_annotation(frame, ann, paper);
                if selected_id == Some(ann.id) {
                    selected_ann = Some(ann);
                }
            }
        }
        if let Some(preview) = state.preview_on(source) {
            draw_annotation(frame, preview, paper);
        }
        if let Some(draft) = state.multipoint_draft_on(source) {
            draw_multipoint_draft(frame, draft, paper);
        }
        if let Some(area_rect) = state.area_text_preview_on(source) {
            let tl = paper.vis_to_screen(VisPoint::new(area_rect.x0, area_rect.y0));
            let br = paper.vis_to_screen(VisPoint::new(area_rect.x1, area_rect.y1));
            let size = Size::new((br.x - tl.x).max(1.0), (br.y - tl.y).max(1.0));
            frame.fill_rectangle(
                tl,
                size,
                Color {
                    a: 0.06,
                    ..SELECTION_BLUE
                },
            );
            frame.stroke(
                &Path::rectangle(tl, size),
                Stroke::default()
                    .with_width(1.25)
                    .with_color(SELECTION_BLUE),
            );
        }
    });

    selected_ann
}

/// Draws all visible annotations for a single page inside `frame`, clipped to
/// `view.rect`, and returns the selected annotation on this page (if any) so its
/// selection box & handles can be painted cleanly above the page clip.
pub fn draw_page_annotations<'a>(
    frame: &mut Frame,
    state: &'a AnnotationState,
    source: PageSourceId,
    view: PageView,
    show_selection: bool,
) -> Option<&'a Annotation> {
    if !state.visible {
        return None;
    }

    let mut selected_ann = None;
    frame.with_clip(view.rect, |frame| {
        selected_ann = draw_page_annotations_unclipped(frame, state, source, view, show_selection);
        // Live breathing bubble card & concave tail drawn beneath the transparent `text_editor`
        // in upright screen space so it aligns with the horizontal IME overlay.
        if let Some(edit) = state.active_text_edit()
            && edit.source == source
        {
            if let Some((body_rect, tail, metrics)) = live_bubble_edit_rect(edit, view) {
                bubble::draw_bubble_backdrop(frame, body_rect, tail, metrics.font_px, edit.style);
            } else if let TextEditTarget::MarginNote {
                quads,
                box_a,
                box_b,
                control_points,
                highlight_side,
                box_side,
            } = &edit.target
            {
                let live_text = edit.content.text();
                view.with_canvas_transform(frame, |frame, paper| {
                    draw_margin_note(
                        frame,
                        quads,
                        *box_a,
                        *box_b,
                        control_points,
                        *highlight_side,
                        *box_side,
                        &live_text,
                        edit.style,
                        paper,
                        false,
                    );
                });
            } else if let TextEditTarget::StickyNote { quads, anchor } = &edit.target {
                view.with_canvas_transform(frame, |frame, paper| {
                    draw_sticky_note(frame, quads, *anchor, edit.style, paper);
                });
            }
        }
    });

    selected_ann
}

/// Draws committed annotations for `source` directly in thumbnail `view`
/// coordinates without an inner `with_clip` (for animated thumbnails whose
/// outer `frame` carries a rotation/scale transform).
pub fn draw_thumbnail_annotations_unclipped(
    frame: &mut Frame,
    state: &AnnotationState,
    source: PageSourceId,
    view: PageView,
) -> bool {
    if !state.visible
        || view.rect.width < 1.0
        || view.rect.height < 1.0
        || view.page_points.width <= 0.0
        || view.page_points.height <= 0.0
    {
        return false;
    }
    let Some(list) = state.page_annotations(source) else {
        return false;
    };
    if list.is_empty() {
        return false;
    }
    view.with_canvas_transform(frame, |frame, paper| {
        for ann in list {
            draw_thumbnail_annotation(frame, ann, paper);
        }
    });
    true
}

/// Draws committed annotations for `source` directly in thumbnail `view`
/// coordinates, clipped strictly to `view.rect` (used by Sidebar & Organizer).
///
/// Must be submitted inside a dedicated `renderer.with_layer` above the base
/// PDF thumbnail images so vector meshes render on top of `draw_image`.
pub fn draw_thumbnail_annotations(
    frame: &mut Frame,
    state: &AnnotationState,
    source: PageSourceId,
    view: PageView,
) -> bool {
    if !state.visible
        || view.rect.width < 1.0
        || view.rect.height < 1.0
        || view.page_points.width <= 0.0
        || view.page_points.height <= 0.0
    {
        return false;
    }
    let Some(list) = state.page_annotations(source) else {
        return false;
    };
    if list.is_empty() {
        return false;
    }
    frame.with_clip(view.rect, |frame| {
        let _ = draw_thumbnail_annotations_unclipped(frame, state, source, view);
    });
    true
}

fn draw_thumbnail_annotation(frame: &mut Frame, ann: &Annotation, paper: PaperFrame) {
    if ann.rotation.abs() > 1e-5 && ann.supports_rotation() {
        let center = if matches!(ann.shape, Shape::Bubble { .. }) {
            let page_tf = PaperFrame::identity(
                Rectangle::new(Point::ORIGIN, paper.page_points),
                paper.page_points,
            );
            let b = ann.visual_bounds(page_tf, paper.page_points);
            let sx = paper.rect.width / paper.page_points.width;
            let sy = paper.rect.height / paper.page_points.height;
            let c = page_tf.vis_to_screen(b.center());
            Point::new(paper.rect.x + c.x * sx, paper.rect.y + c.y * sy)
        } else {
            paper.vis_to_screen(ann.visual_bounds(paper, paper.page_points).center())
        };
        frame.with_save(|frame| {
            frame.translate(iced::Vector::new(center.x, center.y));
            frame.rotate(ann.rotation);
            frame.translate(iced::Vector::new(-center.x, -center.y));
            draw_thumbnail_annotation_local(frame, ann, paper);
        });
    } else {
        draw_thumbnail_annotation_local(frame, ann, paper);
    }
}

fn draw_thumbnail_annotation_local(frame: &mut Frame, ann: &Annotation, paper: PaperFrame) {
    let style = ann.style;
    let picture = paper.rect;
    let page_points = paper.page_points;
    match &ann.shape {
        Shape::Text {
            anchor,
            kind,
            content,
        } => {
            if content.is_empty() {
                return;
            }
            let stroke_color = rgba_with_opacity(style.color, style.opacity);
            let font_px = paper.stroke_px(style.font_size).max(2.0);
            let line_h = style.line_height.max(1.0);
            match *kind {
                TextKind::Point => {
                    let pos = paper.norm_to_screen(*anchor);
                    let max_w = (picture.x + picture.width - pos.x).max(font_px);
                    frame.fill_text(CanvasText {
                        content: content.clone(),
                        position: pos,
                        max_width: max_w,
                        color: stroke_color,
                        size: font_px.into(),
                        line_height: iced::widget::text::LineHeight::Relative(line_h),
                        font: crate::ui::font(),
                        shaping: iced::widget::text::Shaping::Advanced,
                        ..CanvasText::default()
                    });
                }
                TextKind::Area { end } => {
                    let p0 = paper.norm_to_screen(*anchor);
                    let p1 = paper.norm_to_screen(end);
                    let tl = Point::new(p0.x.min(p1.x), p0.y.min(p1.y));
                    let size = Size::new(
                        (p1.x - p0.x).abs().max(font_px),
                        (p1.y - p0.y).abs().max(font_px * line_h),
                    );
                    if Rectangle::new(tl, size).intersection(&picture).is_none() {
                        return;
                    }
                    frame.fill_text(CanvasText {
                        content: content.clone(),
                        position: tl,
                        max_width: size.width,
                        color: stroke_color,
                        size: font_px.into(),
                        line_height: iced::widget::text::LineHeight::Relative(line_h),
                        font: crate::ui::font(),
                        shaping: iced::widget::text::Shaping::Advanced,
                        ..CanvasText::default()
                    });
                }
            }
        }
        Shape::Bubble { tail, content, .. } => {
            let page_tf =
                PaperFrame::identity(Rectangle::new(Point::ORIGIN, page_points), page_points);
            let b = ann.visual_bounds(page_tf, page_points);
            let p0 = page_tf.vis_to_screen(VisPoint::new(b.x0, b.y0));
            let p1 = page_tf.vis_to_screen(VisPoint::new(b.x1, b.y1));
            let sx = picture.width / page_points.width;
            let sy = picture.height / page_points.height;
            let body = Rectangle::new(
                Point::new(picture.x + p0.x * sx, picture.y + p0.y * sy),
                Size::new(((p1.x - p0.x) * sx).max(4.0), ((p1.y - p0.y) * sy).max(4.0)),
            );
            let font_px = paper.stroke_px(style.font_size);
            let metrics = bubble::BubbleMetrics::for_font(font_px.max(1.0));
            let bp = bubble::BubblePalette::from_style(style);
            let path = bubble::build_bubble_path(body, *tail, metrics, 0.0);
            frame.fill(&path, bp.bg);
            frame.stroke(
                &path,
                Stroke::default().with_width(0.75).with_color(bp.border),
            );
            if !content.is_empty() && font_px >= 2.0 && body.width > 6.0 && body.height > 4.0 {
                let pad_x = (body.width * 0.12).min(4.0);
                let pad_y = (body.height * 0.14).min(3.0);
                let text_rect = Rectangle::new(
                    Point::new(body.x + pad_x, body.y + pad_y),
                    Size::new(
                        (body.width - pad_x * 2.0).max(1.0),
                        (body.height - pad_y * 2.0).max(1.0),
                    ),
                );
                if text_rect.intersection(&picture).is_some() {
                    frame.fill_text(CanvasText {
                        content: content.clone(),
                        position: text_rect.position(),
                        max_width: text_rect.width,
                        color: bp.text,
                        size: font_px.into(),
                        line_height: iced::widget::text::LineHeight::Relative(1.35),
                        font: crate::ui::font(),
                        shaping: iced::widget::text::Shaping::Advanced,
                        ..CanvasText::default()
                    });
                }
            }
        }
        _ => {
            draw_annotation_local(frame, ann, paper);
        }
    }
}

/// Draws the Illustrator selection bounding box, 8 handles, and VectorCraft's
/// Point/Area Type conversion widget circle unclipped over the page.
/// When `allow_point_text_box` is `true` (`ToolId::Scale`), Point Type also
/// displays its 8 resize handles so its font size can be scaled interactively.
pub fn draw_selection_overlay(
    frame: &mut Frame,
    ann: &Annotation,
    view: PageView,
    allow_point_text_box: bool,
) {
    view.with_canvas_transform(frame, |frame, paper| {
        if ann.rotation.abs() > 1e-5 && ann.supports_rotation() {
            let center = paper.vis_to_screen(ann.visual_bounds(paper, paper.page_points).center());
            frame.with_save(|frame| {
                frame.translate(iced::Vector::new(center.x, center.y));
                frame.rotate(ann.rotation);
                frame.translate(iced::Vector::new(-center.x, -center.y));
                draw_selection_overlay_local(frame, ann, paper, allow_point_text_box);
            });
        } else {
            draw_selection_overlay_local(frame, ann, paper, allow_point_text_box);
        }
    });
}

fn draw_selection_overlay_local(
    frame: &mut Frame,
    ann: &Annotation,
    tf: PaperFrame,
    allow_point_text_box: bool,
) {
    let page_points = tf.page_points;
    let outline_stroke = Stroke::default().with_width(1.0).with_color(SELECTION_BLUE);

    match &ann.shape {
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
            let mut pts = Vec::with_capacity(control_points.len() + 2);
            pts.push(tf.norm_to_screen(*start));
            pts.extend(control_points.iter().map(|p| tf.norm_to_screen(*p)));
            pts.push(tf.norm_to_screen(*end));

            if control_points.is_empty() {
                frame.stroke(&Path::line(pts[0], pts[1]), outline_stroke);
            } else {
                let curve = paths::canvas_path(|sink| paths::emit_catmull_rom(sink, &pts, false));
                frame.stroke(&curve, outline_stroke);
            }

            // Virtual `+` midpoint handles along each segment for adding curve anchors.
            for mid in paths::catmull_rom_segment_midpoints(&pts, false) {
                draw_insert_anchor_handle(frame, mid);
            }
            // Existing interior curve control points.
            for &cp in &pts[1..pts.len() - 1] {
                draw_control_point_handle(frame, cp);
            }
            // Start & end endpoint squares.
            draw_handle_square(frame, pts[0]);
            draw_handle_square(frame, *pts.last().unwrap());
        }
        Shape::Polygon { points, .. } | Shape::Curve { points, .. } => {
            let bounds = ann.visual_bounds(tf, page_points);
            draw_eight_handle_box(frame, bounds, tf, outline_stroke);
            for pt in points {
                draw_control_point_handle(frame, tf.norm_to_screen(*pt));
            }
        }
        Shape::Rect { .. }
        | Shape::Ellipse { .. }
        | Shape::Freehand { .. }
        | Shape::Image { .. } => {
            let bounds = ann.visual_bounds(tf, page_points);
            draw_eight_handle_box(frame, bounds, tf, outline_stroke);
        }
        Shape::MarginNote {
            quads,
            box_a,
            box_b,
            content,
            control_points,
            highlight_side,
            box_side,
        } => {
            let bounds = ann.visual_bounds(tf, page_points);
            draw_eight_handle_box(frame, bounds, tf, outline_stroke);
            let (card, _, _) = margin_note_card_layout(*box_a, *box_b, content, ann.style, tf);

            // Highlight span resize bar handles at leading & trailing edges.
            if let Some((st, sb, et, eb)) = margin_note_highlight_handles(quads, tf) {
                let draw_bar = |frame: &mut Frame, top: Point, bot: Point, knob_top: bool| {
                    frame.stroke(
                        &Path::line(top, bot),
                        Stroke::default().with_width(2.0).with_color(SELECTION_BLUE),
                    );
                    let knob = if knob_top { top } else { bot };
                    let dot = Path::circle(knob, 3.8);
                    frame.fill(&dot, Color::WHITE);
                    frame.stroke(
                        &dot,
                        Stroke::default().with_width(1.5).with_color(SELECTION_BLUE),
                    );
                };
                draw_bar(frame, st, sb, true);
                draw_bar(frame, et, eb, false);
            }

            if let Some(leader) = margin_note_leader_geometry(
                quads,
                card,
                control_points,
                *highlight_side,
                *box_side,
                tf,
            ) {
                // Subtle 4-way snap target hints on both highlight bounds and comment card.
                for rect in [leader.highlight_bounds, card] {
                    for side in AnchorSide::ALL_EXPLICIT {
                        let p = anchor_point_on_rect(rect, side);
                        let hint = Path::circle(p, 2.6);
                        frame.fill(
                            &hint,
                            Color {
                                a: 0.45,
                                ..Color::WHITE
                            },
                        );
                        frame.stroke(
                            &hint,
                            Stroke::default().with_width(0.9).with_color(Color {
                                a: 0.55,
                                ..TAIL_HANDLE_AMBER
                            }),
                        );
                    }
                }
                // Virtual `+` midpoint handles along leader to add curve anchors.
                for mid in leader.segment_midpoints() {
                    draw_insert_anchor_handle(frame, mid);
                }
                // Existing interior curve control points.
                for &cp in &leader.control_points {
                    draw_control_point_handle(frame, cp);
                }
                // Draggable endpoint dots (highlight side & card side).
                for pt in [leader.start, leader.end] {
                    let dot = Path::circle(pt, 4.8);
                    frame.fill(&dot, TAIL_HANDLE_AMBER);
                    frame.stroke(
                        &dot,
                        Stroke::default().with_width(1.5).with_color(Color::WHITE),
                    );
                }
            }
        }
        Shape::Highlight { quads, .. } | Shape::InternalLink { quads, .. } => {
            let unit_px = tf.stroke_px(1.0);
            for (rect, radius) in paths::highlight_quads_screen(quads, tf, unit_px) {
                frame.stroke(&rounded_rect_path(rect, radius), outline_stroke);
            }
        }
        Shape::StickyNote { anchor, .. } => {
            let badge = sticky_note_badge_rect(*anchor, tf);
            let pad = 2.5;
            let outline = Rectangle::new(
                Point::new(badge.x - pad, badge.y - pad),
                Size::new(badge.width + pad * 2.0, badge.height + pad * 2.0),
            );
            frame.stroke(&rounded_rect_path(outline, 4.0), outline_stroke);
        }
        Shape::Text { .. } => {
            let _ = allow_point_text_box;
            let bounds = ann.visual_bounds(tf, page_points);
            // Always expose all 8 surrounding resize handles (PowerPoint-style)
            // so both clicked and dragged text boxes can be widened/tallened freely.
            draw_eight_handle_box(frame, bounds, tf, outline_stroke);
        }
        Shape::Bubble { .. } => {
            let bounds = ann.visual_bounds(tf, page_points);
            draw_eight_handle_box(frame, bounds, tf, outline_stroke);
            if let Some((_, tip_vis, _)) = bubble_tail_info(ann, tf, page_points) {
                let tip = tf.vis_to_screen(tip_vis);
                draw_tail_diamond(frame, tip);
            }
        }
    }
}

fn draw_tail_diamond(frame: &mut Frame, center: Point) {
    let r = 5.0;
    let diamond = Path::new(|b| {
        b.move_to(Point::new(center.x, center.y - r));
        b.line_to(Point::new(center.x + r, center.y));
        b.line_to(Point::new(center.x, center.y + r));
        b.line_to(Point::new(center.x - r, center.y));
        b.close();
    });
    frame.fill(&diamond, TAIL_HANDLE_AMBER);
    frame.stroke(
        &diamond,
        Stroke::default().with_width(1.4).with_color(Color::WHITE),
    );
}

fn draw_eight_handle_box(
    frame: &mut Frame,
    bounds: super::geometry::VisRect,
    tf: PaperFrame,
    outline_stroke: Stroke<'_>,
) {
    let tl = tf.vis_to_screen(VisPoint::new(bounds.x0, bounds.y0));
    let br = tf.vis_to_screen(VisPoint::new(bounds.x1, bounds.y1));
    let size = Size::new((br.x - tl.x).max(0.5), (br.y - tl.y).max(0.5));
    frame.stroke(&Path::rectangle(tl, size), outline_stroke);

    for handle in Handle::ALL {
        let p = tf.vis_to_screen(handle.pos(bounds));
        draw_handle_square(frame, p);
    }
}

fn draw_handle_square(frame: &mut Frame, center: Point) {
    let half = HANDLE_SIZE * 0.5;
    let rect = Rectangle::new(
        Point::new(center.x - half, center.y - half),
        Size::new(HANDLE_SIZE, HANDLE_SIZE),
    );
    frame.fill_rectangle(rect.position(), rect.size(), Color::WHITE);
    frame.stroke(
        &Path::rectangle(rect.position(), rect.size()),
        Stroke::default()
            .with_width(1.25)
            .with_color(SELECTION_BLUE),
    );
}

fn draw_control_point_handle(frame: &mut Frame, center: Point) {
    let circle = Path::circle(center, 4.5);
    frame.fill(&circle, SELECTION_BLUE);
    frame.stroke(
        &circle,
        Stroke::default().with_width(1.4).with_color(Color::WHITE),
    );
}

fn draw_insert_anchor_handle(frame: &mut Frame, center: Point) {
    let circle = Path::circle(center, 5.2);
    frame.fill(
        &circle,
        Color {
            a: 0.88,
            ..Color::WHITE
        },
    );
    frame.stroke(
        &circle,
        Stroke::default().with_width(1.1).with_color(Color {
            a: 0.72,
            ..SELECTION_BLUE
        }),
    );
    let r = 2.6;
    let plus = Path::new(|b| {
        b.move_to(Point::new(center.x - r, center.y));
        b.line_to(Point::new(center.x + r, center.y));
        b.move_to(Point::new(center.x, center.y - r));
        b.line_to(Point::new(center.x, center.y + r));
    });
    frame.stroke(
        &plus,
        Stroke::default().with_width(1.2).with_color(SELECTION_BLUE),
    );
}

fn styled_stroke<'a>(
    width: f32,
    color: Color,
    cap: LineCap,
    join: LineJoin,
    dash: Option<&'a [f32]>,
) -> Stroke<'a> {
    let mut stroke = Stroke::default()
        .with_width(width)
        .with_color(color)
        .with_line_cap(cap)
        .with_line_join(join);
    if let Some(segments) = dash {
        stroke.line_dash = LineDash {
            segments,
            offset: 0,
        };
    }
    stroke
}

fn draw_annotation(frame: &mut Frame, ann: &Annotation, tf: PaperFrame) {
    if ann.rotation.abs() > 1e-5 && ann.supports_rotation() {
        let center = tf.vis_to_screen(ann.visual_bounds(tf, tf.page_points).center());
        frame.with_save(|frame| {
            frame.translate(iced::Vector::new(center.x, center.y));
            frame.rotate(ann.rotation);
            frame.translate(iced::Vector::new(-center.x, -center.y));
            draw_annotation_local(frame, ann, tf);
        });
    } else {
        draw_annotation_local(frame, ann, tf);
    }
}

fn draw_annotation_local(frame: &mut Frame, ann: &Annotation, tf: PaperFrame) {
    let page_points = tf.page_points;
    let style = ann.style;
    let stroke_color = rgba_with_opacity(style.color, style.opacity);
    let fill_color = rgba_with_opacity(style.fill_color, style.opacity);
    let stroke_px = tf.stroke_px(style.stroke_width);
    let unit_px = tf.stroke_px(1.0);
    let dash = paths::dash_segments(style.stroke_pattern, stroke_px, style.dash_scale);
    let dash_slice = dash.as_deref();
    let dash_cap = if style.stroke_pattern == super::model::StrokePattern::Dotted {
        LineCap::Round
    } else {
        LineCap::Butt
    };

    match &ann.shape {
        Shape::Rect { a, b } => {
            let p0 = tf.norm_to_screen(*a);
            let p1 = tf.norm_to_screen(*b);
            let tl = Point::new(p0.x.min(p1.x), p0.y.min(p1.y));
            let size = Size::new((p1.x - p0.x).abs(), (p1.y - p0.y).abs());
            let rect = Rectangle::new(tl, size);
            let radius = if style.corner_radius > 0.05 {
                tf.stroke_px(style.corner_radius)
            } else {
                0.0
            };
            if style.rect_border == RectBorderStyle::Wavy {
                let path = paths::canvas_path(|sink| paths::emit_wavy_rect(sink, rect, unit_px));
                if style.fill_enabled {
                    frame.fill(&path, fill_color);
                }
                if style.stroke_width > 0.05 {
                    frame.stroke(
                        &path,
                        styled_stroke(
                            stroke_px,
                            stroke_color,
                            LineCap::Round,
                            LineJoin::Round,
                            dash_slice,
                        ),
                    );
                }
            } else if radius > 0.25 {
                let path = rounded_rect_path(rect, radius);
                if style.fill_enabled {
                    frame.fill(&path, fill_color);
                }
                if style.stroke_width > 0.05 {
                    frame.stroke(
                        &path,
                        styled_stroke(
                            stroke_px,
                            stroke_color,
                            dash_cap,
                            LineJoin::Round,
                            dash_slice,
                        ),
                    );
                }
            } else {
                if style.fill_enabled {
                    frame.fill_rectangle(tl, size, fill_color);
                }
                if style.stroke_width > 0.05 {
                    frame.stroke(
                        &Path::rectangle(tl, size),
                        styled_stroke(
                            stroke_px,
                            stroke_color,
                            dash_cap,
                            LineJoin::Miter,
                            dash_slice,
                        ),
                    );
                }
            }
        }
        Shape::Image { a, b, png, .. } => {
            let p0 = tf.norm_to_screen(*a);
            let p1 = tf.norm_to_screen(*b);
            let tl = Point::new(p0.x.min(p1.x), p0.y.min(p1.y));
            let size = Size::new((p1.x - p0.x).abs(), (p1.y - p0.y).abs());
            if size.width >= 0.5
                && size.height >= 0.5
                && let Some(cached) = super::image_store::cached_image(png, 0)
            {
                frame.draw_image(
                    Rectangle::new(tl, size),
                    iced::advanced::image::Image::new(cached.handle).opacity(style.opacity),
                );
            }
        }
        Shape::Ellipse { a, b } => {
            let p0 = tf.norm_to_screen(*a);
            let p1 = tf.norm_to_screen(*b);
            let cx = (p0.x + p1.x) * 0.5;
            let cy = (p0.y + p1.y) * 0.5;
            let rx = (p1.x - p0.x).abs() * 0.5;
            let ry = (p1.y - p0.y).abs() * 0.5;
            if rx < 0.25 || ry < 0.25 {
                return;
            }
            let path = ellipse_path(cx, cy, rx, ry);
            if style.fill_enabled {
                frame.fill(&path, fill_color);
            }
            if style.stroke_width > 0.05 {
                frame.stroke(
                    &path,
                    styled_stroke(
                        stroke_px,
                        stroke_color,
                        dash_cap,
                        LineJoin::Round,
                        dash_slice,
                    ),
                );
            }
        }
        Shape::Line {
            start,
            end,
            control_points,
        } => {
            let mut pts = Vec::with_capacity(control_points.len() + 2);
            pts.push(tf.norm_to_screen(*start));
            pts.extend(control_points.iter().map(|p| tf.norm_to_screen(*p)));
            pts.push(tf.norm_to_screen(*end));
            let path = if control_points.is_empty() {
                Path::line(pts[0], pts[1])
            } else {
                paths::canvas_path(|sink| paths::emit_catmull_rom(sink, &pts, false))
            };
            let cap = if dash_slice.is_some() {
                dash_cap
            } else {
                LineCap::Round
            };
            frame.stroke(
                &path,
                styled_stroke(stroke_px, stroke_color, cap, LineJoin::Round, dash_slice),
            );
        }
        Shape::Arrow {
            start,
            end,
            control_points,
        } => {
            let mut anchor_pts = Vec::with_capacity(control_points.len() + 2);
            anchor_pts.push(tf.norm_to_screen(*start));
            anchor_pts.extend(control_points.iter().map(|p| tf.norm_to_screen(*p)));
            anchor_pts.push(tf.norm_to_screen(*end));

            let sampled = if control_points.is_empty() {
                anchor_pts.clone()
            } else {
                paths::sample_catmull_rom(&anchor_pts, false, 16)
            };
            let Some(tangents) = paths::polyline_end_tangents(&sampled) else {
                return;
            };
            let start_metrics = paths::endpoint_cap_metrics(
                style.start_cap,
                stroke_px,
                unit_px,
                tangents.total_len,
            );
            let end_metrics =
                paths::endpoint_cap_metrics(style.end_cap, stroke_px, unit_px, tangents.total_len);
            let trim_start = start_metrics.map_or(0.0, |m| m.shaft_trim);
            let trim_end = end_metrics.map_or(0.0, |m| m.shaft_trim);

            let shaft_pts = paths::trim_polyline_ends(&sampled, trim_start, trim_end);
            if shaft_pts.len() >= 2 {
                let shaft_path =
                    paths::canvas_path(|sink| paths::emit_polyline(sink, &shaft_pts, false));
                let cap = if dash_slice.is_some() {
                    dash_cap
                } else {
                    LineCap::Round
                };
                frame.stroke(
                    &shaft_path,
                    styled_stroke(stroke_px, stroke_color, cap, LineJoin::Round, dash_slice),
                );
            }

            let draw_cap = |frame: &mut Frame,
                            tip: Point,
                            dir: (f32, f32),
                            cap_style: super::model::EndpointStyle,
                            metrics: paths::EndpointCapMetrics| {
                let cap_path = paths::canvas_path(|sink| {
                    paths::emit_endpoint_cap(sink, tip, dir.0, dir.1, cap_style, metrics.head_len);
                });
                match metrics.mode {
                    paths::CapDrawMode::Filled => frame.fill(&cap_path, stroke_color),
                    paths::CapDrawMode::Stroked => frame.stroke(
                        &cap_path,
                        Stroke::default()
                            .with_width(stroke_px)
                            .with_color(stroke_color)
                            .with_line_cap(LineCap::Round)
                            .with_line_join(LineJoin::Round),
                    ),
                }
            };
            if let Some(m) = start_metrics {
                draw_cap(frame, anchor_pts[0], tangents.start_dir, style.start_cap, m);
            }
            if let Some(m) = end_metrics {
                draw_cap(
                    frame,
                    *anchor_pts.last().unwrap(),
                    tangents.end_dir,
                    style.end_cap,
                    m,
                );
            }
        }
        Shape::Polygon { points, closed } => {
            if points.len() < 2 {
                if let Some(&p) = points.first() {
                    let pt = tf.norm_to_screen(p);
                    frame.fill(&Path::circle(pt, (stroke_px * 0.5).max(2.0)), stroke_color);
                }
                return;
            }
            let screen_pts: Vec<Point> = points.iter().map(|p| tf.norm_to_screen(*p)).collect();
            let path = paths::canvas_path(|sink| paths::emit_polyline(sink, &screen_pts, *closed));
            if *closed && style.fill_enabled {
                frame.fill(&path, fill_color);
            }
            if style.stroke_width > 0.05 {
                let cap = if dash_slice.is_some() {
                    dash_cap
                } else {
                    LineCap::Round
                };
                frame.stroke(
                    &path,
                    styled_stroke(stroke_px, stroke_color, cap, LineJoin::Round, dash_slice),
                );
            }
        }
        Shape::Curve { points, closed } => {
            if points.len() < 2 {
                if let Some(&p) = points.first() {
                    let pt = tf.norm_to_screen(p);
                    frame.fill(&Path::circle(pt, (stroke_px * 0.5).max(2.0)), stroke_color);
                }
                return;
            }
            let screen_pts: Vec<Point> = points.iter().map(|p| tf.norm_to_screen(*p)).collect();
            let path =
                paths::canvas_path(|sink| paths::emit_catmull_rom(sink, &screen_pts, *closed));
            if *closed && style.fill_enabled {
                frame.fill(&path, fill_color);
            }
            if style.stroke_width > 0.05 {
                let cap = if dash_slice.is_some() {
                    dash_cap
                } else {
                    LineCap::Round
                };
                frame.stroke(
                    &path,
                    styled_stroke(stroke_px, stroke_color, cap, LineJoin::Round, dash_slice),
                );
            }
        }
        Shape::Highlight { quads, kind } => {
            if *kind == TextMarkupKind::Highlight {
                for (rect, radius) in paths::highlight_quads_screen(quads, tf, unit_px) {
                    if rect.width < 0.5 || rect.height < 0.5 {
                        continue;
                    }
                    frame.fill(&rounded_rect_path(rect, radius), stroke_color);
                }
            } else {
                for (a, b) in quads {
                    let raw = paths::text_markup_rect_screen(*a, *b, tf);
                    if raw.width < 0.5 || raw.height < 0.5 {
                        continue;
                    }
                    match kind {
                        TextMarkupKind::Highlight => unreachable!(),
                        TextMarkupKind::Underline => {
                            let y = paths::text_underline_y(raw, unit_px, false);
                            let line_w = (1.35 * unit_px).max(1.0);
                            frame.stroke(
                                &Path::line(
                                    Point::new(raw.x, y),
                                    Point::new(raw.x + raw.width, y),
                                ),
                                Stroke::default()
                                    .with_width(line_w)
                                    .with_color(stroke_color)
                                    .with_line_cap(LineCap::Round),
                            );
                        }
                        TextMarkupKind::Squiggly => {
                            let y = paths::text_underline_y(raw, unit_px, true);
                            let line_w = (1.25 * unit_px).max(1.0);
                            let path = paths::canvas_path(|sink| {
                                paths::emit_squiggly_line(
                                    sink,
                                    raw.x,
                                    raw.x + raw.width,
                                    y,
                                    unit_px,
                                );
                            });
                            frame.stroke(
                                &path,
                                Stroke::default()
                                    .with_width(line_w)
                                    .with_color(stroke_color)
                                    .with_line_cap(LineCap::Round)
                                    .with_line_join(LineJoin::Round),
                            );
                        }
                        TextMarkupKind::Strikeout => {
                            let y = raw.y + raw.height * 0.52;
                            let line_w = (1.35 * unit_px).max(1.0);
                            frame.stroke(
                                &Path::line(
                                    Point::new(raw.x, y),
                                    Point::new(raw.x + raw.width, y),
                                ),
                                Stroke::default()
                                    .with_width(line_w)
                                    .with_color(stroke_color)
                                    .with_line_cap(LineCap::Round),
                            );
                        }
                    }
                }
            }
        }
        Shape::Freehand { points } => {
            if points.is_empty() {
                return;
            }
            if points.len() == 1 {
                let p = tf.norm_to_screen(points[0].0);
                frame.fill(&Path::circle(p, stroke_px * 0.5), stroke_color);
                return;
            }
            let screen_pts: Vec<Point> =
                points.iter().map(|(p, _)| tf.norm_to_screen(*p)).collect();
            let path = smooth_freehand_path(&screen_pts);
            frame.stroke(
                &path,
                Stroke::default()
                    .with_width(stroke_px)
                    .with_color(stroke_color)
                    .with_line_cap(LineCap::Round)
                    .with_line_join(LineJoin::Round),
            );
        }
        Shape::Text {
            anchor,
            kind,
            content,
        } => {
            if content.is_empty() {
                return;
            }
            let font_px = tf.stroke_px(style.font_size).max(1.0);
            let line_h = style.line_height.max(1.0);
            let font = style.font_family.to_iced_font();
            let is_rich = super::rich_text::has_rich_syntax(content);
            match *kind {
                TextKind::Point => {
                    let pos = tf.norm_to_screen(*anchor);
                    if is_rich {
                        let layout = super::rich_text::layout_rich_text_cached(
                            content,
                            super::rich_text::RichLayoutOptions {
                                font_px,
                                max_width: f32::INFINITY,
                                line_height: line_h,
                                paragraph_spacing: style.paragraph_spacing,
                                font_family: style.font_family,
                                allow_bubble_pills: false,
                            },
                        );
                        draw_rich_layout(
                            frame,
                            &layout,
                            pos,
                            None,
                            style.font_family,
                            super::rich_text::RichPalette::from_ink(stroke_color),
                        );
                        return;
                    }
                    let (paragraphs, _) = super::model::layout_text_paragraphs_with_font(
                        content,
                        font_px,
                        f32::INFINITY,
                        line_h,
                        style.paragraph_spacing,
                        style.font_family,
                    );
                    for para in paragraphs {
                        if para.text.is_empty() {
                            continue;
                        }
                        frame.fill_text(CanvasText {
                            content: para.text.to_string(),
                            position: Point::new(pos.x, pos.y + para.y_offset),
                            max_width: f32::INFINITY,
                            color: stroke_color,
                            size: font_px.into(),
                            line_height: iced::widget::text::LineHeight::Relative(line_h),
                            font,
                            shaping: iced::widget::text::Shaping::Advanced,
                            ..CanvasText::default()
                        });
                    }
                }
                TextKind::Area { end } => {
                    let p0 = tf.norm_to_screen(*anchor);
                    let p1 = tf.norm_to_screen(end);
                    let tl = Point::new(p0.x.min(p1.x), p0.y.min(p1.y));
                    let size = Size::new(
                        (p1.x - p0.x).abs().max(font_px),
                        (p1.y - p0.y).abs().max(font_px * line_h),
                    );
                    if is_rich {
                        let layout = super::rich_text::layout_rich_text_cached(
                            content,
                            super::rich_text::RichLayoutOptions {
                                font_px,
                                max_width: size.width,
                                line_height: line_h,
                                paragraph_spacing: style.paragraph_spacing,
                                font_family: style.font_family,
                                allow_bubble_pills: false,
                            },
                        );
                        draw_rich_layout(
                            frame,
                            &layout,
                            tl,
                            None,
                            style.font_family,
                            super::rich_text::RichPalette::from_ink(stroke_color),
                        );
                        return;
                    }
                    let (paragraphs, _) = super::model::layout_text_paragraphs_with_font(
                        content,
                        font_px,
                        size.width,
                        line_h,
                        style.paragraph_spacing,
                        style.font_family,
                    );
                    for para in paragraphs {
                        if para.text.is_empty() {
                            continue;
                        }
                        frame.fill_text(CanvasText {
                            content: para.text.to_string(),
                            position: Point::new(tl.x, tl.y + para.y_offset),
                            max_width: size.width,
                            color: stroke_color,
                            size: font_px.into(),
                            line_height: iced::widget::text::LineHeight::Relative(line_h),
                            font,
                            shaping: iced::widget::text::Shaping::Advanced,
                            ..CanvasText::default()
                        });
                    }
                }
            }
        }
        Shape::Bubble {
            anchor,
            kind,
            tail,
            content,
        } => {
            let font_px = tf.stroke_px(style.font_size).max(1.0);
            let bounds = ann.visual_bounds(tf, page_points);
            let tl = tf.vis_to_screen(VisPoint::new(bounds.x0, bounds.y0));
            let br = tf.vis_to_screen(VisPoint::new(bounds.x1, bounds.y1));
            let body = Rectangle::new(
                tl,
                Size::new((br.x - tl.x).max(1.0), (br.y - tl.y).max(1.0)),
            );
            let _ = anchor;
            let fixed_width = matches!(kind, TextKind::Area { .. });
            bubble::draw_bubble(frame, body, *tail, content, font_px, fixed_width, style);
        }
        Shape::MarginNote {
            quads,
            box_a,
            box_b,
            content,
            control_points,
            highlight_side,
            box_side,
        } => {
            draw_margin_note(
                frame,
                quads,
                *box_a,
                *box_b,
                control_points,
                *highlight_side,
                *box_side,
                content,
                style,
                tf,
                true,
            );
        }
        Shape::StickyNote { quads, anchor, .. } => {
            draw_sticky_note(frame, quads, *anchor, style, tf);
        }
        Shape::InternalLink { quads, .. } => {
            let tint = Color {
                a: (0.12 * style.opacity).clamp(0.04, 0.32),
                ..stroke_color
            };
            for (rect, radius) in paths::highlight_quads_screen(quads, tf, unit_px) {
                if rect.width < 0.5 || rect.height < 0.5 {
                    continue;
                }
                frame.fill(&rounded_rect_path(rect, radius), tint);
            }
            let line_w = (1.35 * unit_px).max(1.0);
            for (a, b) in quads {
                let raw = paths::text_markup_rect_screen(*a, *b, tf);
                if raw.width < 0.5 || raw.height < 0.5 {
                    continue;
                }
                let y = paths::text_underline_y(raw, unit_px, false);
                frame.stroke(
                    &Path::line(Point::new(raw.x, y), Point::new(raw.x + raw.width, y)),
                    Stroke::default()
                        .with_width(line_w)
                        .with_color(stroke_color)
                        .with_line_cap(LineCap::Round),
                );
            }
        }
    }
}

fn draw_sticky_note(
    frame: &mut Frame,
    quads: &[(super::geometry::NormPoint, super::geometry::NormPoint)],
    anchor: super::geometry::NormPoint,
    style: super::model::AnnotationStyle,
    tf: PaperFrame,
) {
    let unit_px = tf.stroke_px(1.0);
    let accent = rgba_with_opacity(style.color, style.opacity);
    let highlight_fill = Color {
        a: (0.28 * style.opacity).clamp(0.06, 0.58),
        ..accent
    };
    for (rect, radius) in paths::highlight_quads_screen(quads, tf, unit_px) {
        if rect.width >= 0.5 && rect.height >= 0.5 {
            frame.fill(&rounded_rect_path(rect, radius), highlight_fill);
        }
    }

    let badge = sticky_note_badge_rect(anchor, tf);
    let shadow_offset = (1.2 * unit_px).clamp(0.8, 3.0);
    let shadow_rect = Rectangle::new(
        Point::new(badge.x, badge.y + shadow_offset),
        badge.size(),
    );
    let shadow_path = paths::canvas_path(|sink| paths::emit_sticky_note_badge(sink, shadow_rect));
    frame.fill(
        &shadow_path,
        Color::from_rgba(0.0, 0.0, 0.0, 0.16 * style.opacity),
    );

    let body_path = paths::canvas_path(|sink| paths::emit_sticky_note_badge(sink, badge));
    frame.fill(&body_path, accent);

    let border_color = Color::from_rgba(
        (accent.r * 0.64).clamp(0.0, 1.0),
        (accent.g * 0.56).clamp(0.0, 1.0),
        (accent.b * 0.40).clamp(0.0, 1.0),
        (0.92 * style.opacity).clamp(0.15, 1.0),
    );
    frame.stroke(
        &body_path,
        Stroke::default()
            .with_width((1.05 * unit_px).clamp(0.8, 3.0))
            .with_color(border_color)
            .with_line_join(LineJoin::Round),
    );

    let lines_path = paths::canvas_path(|sink| paths::emit_sticky_note_lines(sink, badge));
    frame.stroke(
        &lines_path,
        Stroke::default()
            .with_width((1.35 * unit_px).clamp(0.95, 3.5))
            .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.96 * style.opacity))
            .with_line_cap(LineCap::Round),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_margin_note(
    frame: &mut Frame,
    quads: &[(super::geometry::NormPoint, super::geometry::NormPoint)],
    box_a: super::geometry::NormPoint,
    box_b: super::geometry::NormPoint,
    control_points: &[super::geometry::NormPoint],
    highlight_side: AnchorSide,
    box_side: AnchorSide,
    content: &str,
    style: super::model::AnnotationStyle,
    tf: PaperFrame,
    draw_text: bool,
) {
    let unit_px = tf.stroke_px(1.0);
    let accent = rgba_with_opacity(style.color, style.opacity);
    let highlight_fill = Color {
        a: (0.34 * style.opacity).clamp(0.08, 0.7),
        ..accent
    };
    let card_bg = Color::from_rgba(
        (0.92 + accent.r * 0.08).min(1.0),
        (0.92 + accent.g * 0.08).min(1.0),
        (0.92 + accent.b * 0.08).min(1.0),
        (0.97 * style.opacity).clamp(0.15, 1.0),
    );
    let border_color = Color {
        a: (0.58 * style.opacity).clamp(0.12, 0.9),
        ..accent
    };
    let leader_color = Color {
        a: (0.85 * style.opacity).clamp(0.15, 1.0),
        ..accent
    };
    let text_color = Color::from_rgba(0.14, 0.15, 0.17, style.opacity.clamp(0.1, 1.0));

    // 1. Source text highlight quads.
    for (rect, radius) in paths::highlight_quads_screen(quads, tf, unit_px) {
        frame.fill(&rounded_rect_path(rect, radius), highlight_fill);
    }

    // 2. Comment card layout + smooth Bezier or Catmull-Rom leader curve linking highlight -> card.
    let (card, text_rect, m) = margin_note_card_layout(box_a, box_b, content, style, tf);
    if let Some(leader) = margin_note_leader_geometry(
        quads,
        card,
        control_points,
        highlight_side,
        box_side,
        tf,
    ) {
        let path = if leader.control_points.is_empty() {
            let (c1, c2) = leader.auto_bezier_handles();
            Path::new(|b| {
                b.move_to(leader.start);
                b.bezier_curve_to(c1, c2, leader.end);
            })
        } else {
            let anchors = leader.anchors();
            paths::canvas_path(|sink| paths::emit_catmull_rom(sink, &anchors, false))
        };
        frame.stroke(
            &path,
            Stroke::default()
                .with_width((1.45 * unit_px).clamp(1.0, 4.0))
                .with_color(leader_color)
                .with_line_cap(LineCap::Round)
                .with_line_join(LineJoin::Round),
        );
        let dot_r = (2.4 * unit_px).clamp(1.8, 5.0);
        frame.fill(&Path::circle(leader.start, dot_r), leader_color);
        frame.fill(&Path::circle(leader.end, dot_r), leader_color);
    }

    // 3. Soft card shadow + surface + left accent bar + crisp border.
    let shadow_rect = Rectangle::new(
        Point::new(card.x, card.y + (1.5 * unit_px).clamp(1.0, 4.0)),
        card.size(),
    );
    frame.fill(
        &rounded_rect_path(shadow_rect, m.radius),
        Color::from_rgba(0.0, 0.0, 0.0, 0.08 * style.opacity),
    );
    let card_path = rounded_rect_path(card, m.radius);
    frame.fill(&card_path, card_bg);

    let bar_rect = Rectangle::new(
        Point::new(card.x + 1.0, card.y + 1.5),
        Size::new(m.accent_bar, (card.height - 3.0).max(2.0)),
    );
    frame.fill(&rounded_rect_path(bar_rect, m.accent_bar * 0.5), accent);

    frame.stroke(
        &card_path,
        Stroke::default()
            .with_width((1.0 * unit_px).clamp(0.75, 2.5))
            .with_color(border_color),
    );

    // 4. Wrapped comment text (supports Markdown + LaTeX).
    if draw_text && !content.is_empty() {
        if super::rich_text::has_rich_syntax(content) {
            let layout = super::rich_text::layout_rich_text_cached(
                content,
                super::rich_text::RichLayoutOptions {
                    font_px: m.font_px,
                    max_width: text_rect.width,
                    line_height: m.line_height,
                    paragraph_spacing: style.paragraph_spacing,
                    font_family: style.font_family,
                    allow_bubble_pills: false,
                },
            );
            draw_rich_layout(
                frame,
                &layout,
                text_rect.position(),
                Some(text_rect.height),
                style.font_family,
                super::rich_text::RichPalette::from_ink(text_color),
            );
        } else {
            let font = style.font_family.to_iced_font();
            let (paragraphs, _) = super::model::layout_text_paragraphs_with_font(
                content,
                m.font_px,
                text_rect.width,
                m.line_height,
                style.paragraph_spacing,
                style.font_family,
            );
            for para in paragraphs {
                if para.y_offset >= text_rect.height {
                    break;
                }
                if para.text.is_empty() {
                    continue;
                }
                frame.fill_text(CanvasText {
                    content: para.text.to_string(),
                    position: Point::new(text_rect.x, text_rect.y + para.y_offset),
                    max_width: text_rect.width,
                    color: text_color,
                    size: m.font_px.into(),
                    line_height: iced::widget::text::LineHeight::Relative(m.line_height),
                    font,
                    shaping: iced::widget::text::Shaping::Advanced,
                    ..CanvasText::default()
                });
            }
        }
    }
}

/// Draws a cached Markdown + LaTeX [`RichDocLayout`] directly onto an `iced::canvas::Frame`.
pub(super) fn draw_rich_layout(
    frame: &mut Frame,
    layout: &super::rich_text::RichDocLayout,
    origin: Point,
    clip_height: Option<f32>,
    font_family: super::model::FontChoice,
    palette: super::rich_text::RichPalette,
) {
    use super::rich_text::RichOp;
    let max_y = clip_height.map(|h| origin.y + h);

    for op in &layout.ops {
        match op {
            RichOp::FillRoundedRect { rect, radius, tone } => {
                let y = origin.y + rect.y;
                if max_y.is_some_and(|my| y >= my) {
                    continue;
                }
                let abs = Rectangle::new(Point::new(origin.x + rect.x, y), rect.size());
                frame.fill(&rounded_rect_path(abs, *radius), palette.color(*tone));
            }
            RichOp::Line {
                from,
                to,
                width,
                tone,
            } => {
                let y0 = origin.y + from.y;
                let y1 = origin.y + to.y;
                if max_y.is_some_and(|my| y0.min(y1) >= my) {
                    continue;
                }
                frame.stroke(
                    &Path::line(
                        Point::new(origin.x + from.x, y0),
                        Point::new(origin.x + to.x, y1),
                    ),
                    Stroke::default()
                        .with_width(*width)
                        .with_color(palette.color(*tone))
                        .with_line_cap(LineCap::Round),
                );
            }
            RichOp::Polyline {
                points,
                width,
                tone,
            } => {
                if points.len() < 2 {
                    continue;
                }
                let shifted: Vec<Point> = points
                    .iter()
                    .map(|p| Point::new(origin.x + p.x, origin.y + p.y))
                    .collect();
                if max_y.is_some_and(|my| shifted.iter().all(|p| p.y >= my)) {
                    continue;
                }
                let path = paths::canvas_path(|sink| paths::emit_polyline(sink, &shifted, false));
                frame.stroke(
                    &path,
                    Stroke::default()
                        .with_width(*width)
                        .with_color(palette.color(*tone))
                        .with_line_cap(LineCap::Round)
                        .with_line_join(LineJoin::Round),
                );
            }
            RichOp::Text {
                text,
                pos,
                font_px,
                style,
                tone,
            } => {
                let y = origin.y + pos.y;
                if text.is_empty() || max_y.is_some_and(|my| y >= my) {
                    continue;
                }
                frame.fill_text(CanvasText {
                    content: text.clone(),
                    position: Point::new(origin.x + pos.x, y),
                    max_width: f32::INFINITY,
                    color: palette.color(*tone),
                    size: (*font_px).into(),
                    line_height: iced::widget::text::LineHeight::Relative(1.2),
                    font: style.resolve_font(font_family),
                    shaping: iced::widget::text::Shaping::Advanced,
                    ..CanvasText::default()
                });
            }
        }
    }
}

/// Builds a smooth quadratic midpoint curve through sampled freehand points.
fn smooth_freehand_path(pts: &[Point]) -> Path {
    paths::canvas_path(|sink| paths::emit_smooth_freehand(sink, pts))
}

fn rounded_rect_path(rect: Rectangle, radius: f32) -> Path {
    paths::canvas_path(|sink| paths::emit_rounded_rect(sink, rect, radius))
}

fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32) -> Path {
    paths::canvas_path(|sink| paths::emit_ellipse(sink, cx, cy, rx, ry))
}

/// Renders an in-flight multi-click Polygon or Curve draft, including its live
/// rubber-band preview, vertex dots, and the dual-ring magnetic snap halo when
/// the cursor approaches the start point.
fn draw_multipoint_draft(
    frame: &mut Frame,
    draft: &super::interaction::MultiPointDraft,
    tf: PaperFrame,
) {
    if draft.points.is_empty() {
        return;
    }
    let style = draft.style;
    let stroke_color = rgba_with_opacity(style.color, style.opacity);
    let fill_color = rgba_with_opacity(style.fill_color, (style.opacity * 0.65).max(0.15));
    let stroke_px = tf.stroke_px(style.stroke_width);
    let dash = paths::dash_segments(style.stroke_pattern, stroke_px, style.dash_scale);
    let dash_slice = dash.as_deref();
    let dash_cap = if style.stroke_pattern == super::model::StrokePattern::Dotted {
        LineCap::Round
    } else {
        LineCap::Butt
    };
    let cap = if dash_slice.is_some() {
        dash_cap
    } else {
        LineCap::Round
    };

    let mut preview_pts: Vec<Point> = draft.points.iter().map(|p| tf.norm_to_screen(*p)).collect();
    let closed = draft.snapping_to_start && preview_pts.len() >= 3;
    if !closed && let Some(cursor_vis) = draft.cursor_vis {
        preview_pts.push(tf.vis_to_screen(cursor_vis));
    }

    if preview_pts.len() >= 2 {
        let is_curve = draft.tool == super::tool::ToolId::Curve;
        let path = if is_curve {
            paths::canvas_path(|sink| paths::emit_catmull_rom(sink, &preview_pts, closed))
        } else {
            paths::canvas_path(|sink| paths::emit_polyline(sink, &preview_pts, closed))
        };
        if closed && style.fill_enabled {
            frame.fill(&path, fill_color);
        }
        if style.stroke_width > 0.05 {
            frame.stroke(
                &path,
                styled_stroke(stroke_px, stroke_color, cap, LineJoin::Round, dash_slice),
            );
        }
    }

    // Committed vertex dots.
    for (i, pt) in draft.points.iter().enumerate() {
        let p = tf.norm_to_screen(*pt);
        if i == 0 && draft.snapping_to_start {
            // Dual-ring magnetic snap halo around the start anchor.
            let outer = Path::circle(p, super::interaction::MAGNETIC_SNAP_PX);
            frame.fill(
                &outer,
                Color {
                    a: 0.16,
                    ..SELECTION_BLUE
                },
            );
            frame.stroke(
                &outer,
                Stroke::default().with_width(1.6).with_color(SELECTION_BLUE),
            );
            let inner = Path::circle(p, 5.2);
            frame.fill(&inner, SELECTION_BLUE);
            frame.stroke(
                &inner,
                Stroke::default().with_width(1.6).with_color(Color::WHITE),
            );
        } else {
            let r = if i == 0 { 4.5 } else { 3.5 };
            let dot = Path::circle(p, r);
            frame.fill(&dot, Color::WHITE);
            frame.stroke(
                &dot,
                Stroke::default().with_width(1.4).with_color(SELECTION_BLUE),
            );
        }
    }
}
