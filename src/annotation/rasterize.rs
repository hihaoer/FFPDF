//! Shared high-precision offscreen rasterizer for vector annotations.
//!
//! Uses `resvg::tiny_skia` (vector paths, strokes, fills, 16-step Gaussian bubble shadows)
//! paired with `iced::advanced::graphics::text::cosmic_text` (exact system font shaping &
//! antialiased CJK/Latin glyph rasterization) so that:
//! - Image Export (PNG / JPG / Image-only PDF)
//! - Printing (Windows GDI / macOS spooler via PDFium)
//! - PDF `Ctrl+S` Save (tagged ReadOnly+Locked Stamp appearance layer)
//!
//! All render pixel-for-pixel identically to the live interactive canvas.

use std::collections::HashMap;

use iced::advanced::graphics::text as iced_graphics_text;
use iced::advanced::graphics::text::cosmic_text;
use iced::advanced::text as iced_text;
use iced::{Color, Point, Rectangle, Size};
use image::RgbImage;
use resvg::tiny_skia::{
    self, FillRule, LineCap, LineJoin, Paint, Path as SkiaPath, PathBuilder, Pixmap, Stroke,
    StrokeDash, Transform,
};

use super::bubble::{
    BubbleMetrics, BubblePalette, BubbleTail, LaidOutItem, layout_bubble_with_font,
};
use super::geometry::{PaperFrame, VisPoint};
use super::model::{
    Annotation, RectBorderStyle, Shape, StrokePattern, TextKind, TextMarkupKind,
    layout_text_paragraphs_with_font, margin_note_card_layout, margin_note_leader_geometry,
    rgba_with_opacity, sticky_note_badge_rect,
};
use super::paths;

/// Default DPI for PDF Stamp appearance bitmaps (retained for rasterizer tests).
#[cfg(test)]
pub const STAMP_DPI: f32 = 216.0;
/// Maximum pixel dimension for a single page's tight-bounds Stamp appearance bitmap.
#[cfg(test)]
const MAX_STAMP_SIDE_PX: f32 = 4096.0;

/// Slot-indexed snapshot of annotations prepared on the UI thread (with user rotations
/// baked in) for engine-thread export, printing, and PDF saving.
#[derive(Debug, Clone, Default)]
pub struct AnnotationExportSnapshot {
    /// Mirrors the toolbar Eye visibility toggle (`AnnotationState::visible`).
    pub visible: bool,
    /// Annotations keyed by current display slot (`0..page_count`), already rotated
    /// into each page's current visual orientation.
    pub pages: HashMap<u32, Vec<Annotation>>,
    /// Per-slot original-content-to-total-width ratio (`0.0..1.0`) for pages that have
    /// been widened on the right for margin notes, persisted so reopening does not
    /// widen those pages a second time.
    pub page_margin_splits: HashMap<u32, f32>,
}

impl AnnotationExportSnapshot {
    pub fn has_any_annotations(&self) -> bool {
        self.pages.values().any(|list| !list.is_empty())
    }

    pub fn has_any_payload(&self) -> bool {
        self.has_any_annotations() || !self.page_margin_splits.is_empty()
    }

    pub fn has_visible_annotations(&self) -> bool {
        self.visible && self.has_any_annotations()
    }

    pub fn page_visible(&self, slot: u32) -> Option<&[Annotation]> {
        if !self.visible {
            return None;
        }
        self.pages
            .get(&slot)
            .filter(|list| !list.is_empty())
            .map(Vec::as_slice)
    }
}

/// Composites `annotations` onto an exported page `RgbImage` at its exact pixel size.
pub fn composite_annotations_onto_rgb(
    image: &mut RgbImage,
    annotations: &[Annotation],
    page_points: Size,
) {
    if annotations.is_empty() {
        return;
    }
    let w = image.width();
    let h = image.height();
    let Some(mut pixmap) = Pixmap::new(w, h) else {
        return;
    };
    let tf = PaperFrame::identity(
        Rectangle::new(Point::ORIGIN, Size::new(w as f32, h as f32)),
        page_points,
    );
    // First apply Screen optical blending directly onto the base page RgbImage for
    // `Shape::InternalLink` and `TextMarkupKind::TextColor` so white paper stays
    // untouched and dark text takes on the chosen color before translucent highlights
    // or shapes are composited over it.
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
    let img_w = w as usize;
    let img_h = h as usize;
    let raw_dst = image.as_mut();
    for ann in annotations {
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
        for (a, b) in quads {
            let r = paths::text_markup_rect_screen(*a, *b, tf);
            if r.width < 0.5 || r.height < 0.5 {
                continue;
            }
            let x0 = (r.x.floor().max(0.0) as usize).min(img_w);
            let y0 = (r.y.floor().max(0.0) as usize).min(img_h);
            let x1 = ((r.x + r.width).ceil().max(0.0) as usize).min(img_w);
            let y1 = ((r.y + r.height).ceil().max(0.0) as usize).min(img_h);
            for y in y0..y1 {
                let row_off = y * img_w * 3;
                for x in x0..x1 {
                    let idx = row_off + x * 3;
                    raw_dst[idx] = screen_u8(raw_dst[idx], cr, op_u8);
                    raw_dst[idx + 1] = screen_u8(raw_dst[idx + 1], cg, op_u8);
                    raw_dst[idx + 2] = screen_u8(raw_dst[idx + 2], cb, op_u8);
                }
            }
        }
    }

    draw_annotations_onto_pixmap(&mut pixmap, annotations, tf, page_points, 0.0, 0.0);

    // Blend premultiplied tiny-skia RGBA onto straight RgbImage.
    let src = pixmap.data().as_chunks::<4>().0;
    let dst = image.as_mut().as_chunks_mut::<3>().0;
    for (src_px, dst_px) in src.iter().zip(dst.iter_mut()) {
        let sa = src_px[3] as u32;
        if sa == 0 {
            continue;
        }
        if sa == 255 {
            dst_px[0] = src_px[0];
            dst_px[1] = src_px[1];
            dst_px[2] = src_px[2];
        } else {
            let inv = 255 - sa;
            dst_px[0] = (src_px[0] as u32 + ((dst_px[0] as u32 * inv + 127) / 255)).min(255) as u8;
            dst_px[1] = (src_px[1] as u32 + ((dst_px[1] as u32 * inv + 127) / 255)).min(255) as u8;
            dst_px[2] = (src_px[2] as u32 + ((dst_px[2] as u32 * inv + 127) / 255)).min(255) as u8;
        }
    }
}

/// Renders all `annotations` on a page into a tight-bounds transparent `Pixmap` at `dpi`,
/// returning `(crop_rect_in_top_left_pdf_points, pixmap)` ready for embedding into a PDF
/// Stamp annotation.
#[cfg(test)]
pub fn render_annotations_tight_pixmap(
    annotations: &[Annotation],
    page_points: Size,
    dpi: f32,
) -> Option<(Rectangle, Pixmap)> {
    if annotations.is_empty() || page_points.width <= 0.0 || page_points.height <= 0.0 {
        return None;
    }

    // Compute tight union bounding box in top-left PDF points (1x = 72 DPI).
    let pt_tf = PaperFrame::identity(Rectangle::new(Point::ORIGIN, page_points), page_points);
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for ann in annotations {
        let bounds = ann.rotated_visual_bounds(pt_tf, page_points);
        let tl = pt_tf.vis_to_screen(VisPoint::new(bounds.x0, bounds.y0));
        let br = pt_tf.vis_to_screen(VisPoint::new(bounds.x1, bounds.y1));
        let pad = match &ann.shape {
            Shape::Bubble { .. } => {
                let f = ann.style.font_size.max(8.0);
                // Generous margin for 16-step Gaussian shadow + vertical offset + concave beak.
                f * 1.55 + 10.0
            }
            Shape::Arrow { .. } => (ann.style.stroke_width * 4.5).max(20.0),
            Shape::Rect { .. } if ann.style.rect_border == RectBorderStyle::Wavy => {
                ann.style.stroke_width * 0.75 + 10.0
            }
            Shape::Text { .. } => 6.0,
            _ => ann.style.stroke_width * 0.75 + 4.0,
        };
        min_x = min_x.min(tl.x - pad);
        min_y = min_y.min(tl.y - pad);
        max_x = max_x.max(br.x + pad);
        max_y = max_y.max(br.y + pad);
        if let Shape::MarginNote { quads, .. } | Shape::StickyNote { quads, .. } = &ann.shape {
            for &(qa, qb) in quads {
                let p0 = pt_tf.norm_to_screen(qa);
                let p1 = pt_tf.norm_to_screen(qb);
                min_x = min_x.min(p0.x.min(p1.x) - 6.0);
                min_y = min_y.min(p0.y.min(p1.y) - 6.0);
                max_x = max_x.max(p0.x.max(p1.x) + 6.0);
                max_y = max_y.max(p0.y.max(p1.y) + 6.0);
            }
        }
    }

    let x0 = min_x.clamp(0.0, page_points.width);
    let y0 = min_y.clamp(0.0, page_points.height);
    let x1 = max_x.clamp(0.0, page_points.width);
    let y1 = max_y.clamp(0.0, page_points.height);
    let crop_w = x1 - x0;
    let crop_h = y1 - y0;
    if crop_w < 1.0 || crop_h < 1.0 {
        return None;
    }

    let mut scale = (dpi / 72.0).clamp(1.0, 6.0);
    let max_dim = (crop_w * scale).max(crop_h * scale);
    if max_dim > MAX_STAMP_SIDE_PX {
        scale *= MAX_STAMP_SIDE_PX / max_dim;
    }

    let px_w = (crop_w * scale).ceil().max(1.0) as u32;
    let px_h = (crop_h * scale).ceil().max(1.0) as u32;
    let mut pixmap = Pixmap::new(px_w, px_h)?;

    let full_page_px = Size::new(page_points.width * scale, page_points.height * scale);
    let tf = PaperFrame::identity(Rectangle::new(Point::ORIGIN, full_page_px), page_points);
    draw_annotations_onto_pixmap(
        &mut pixmap,
        annotations,
        tf,
        page_points,
        x0 * scale,
        y0 * scale,
    );

    Some((
        Rectangle::new(Point::new(x0, y0), Size::new(crop_w, crop_h)),
        pixmap,
    ))
}

fn draw_annotations_onto_pixmap(
    pixmap: &mut Pixmap,
    annotations: &[Annotation],
    tf: PaperFrame,
    page_points: Size,
    origin_x: f32,
    origin_y: f32,
) {
    let mut swash_cache = cosmic_text::SwashCache::new();
    for ann in annotations {
        draw_single_annotation(
            pixmap,
            &mut swash_cache,
            ann,
            tf,
            page_points,
            origin_x,
            origin_y,
        );
    }
}

fn paint_for(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(
        (color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.a.clamp(0.0, 1.0) * 255.0).round() as u8,
    );
    paint.anti_alias = true;
    paint
}

fn draw_single_annotation(
    pixmap: &mut Pixmap,
    swash_cache: &mut cosmic_text::SwashCache,
    ann: &Annotation,
    tf: PaperFrame,
    page_points: Size,
    ox: f32,
    oy: f32,
) {
    let has_rot = ann.rotation.abs() > 1e-5 && ann.supports_rotation();
    let rot_center = has_rot.then(|| tf.vis_to_screen(ann.visual_bounds(tf, page_points).center()));

    // Text and Bubble draw glyphs directly into pixmap pixels; when rotated,
    // render unrotated into a tight temporary pixmap and blit with rotation.
    if let Some(center) = rot_center
        && matches!(ann.shape, Shape::Text { .. } | Shape::Bubble { .. })
    {
        let local = ann.visual_bounds(tf, page_points);
        let tl = tf.vis_to_screen(VisPoint::new(local.x0, local.y0));
        let br = tf.vis_to_screen(VisPoint::new(local.x1, local.y1));
        let pad = match &ann.shape {
            Shape::Bubble { .. } => tf.stroke_px(ann.style.font_size.max(8.0)) * 1.6 + 12.0,
            _ => 10.0,
        };
        let tmp_x = (tl.x - pad).floor();
        let tmp_y = (tl.y - pad).floor();
        let tmp_w = ((br.x + pad).ceil() - tmp_x).max(1.0) as u32;
        let tmp_h = ((br.y + pad).ceil() - tmp_y).max(1.0) as u32;
        if let Some(mut tmp) = Pixmap::new(tmp_w, tmp_h) {
            let mut unrotated = ann.clone();
            unrotated.rotation = 0.0;
            draw_single_annotation(
                &mut tmp,
                swash_cache,
                &unrotated,
                tf,
                page_points,
                tmp_x,
                tmp_y,
            );
            let blit_xform = Transform::from_translate(tmp_x - ox, tmp_y - oy).post_rotate_at(
                ann.rotation.to_degrees(),
                center.x - ox,
                center.y - oy,
            );
            pixmap.draw_pixmap(
                0,
                0,
                tmp.as_ref(),
                &tiny_skia::PixmapPaint {
                    opacity: 1.0,
                    blend_mode: tiny_skia::BlendMode::SourceOver,
                    quality: tiny_skia::FilterQuality::Bilinear,
                },
                blit_xform,
                None,
            );
        }
        return;
    }

    let style = ann.style;
    let stroke_color = rgba_with_opacity(style.color, style.opacity);
    let fill_color = rgba_with_opacity(style.fill_color, style.opacity);
    let stroke_px = tf.stroke_px(style.stroke_width);
    let unit_px = tf.stroke_px(1.0);
    let dash = paths::dash_segments(style.stroke_pattern, stroke_px, style.dash_scale);
    let dash_cap = if style.stroke_pattern == StrokePattern::Dotted {
        LineCap::Round
    } else {
        LineCap::Butt
    };
    let make_stroke = |width: f32, cap: LineCap, join: LineJoin, use_dash: bool| Stroke {
        width,
        line_cap: cap,
        line_join: join,
        dash: if use_dash {
            dash.as_ref().and_then(|d| StrokeDash::new(d.clone(), 0.0))
        } else {
            None
        },
        ..Stroke::default()
    };
    let xform = if let Some(center) = rot_center {
        Transform::from_translate(-ox, -oy).post_rotate_at(
            ann.rotation.to_degrees(),
            center.x - ox,
            center.y - oy,
        )
    } else {
        Transform::from_translate(-ox, -oy)
    };

    match &ann.shape {
        Shape::Image { a, b, png, .. } => {
            let p0 = tf.norm_to_screen(*a);
            let p1 = tf.norm_to_screen(*b);
            let tl = Point::new(p0.x.min(p1.x), p0.y.min(p1.y));
            let dst_w = (p1.x - p0.x).abs();
            let dst_h = (p1.y - p0.y).abs();
            if dst_w >= 0.5
                && dst_h >= 0.5
                && let Some(cached) = super::image_store::cached_image(png, 0)
                && let Some(mut src_pm) = Pixmap::new(cached.width, cached.height)
            {
                // Convert straight RGBA8 -> premultiplied RGBA8 expected by tiny-skia.
                let dst_bytes = src_pm.data_mut();
                for (src_px, dst_px) in cached
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_bytes.as_chunks_mut::<4>().0.iter_mut())
                {
                    let a = u32::from(src_px[3]);
                    if a == 255 {
                        *dst_px = *src_px;
                    } else if a == 0 {
                        *dst_px = [0, 0, 0, 0];
                    } else {
                        dst_px[0] = ((u32::from(src_px[0]) * a + 127) / 255) as u8;
                        dst_px[1] = ((u32::from(src_px[1]) * a + 127) / 255) as u8;
                        dst_px[2] = ((u32::from(src_px[2]) * a + 127) / 255) as u8;
                        dst_px[3] = src_px[3];
                    }
                }
                let sx = dst_w / cached.width as f32;
                let sy = dst_h / cached.height as f32;
                let img_xform = Transform::from_scale(sx, sy)
                    .post_translate(tl.x, tl.y)
                    .post_concat(xform);
                pixmap.draw_pixmap(
                    0,
                    0,
                    src_pm.as_ref(),
                    &tiny_skia::PixmapPaint {
                        opacity: style.opacity,
                        blend_mode: tiny_skia::BlendMode::SourceOver,
                        quality: tiny_skia::FilterQuality::Bilinear,
                    },
                    img_xform,
                    None,
                );
            }
        }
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
            let is_wavy = style.rect_border == RectBorderStyle::Wavy;
            let path = if is_wavy {
                paths::skia_path(|sink| paths::emit_wavy_rect(sink, rect, unit_px))
            } else if radius > 0.25 {
                rounded_rect_skia_path(rect, radius)
            } else {
                rect_skia_path(rect)
            };
            if let Some(path) = path {
                if style.fill_enabled {
                    pixmap.fill_path(
                        &path,
                        &paint_for(fill_color),
                        FillRule::Winding,
                        xform,
                        None,
                    );
                }
                if style.stroke_width > 0.05 {
                    let cap = if is_wavy { LineCap::Round } else { dash_cap };
                    let join = if is_wavy || radius > 0.25 {
                        LineJoin::Round
                    } else {
                        LineJoin::Miter
                    };
                    let stroke = make_stroke(stroke_px, cap, join, true);
                    pixmap.stroke_path(&path, &paint_for(stroke_color), &stroke, xform, None);
                }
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
            if let Some(path) = ellipse_skia_path(cx, cy, rx, ry) {
                if style.fill_enabled {
                    pixmap.fill_path(
                        &path,
                        &paint_for(fill_color),
                        FillRule::Winding,
                        xform,
                        None,
                    );
                }
                if style.stroke_width > 0.05 {
                    let stroke = make_stroke(stroke_px, dash_cap, LineJoin::Round, true);
                    pixmap.stroke_path(&path, &paint_for(stroke_color), &stroke, xform, None);
                }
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
                paths::skia_path(|sink| paths::emit_polyline(sink, &pts, false))
            } else {
                paths::skia_path(|sink| paths::emit_catmull_rom(sink, &pts, false))
            };
            if let Some(path) = path {
                let cap = if dash.is_some() {
                    dash_cap
                } else {
                    LineCap::Round
                };
                let stroke = make_stroke(stroke_px, cap, LineJoin::Round, true);
                pixmap.stroke_path(&path, &paint_for(stroke_color), &stroke, xform, None);
            }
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

            let paint = paint_for(stroke_color);
            let shaft_pts = paths::trim_polyline_ends(&sampled, trim_start, trim_end);
            if shaft_pts.len() >= 2
                && let Some(path) =
                    paths::skia_path(|sink| paths::emit_polyline(sink, &shaft_pts, false))
            {
                let cap = if dash.is_some() {
                    dash_cap
                } else {
                    LineCap::Round
                };
                let stroke = make_stroke(stroke_px, cap, LineJoin::Round, true);
                pixmap.stroke_path(&path, &paint, &stroke, xform, None);
            }

            let draw_cap = |pixmap: &mut Pixmap,
                            tip: Point,
                            dir: (f32, f32),
                            cap_style: super::model::EndpointStyle,
                            metrics: paths::EndpointCapMetrics| {
                let Some(path) = paths::skia_path(|sink| {
                    paths::emit_endpoint_cap(sink, tip, dir.0, dir.1, cap_style, metrics.head_len);
                }) else {
                    return;
                };
                match metrics.mode {
                    paths::CapDrawMode::Filled => {
                        pixmap.fill_path(&path, &paint, FillRule::Winding, xform, None);
                    }
                    paths::CapDrawMode::Stroked => {
                        let stroke = make_stroke(stroke_px, LineCap::Round, LineJoin::Round, false);
                        pixmap.stroke_path(&path, &paint, &stroke, xform, None);
                    }
                }
            };
            if let Some(m) = start_metrics {
                draw_cap(
                    pixmap,
                    anchor_pts[0],
                    tangents.start_dir,
                    style.start_cap,
                    m,
                );
            }
            if let Some(m) = end_metrics {
                draw_cap(
                    pixmap,
                    *anchor_pts.last().unwrap(),
                    tangents.end_dir,
                    style.end_cap,
                    m,
                );
            }
        }
        Shape::Polygon { points, closed } => {
            if points.len() < 2 {
                return;
            }
            let screen_pts: Vec<Point> = points.iter().map(|p| tf.norm_to_screen(*p)).collect();
            if let Some(path) =
                paths::skia_path(|sink| paths::emit_polyline(sink, &screen_pts, *closed))
            {
                if *closed && style.fill_enabled {
                    pixmap.fill_path(
                        &path,
                        &paint_for(fill_color),
                        FillRule::Winding,
                        xform,
                        None,
                    );
                }
                if style.stroke_width > 0.05 {
                    let cap = if dash.is_some() {
                        dash_cap
                    } else {
                        LineCap::Round
                    };
                    let stroke = make_stroke(stroke_px, cap, LineJoin::Round, true);
                    pixmap.stroke_path(&path, &paint_for(stroke_color), &stroke, xform, None);
                }
            }
        }
        Shape::Curve { points, closed } => {
            if points.len() < 2 {
                return;
            }
            let screen_pts: Vec<Point> = points.iter().map(|p| tf.norm_to_screen(*p)).collect();
            if let Some(path) =
                paths::skia_path(|sink| paths::emit_catmull_rom(sink, &screen_pts, *closed))
            {
                if *closed && style.fill_enabled {
                    pixmap.fill_path(
                        &path,
                        &paint_for(fill_color),
                        FillRule::Winding,
                        xform,
                        None,
                    );
                }
                if style.stroke_width > 0.05 {
                    let cap = if dash.is_some() {
                        dash_cap
                    } else {
                        LineCap::Round
                    };
                    let stroke = make_stroke(stroke_px, cap, LineJoin::Round, true);
                    pixmap.stroke_path(&path, &paint_for(stroke_color), &stroke, xform, None);
                }
            }
        }
        Shape::Highlight { quads, kind } => {
            if *kind == TextMarkupKind::TextColor {
                // Composited via Screen optical blending directly onto the base page RGB
                // buffer in `composite_annotations_onto_rgb`.
                return;
            }
            let paint = paint_for(stroke_color);
            if *kind == TextMarkupKind::Highlight {
                for (rect, radius) in paths::highlight_quads_screen(quads, tf, unit_px) {
                    if rect.width < 0.5 || rect.height < 0.5 {
                        continue;
                    }
                    if let Some(path) = rounded_rect_skia_path(rect, radius) {
                        pixmap.fill_path(&path, &paint, FillRule::Winding, xform, None);
                    }
                }
            } else {
                for (a, b) in quads {
                    let raw = paths::text_markup_rect_screen(*a, *b, tf);
                    if raw.width < 0.5 || raw.height < 0.5 {
                        continue;
                    }
                    match kind {
                        TextMarkupKind::Highlight | TextMarkupKind::TextColor => unreachable!(),
                        TextMarkupKind::Underline | TextMarkupKind::Strikeout => {
                            let y = if *kind == TextMarkupKind::Underline {
                                paths::text_underline_y(raw, unit_px, false)
                            } else {
                                raw.y + raw.height * 0.52
                            };
                            let mut pb = PathBuilder::new();
                            pb.move_to(raw.x, y);
                            pb.line_to(raw.x + raw.width, y);
                            if let Some(path) = pb.finish() {
                                let skia_stroke = Stroke {
                                    width: (1.35 * unit_px).max(1.0),
                                    line_cap: LineCap::Round,
                                    ..Stroke::default()
                                };
                                pixmap.stroke_path(&path, &paint, &skia_stroke, xform, None);
                            }
                        }
                        TextMarkupKind::Squiggly => {
                            let y = paths::text_underline_y(raw, unit_px, true);
                            if let Some(path) = paths::skia_path(|sink| {
                                paths::emit_squiggly_line(
                                    sink,
                                    raw.x,
                                    raw.x + raw.width,
                                    y,
                                    unit_px,
                                );
                            }) {
                                let skia_stroke = Stroke {
                                    width: (1.25 * unit_px).max(1.0),
                                    line_cap: LineCap::Round,
                                    line_join: LineJoin::Round,
                                    ..Stroke::default()
                                };
                                pixmap.stroke_path(&path, &paint, &skia_stroke, xform, None);
                            }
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
                if let Some(path) = ellipse_skia_path(p.x, p.y, stroke_px * 0.5, stroke_px * 0.5) {
                    pixmap.fill_path(
                        &path,
                        &paint_for(stroke_color),
                        FillRule::Winding,
                        xform,
                        None,
                    );
                }
                return;
            }
            let pts: Vec<Point> = points.iter().map(|(p, _)| tf.norm_to_screen(*p)).collect();
            if let Some(path) = paths::skia_path(|sink| paths::emit_smooth_freehand(sink, &pts)) {
                let stroke = Stroke {
                    width: stroke_px,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint_for(stroke_color), &stroke, xform, None);
            }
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
                        draw_rich_layout_to_pixmap(
                            pixmap,
                            swash_cache,
                            &layout,
                            pos,
                            None,
                            style.font_family,
                            super::rich_text::RichPalette::from_ink(stroke_color),
                            xform,
                            ox,
                            oy,
                        );
                        return;
                    }
                    let (paragraphs, _) = layout_text_paragraphs_with_font(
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
                        draw_text_to_pixmap(
                            pixmap,
                            swash_cache,
                            para.text,
                            Point::new(pos.x - ox, pos.y + para.y_offset - oy),
                            None,
                            None,
                            font_px,
                            line_h,
                            font,
                            stroke_color,
                        );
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
                        draw_rich_layout_to_pixmap(
                            pixmap,
                            swash_cache,
                            &layout,
                            tl,
                            None,
                            style.font_family,
                            super::rich_text::RichPalette::from_ink(stroke_color),
                            xform,
                            ox,
                            oy,
                        );
                        return;
                    }
                    let (paragraphs, measured_sz) = layout_text_paragraphs_with_font(
                        content,
                        font_px,
                        size.width,
                        line_h,
                        style.paragraph_spacing,
                        style.font_family,
                    );
                    let eff_size = Size::new(size.width, size.height.max(measured_sz.height));
                    let clip = Rectangle::new(Point::new(tl.x - ox, tl.y - oy), eff_size);
                    for para in paragraphs {
                        if para.text.is_empty() {
                            continue;
                        }
                        draw_text_to_pixmap(
                            pixmap,
                            swash_cache,
                            para.text,
                            Point::new(tl.x - ox, tl.y + para.y_offset - oy),
                            Some(size.width),
                            Some(clip),
                            font_px,
                            line_h,
                            font,
                            stroke_color,
                        );
                    }
                }
            }
        }
        Shape::Bubble {
            kind,
            tail,
            content,
            ..
        } => {
            let font_px = tf.stroke_px(style.font_size).max(1.0);
            let bounds = ann.visual_bounds(tf, page_points);
            let tl = tf.vis_to_screen(VisPoint::new(bounds.x0, bounds.y0));
            let br = tf.vis_to_screen(VisPoint::new(bounds.x1, bounds.y1));
            let body = Rectangle::new(
                tl,
                Size::new((br.x - tl.x).max(1.0), (br.y - tl.y).max(1.0)),
            );
            let fixed_width = matches!(kind, TextKind::Area { .. });
            draw_bubble_to_pixmap(
                pixmap,
                swash_cache,
                body,
                *tail,
                content,
                font_px,
                fixed_width,
                style,
                ox,
                oy,
            );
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

            for (rect, radius) in paths::highlight_quads_screen(quads, tf, unit_px) {
                if let Some(path) = rounded_rect_skia_path(rect, radius) {
                    pixmap.fill_path(
                        &path,
                        &paint_for(highlight_fill),
                        FillRule::Winding,
                        xform,
                        None,
                    );
                }
            }

            let (card, text_rect, m) = margin_note_card_layout(*box_a, *box_b, content, style, tf);
            if let Some(leader) = margin_note_leader_geometry(
                quads,
                card,
                control_points,
                *highlight_side,
                *box_side,
                tf,
            ) {
                let path = if leader.control_points.is_empty() {
                    let (c1, c2) = leader.auto_bezier_handles();
                    let mut pb = PathBuilder::new();
                    pb.move_to(leader.start.x, leader.start.y);
                    pb.cubic_to(c1.x, c1.y, c2.x, c2.y, leader.end.x, leader.end.y);
                    pb.finish()
                } else {
                    let anchors = leader.anchors();
                    paths::skia_path(|sink| paths::emit_catmull_rom(sink, &anchors, false))
                };
                if let Some(path) = path {
                    let stroke = Stroke {
                        width: (1.45 * unit_px).clamp(1.0, 8.0),
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&path, &paint_for(leader_color), &stroke, xform, None);
                }
                let dot_r = (2.4 * unit_px).clamp(1.8, 10.0);
                for pt in [leader.start, leader.end] {
                    if let Some(dot) = PathBuilder::from_circle(pt.x, pt.y, dot_r) {
                        pixmap.fill_path(
                            &dot,
                            &paint_for(leader_color),
                            FillRule::Winding,
                            xform,
                            None,
                        );
                    }
                }
            }

            let shadow_rect = Rectangle::new(
                Point::new(card.x, card.y + (1.5 * unit_px).clamp(1.0, 6.0)),
                card.size(),
            );
            if let Some(shadow_path) = rounded_rect_skia_path(shadow_rect, m.radius) {
                pixmap.fill_path(
                    &shadow_path,
                    &paint_for(Color::from_rgba(0.0, 0.0, 0.0, 0.08 * style.opacity)),
                    FillRule::Winding,
                    xform,
                    None,
                );
            }
            if let Some(card_path) = rounded_rect_skia_path(card, m.radius) {
                pixmap.fill_path(
                    &card_path,
                    &paint_for(card_bg),
                    FillRule::Winding,
                    xform,
                    None,
                );
                let bar_rect = Rectangle::new(
                    Point::new(card.x + 1.0, card.y + 1.5),
                    Size::new(m.accent_bar, (card.height - 3.0).max(2.0)),
                );
                if let Some(bar_path) = rounded_rect_skia_path(bar_rect, m.accent_bar * 0.5) {
                    pixmap.fill_path(
                        &bar_path,
                        &paint_for(accent),
                        FillRule::Winding,
                        xform,
                        None,
                    );
                }
                let border_stroke = Stroke {
                    width: (1.0 * unit_px).clamp(0.75, 4.0),
                    ..Stroke::default()
                };
                pixmap.stroke_path(
                    &card_path,
                    &paint_for(border_color),
                    &border_stroke,
                    xform,
                    None,
                );
            }

            if !content.is_empty() {
                let clip = Rectangle::new(
                    Point::new(text_rect.x - ox, text_rect.y - oy),
                    text_rect.size(),
                );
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
                    draw_rich_layout_to_pixmap(
                        pixmap,
                        swash_cache,
                        &layout,
                        text_rect.position(),
                        Some(clip),
                        style.font_family,
                        super::rich_text::RichPalette::from_ink(text_color),
                        xform,
                        ox,
                        oy,
                    );
                } else {
                    let font = style.font_family.to_iced_font();
                    let (paragraphs, _) = layout_text_paragraphs_with_font(
                        content,
                        m.font_px,
                        text_rect.width,
                        m.line_height,
                        style.paragraph_spacing,
                        style.font_family,
                    );
                    for para in paragraphs {
                        if para.text.is_empty() {
                            continue;
                        }
                        draw_text_to_pixmap(
                            pixmap,
                            swash_cache,
                            para.text,
                            Point::new(text_rect.x - ox, text_rect.y + para.y_offset - oy),
                            Some(text_rect.width),
                            Some(clip),
                            m.font_px,
                            m.line_height,
                            font,
                            text_color,
                        );
                    }
                }
            }
        }
        Shape::StickyNote { quads, anchor, .. } => {
            let accent = rgba_with_opacity(style.color, style.opacity);
            let highlight_fill = Color {
                a: (0.28 * style.opacity).clamp(0.06, 0.58),
                ..accent
            };
            for (rect, radius) in paths::highlight_quads_screen(quads, tf, unit_px) {
                if let Some(path) = rounded_rect_skia_path(rect, radius) {
                    pixmap.fill_path(
                        &path,
                        &paint_for(highlight_fill),
                        FillRule::Winding,
                        xform,
                        None,
                    );
                }
            }
            let badge = sticky_note_badge_rect(*anchor, tf);
            let shadow_rect = Rectangle::new(
                Point::new(badge.x, badge.y + (0.8 * unit_px).clamp(0.6, 3.5)),
                badge.size(),
            );
            if let Some(sp) =
                paths::skia_path(|sink| paths::emit_sticky_note_badge(sink, shadow_rect))
            {
                pixmap.fill_path(
                    &sp,
                    &paint_for(Color::from_rgba(0.0, 0.0, 0.0, 0.14 * style.opacity)),
                    FillRule::Winding,
                    xform,
                    None,
                );
            }
            if let Some(bp) = paths::skia_path(|sink| paths::emit_sticky_note_badge(sink, badge)) {
                pixmap.fill_path(&bp, &paint_for(accent), FillRule::Winding, xform, None);
                let border_color = Color::from_rgba(
                    (accent.r * 0.64).clamp(0.0, 1.0),
                    (accent.g * 0.56).clamp(0.0, 1.0),
                    (accent.b * 0.40).clamp(0.0, 1.0),
                    (0.92 * style.opacity).clamp(0.15, 1.0),
                );
                let bstroke = Stroke {
                    width: (0.85 * unit_px).clamp(0.7, 4.5),
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                pixmap.stroke_path(&bp, &paint_for(border_color), &bstroke, xform, None);
            }
            if let Some(lp) = paths::skia_path(|sink| paths::emit_sticky_note_lines(sink, badge)) {
                let lstroke = Stroke {
                    width: (0.95 * unit_px).clamp(0.75, 5.0),
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                pixmap.stroke_path(
                    &lp,
                    &paint_for(Color::from_rgba(1.0, 1.0, 1.0, 0.96 * style.opacity)),
                    &lstroke,
                    xform,
                    None,
                );
            }
        }
        Shape::InternalLink { .. } => {
            // Composited directly via Screen blending onto the base page RGB buffer in
            // `composite_annotations_onto_rgb` so white paper remains untouched.
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bubble_to_pixmap(
    pixmap: &mut Pixmap,
    swash_cache: &mut cosmic_text::SwashCache,
    body: Rectangle,
    tail: BubbleTail,
    content: &str,
    font_px: f32,
    fixed_width: bool,
    style: super::model::AnnotationStyle,
    ox: f32,
    oy: f32,
) {
    let m = BubbleMetrics::for_font(font_px);
    let pal = BubblePalette::from_style(style);
    let layout = layout_bubble_with_font(
        content,
        font_px,
        fixed_width.then_some(body.width),
        body.height,
        style.font_family,
    );
    let render_body = Rectangle::new(
        body.position(),
        Size::new(
            if fixed_width {
                body.width
            } else {
                layout.body_size.width
            },
            layout.body_size.height.max(body.height),
        ),
    );
    let xform = Transform::from_translate(-ox, -oy);

    // 16-step analytical Gaussian ambient shadow shared with `bubble.rs`.
    for step in paths::bubble_shadow_steps(render_body, m, pal.is_light, style.opacity) {
        if let Some(shadow_path) = rounded_rect_skia_path(step.rect, step.radius) {
            pixmap.fill_path(
                &shadow_path,
                &paint_for(Color::from_rgba(0.0, 0.0, 0.0, step.alpha)),
                FillRule::Winding,
                xform,
                None,
            );
        }
    }

    // Unified single-path concave-beak bubble fill + hairline border.
    if let Some(main_path) = bubble_skia_path(render_body, tail, m) {
        pixmap.fill_path(
            &main_path,
            &paint_for(pal.bg),
            FillRule::Winding,
            xform,
            None,
        );
        let stroke = Stroke {
            width: 1.0 * (m.font_px / 14.0).max(0.8),
            ..Stroke::default()
        };
        pixmap.stroke_path(&main_path, &paint_for(pal.border), &stroke, xform, None);
    }

    if let Some(rich) = &layout.rich {
        draw_rich_layout_to_pixmap(
            pixmap,
            swash_cache,
            rich,
            Point::new(render_body.x + m.pad_x, render_body.y + m.pad_y),
            None,
            style.font_family,
            super::rich_text::RichPalette::from_bubble(pal),
            xform,
            ox,
            oy,
        );
        return;
    }

    let regular_font = style.font_family.to_iced_font();
    let strong_font = style.font_family.to_iced_strong();
    for item in &layout.items {
        match item {
            LaidOutItem::Text { text, pos } => {
                draw_text_to_pixmap(
                    pixmap,
                    swash_cache,
                    text,
                    Point::new(render_body.x + pos.x - ox, render_body.y + pos.y - oy),
                    None,
                    None,
                    m.font_px,
                    1.2,
                    regular_font,
                    pal.text,
                );
            }
            LaidOutItem::Pill {
                text,
                rect,
                solid,
                text_pos,
            } => {
                let pill_rect = Rectangle::new(
                    Point::new(render_body.x + rect.x, render_body.y + rect.y),
                    rect.size(),
                );
                let (bg, fg, font) = if *solid {
                    (pal.solid_pill_bg, pal.solid_pill_text, strong_font)
                } else {
                    (pal.soft_pill_bg, pal.soft_pill_text, regular_font)
                };
                if let Some(pill_path) = rounded_rect_skia_path(pill_rect, m.pill_radius) {
                    pixmap.fill_path(&pill_path, &paint_for(bg), FillRule::Winding, xform, None);
                }
                draw_text_to_pixmap(
                    pixmap,
                    swash_cache,
                    text,
                    Point::new(
                        render_body.x + text_pos.x - ox,
                        render_body.y + text_pos.y - oy,
                    ),
                    None,
                    None,
                    m.pill_font_px,
                    1.2,
                    font,
                    fg,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_rich_layout_to_pixmap(
    pixmap: &mut Pixmap,
    swash_cache: &mut cosmic_text::SwashCache,
    layout: &super::rich_text::RichDocLayout,
    origin: Point,
    clip: Option<Rectangle>,
    font_family: super::model::FontChoice,
    palette: super::rich_text::RichPalette,
    xform: Transform,
    ox: f32,
    oy: f32,
) {
    use super::rich_text::RichOp;

    for op in &layout.ops {
        match op {
            RichOp::FillRoundedRect { rect, radius, tone } => {
                let abs = Rectangle::new(
                    Point::new(origin.x + rect.x, origin.y + rect.y),
                    rect.size(),
                );
                if let Some(path) = rounded_rect_skia_path(abs, *radius) {
                    pixmap.fill_path(
                        &path,
                        &paint_for(palette.color(*tone)),
                        FillRule::Winding,
                        xform,
                        None,
                    );
                }
            }
            RichOp::Line {
                from,
                to,
                width,
                tone,
            } => {
                let mut pb = PathBuilder::new();
                pb.move_to(origin.x + from.x, origin.y + from.y);
                pb.line_to(origin.x + to.x, origin.y + to.y);
                if let Some(path) = pb.finish() {
                    let stroke = Stroke {
                        width: *width,
                        line_cap: LineCap::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &path,
                        &paint_for(palette.color(*tone)),
                        &stroke,
                        xform,
                        None,
                    );
                }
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
                if let Some(path) =
                    paths::skia_path(|sink| paths::emit_polyline(sink, &shifted, false))
                {
                    let stroke = Stroke {
                        width: *width,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &path,
                        &paint_for(palette.color(*tone)),
                        &stroke,
                        xform,
                        None,
                    );
                }
            }
            RichOp::Text {
                text,
                pos,
                font_px,
                style,
                tone,
            } => {
                if text.is_empty() {
                    continue;
                }
                draw_text_to_pixmap(
                    pixmap,
                    swash_cache,
                    text,
                    Point::new(origin.x + pos.x - ox, origin.y + pos.y - oy),
                    None,
                    clip,
                    *font_px,
                    1.2,
                    style.resolve_font(font_family),
                    palette.color(*tone),
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_to_pixmap(
    pixmap: &mut Pixmap,
    swash_cache: &mut cosmic_text::SwashCache,
    content: &str,
    origin: Point,
    max_width: Option<f32>,
    clip: Option<Rectangle>,
    font_px: f32,
    line_height: f32,
    font: iced::Font,
    color: Color,
) {
    if content.is_empty() || color.a <= 0.001 {
        return;
    }
    let font_px = font_px.max(1.0);
    let metrics = cosmic_text::Metrics::new(font_px, font_px * line_height.max(1.0));
    let Ok(mut font_system) = iced_graphics_text::font_system().write() else {
        return;
    };
    let mut buffer = cosmic_text::Buffer::new(font_system.raw(), metrics);
    let wrapping = if max_width.is_some() {
        iced_text::Wrapping::WordOrGlyph
    } else {
        iced_text::Wrapping::None
    };
    buffer.set_wrap(font_system.raw(), iced_graphics_text::to_wrap(wrapping));
    buffer.set_size(font_system.raw(), max_width, None);
    buffer.set_text(
        font_system.raw(),
        content,
        &iced_graphics_text::to_attributes(font),
        iced_graphics_text::to_shaping(iced_text::Shaping::Advanced, content),
        None,
    );
    buffer.shape_until_scroll(font_system.raw(), true);

    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let ox = origin.x.round() as i32;
    let oy = origin.y.round() as i32;
    let clip_bounds = clip.map(|c| {
        (
            c.x.floor() as i32,
            c.y.floor() as i32,
            (c.x + c.width).ceil() as i32,
            (c.y + c.height).ceil() as i32,
        )
    });
    let data = pixmap.data_mut();
    let base_color = iced_graphics_text::to_color(color);

    buffer.draw(
        font_system.raw(),
        swash_cache,
        base_color,
        |gx, gy, gw, gh, px_col| {
            let sa = px_col.a() as u32;
            if sa == 0 {
                return;
            }
            let sr_pre = (px_col.r() as u32 * sa + 127) / 255;
            let sg_pre = (px_col.g() as u32 * sa + 127) / 255;
            let sb_pre = (px_col.b() as u32 * sa + 127) / 255;
            let inv = 255 - sa;

            for dy in 0..gh as i32 {
                let y = oy + gy + dy;
                if y < 0 || y >= ph {
                    continue;
                }
                if let Some((_, cy0, _, cy1)) = clip_bounds
                    && (y < cy0 || y >= cy1)
                {
                    continue;
                }
                for dx in 0..gw as i32 {
                    let x = ox + gx + dx;
                    if x < 0 || x >= pw {
                        continue;
                    }
                    if let Some((cx0, _, cx1, _)) = clip_bounds
                        && (x < cx0 || x >= cx1)
                    {
                        continue;
                    }
                    let idx = ((y * pw + x) * 4) as usize;
                    // Porter-Duff source-over in premultiplied RGBA8.
                    data[idx] = (sr_pre + (data[idx] as u32 * inv + 127) / 255).min(255) as u8;
                    data[idx + 1] =
                        (sg_pre + (data[idx + 1] as u32 * inv + 127) / 255).min(255) as u8;
                    data[idx + 2] =
                        (sb_pre + (data[idx + 2] as u32 * inv + 127) / 255).min(255) as u8;
                    data[idx + 3] = (sa + (data[idx + 3] as u32 * inv + 127) / 255).min(255) as u8;
                }
            }
        },
    );
}

fn rect_skia_path(rect: Rectangle) -> Option<SkiaPath> {
    tiny_skia::Rect::from_xywh(rect.x, rect.y, rect.width, rect.height).map(PathBuilder::from_rect)
}

fn rounded_rect_skia_path(rect: Rectangle, radius: f32) -> Option<SkiaPath> {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }
    paths::skia_path(|sink| paths::emit_rounded_rect(sink, rect, radius))
}

fn ellipse_skia_path(cx: f32, cy: f32, rx: f32, ry: f32) -> Option<SkiaPath> {
    if rx <= 0.0 || ry <= 0.0 {
        return None;
    }
    paths::skia_path(|sink| paths::emit_ellipse(sink, cx, cy, rx, ry))
}

fn bubble_skia_path(rect: Rectangle, tail: BubbleTail, m: BubbleMetrics) -> Option<SkiaPath> {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }
    paths::skia_path(|sink| paths::emit_bubble(sink, rect, tail, m, 0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotation::geometry::NormPoint;
    use crate::annotation::model::{AnnotationId, AnnotationStyle};

    #[test]
    fn offscreen_rasterizer_burns_bubble_and_rounded_rect_pixels_cleanly() {
        let page = Size::new(612.0, 792.0);
        let anns = vec![
            Annotation {
                id: AnnotationId(1),
                shape: Shape::Rect {
                    a: NormPoint::new(0.1, 0.1),
                    b: NormPoint::new(0.4, 0.25),
                },
                style: AnnotationStyle {
                    corner_radius: 12.0,
                    fill_enabled: true,
                    stroke_width: 0.0,
                    ..AnnotationStyle::default_shape()
                },
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(2),
                shape: Shape::Bubble {
                    anchor: NormPoint::new(0.25, 0.45),
                    kind: TextKind::Point,
                    tail: BubbleTail::default(),
                    content: "核心批注 [注意] [[P0]]".into(),
                },
                style: AnnotationStyle::default_bubble(),
                rotation: 0.0,
            },
        ];

        let mut img = RgbImage::from_pixel(612, 792, image::Rgb([255, 255, 255]));
        composite_annotations_onto_rgb(&mut img, &anns, page);
        let non_white = img
            .pixels()
            .filter(|p| p[0] < 250 || p[1] < 250 || p[2] < 250)
            .count();
        assert!(
            non_white > 5_000,
            "expected visible annotation pixels, got {non_white}"
        );

        let (crop, pixmap) = render_annotations_tight_pixmap(&anns, page, STAMP_DPI).unwrap();
        assert!(crop.width > 50.0 && crop.height > 50.0);
        assert!(pixmap.width() > 100 && pixmap.height() > 100);
        assert!(pixmap.data().as_chunks::<4>().0.iter().any(|p| p[3] > 200));
    }
}
