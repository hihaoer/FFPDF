//! Screen-tolerance hit testing for vector annotations.
//!
//! Mirrors Illustrator / VectorCraft semantics:
//! - Filled closed shapes (`Rect` / `Ellipse` with `fill_enabled`) hit anywhere inside;
//! - Unfilled closed shapes only hit on their stroke perimeter so PDF text inside
//!   a frame remains directly selectable (1B Smart Unified Select);
//! - `Line`, `Arrow`, and `Highlight` use exact point-to-segment distance.

use iced::Size;

use super::geometry::{PaperFrame, VisPoint, VisRect};
use super::model::{Annotation, Shape};

/// Base screen-pixel hit tolerance around thin strokes.
pub const HIT_TOLERANCE_PX: f32 = 6.0;

/// Returns `true` if `point` (in visual page space) hits `ann`.
pub fn hit_annotation(
    ann: &Annotation,
    point: VisPoint,
    tf: PaperFrame,
    page_points: Size,
) -> bool {
    let point = if ann.rotation.abs() > 1e-5 && ann.supports_rotation() {
        let center = ann.visual_bounds(tf, page_points).center();
        super::geometry::rotate_vis(point, center, -ann.rotation)
    } else {
        point
    };
    let stroke_px = tf.stroke_px(ann.style.stroke_width);
    let tol = tf.px_to_vis(stroke_px * 0.5 + HIT_TOLERANCE_PX);

    match &ann.shape {
        Shape::Rect { a, b } => {
            let r = VisRect::from_points(tf.norm_to_vis(*a), tf.norm_to_vis(*b));
            if !r.inflate(tol, tol).contains(point) {
                return false;
            }
            if ann.style.fill_enabled {
                return true;
            }
            // Unfilled rectangle: hit any of the 4 edges within `tol`.
            let inner = r.inflate(-tol, -tol);
            let inside_hole = inner.x0 < inner.x1 && inner.y0 < inner.y1 && inner.contains(point);
            !inside_hole
        }
        Shape::Image { a, b, .. } => {
            let r = VisRect::from_points(tf.norm_to_vis(*a), tf.norm_to_vis(*b));
            r.inflate(tol, tol).contains(point)
        }
        Shape::Ellipse { a, b } => {
            let r = VisRect::from_points(tf.norm_to_vis(*a), tf.norm_to_vis(*b));
            if !r.inflate(tol, tol).contains(point) {
                return false;
            }
            let c = r.center();
            let rx = (r.width() * 0.5).max(1e-5);
            let ry = (r.height() * 0.5).max(1e-5);
            let dx = point.x - c.x;
            let dy = point.y - c.y;
            let outer_rx = rx + tol;
            let outer_ry = ry + tol;
            let outer = (dx / outer_rx).powi(2) + (dy / outer_ry).powi(2);
            if outer > 1.0 {
                return false;
            }
            if ann.style.fill_enabled {
                return true;
            }
            let inner_rx = rx - tol;
            let inner_ry = ry - tol;
            if inner_rx <= 0.0 || inner_ry <= 0.0 {
                return true;
            }
            let inner = (dx / inner_rx).powi(2) + (dy / inner_ry).powi(2);
            inner >= 1.0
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
            if control_points.is_empty() {
                let a = tf.norm_to_vis(*start);
                let b = tf.norm_to_vis(*end);
                point_to_segment_distance(point, a, b) <= tol
            } else {
                let mut pts = Vec::with_capacity(control_points.len() + 2);
                let s0 = tf.norm_to_vis(*start);
                pts.push(iced::Point::new(s0.x, s0.y));
                for cp in control_points {
                    let v = tf.norm_to_vis(*cp);
                    pts.push(iced::Point::new(v.x, v.y));
                }
                let s1 = tf.norm_to_vis(*end);
                pts.push(iced::Point::new(s1.x, s1.y));
                let sampled = super::paths::sample_catmull_rom(&pts, false, 12);
                sampled.windows(2).any(|pair| {
                    let a = VisPoint::new(pair[0].x, pair[0].y);
                    let b = VisPoint::new(pair[1].x, pair[1].y);
                    point_to_segment_distance(point, a, b) <= tol
                })
            }
        }
        Shape::Highlight { quads, .. } => {
            let pad = tf.px_to_vis(2.0);
            quads.iter().any(|(a, b)| {
                let r = VisRect::from_points(tf.norm_to_vis(*a), tf.norm_to_vis(*b));
                r.inflate(pad, pad).contains(point)
            })
        }
        Shape::Freehand { points } => {
            if points.is_empty() {
                return false;
            }
            if points.len() == 1 {
                return point.distance(tf.norm_to_vis(points[0].0)) <= tol;
            }
            for pair in points.windows(2) {
                let a = tf.norm_to_vis(pair[0].0);
                let b = tf.norm_to_vis(pair[1].0);
                if point_to_segment_distance(point, a, b) <= tol {
                    return true;
                }
            }
            false
        }
        Shape::Polygon { points, closed } => {
            if points.is_empty() {
                return false;
            }
            let vis_pts: Vec<VisPoint> = points.iter().map(|p| tf.norm_to_vis(*p)).collect();
            if vis_pts.len() == 1 {
                return point.distance(vis_pts[0]) <= tol;
            }
            for pair in vis_pts.windows(2) {
                if point_to_segment_distance(point, pair[0], pair[1]) <= tol {
                    return true;
                }
            }
            if *closed && vis_pts.len() >= 3 {
                if point_to_segment_distance(point, *vis_pts.last().unwrap(), vis_pts[0]) <= tol {
                    return true;
                }
                if ann.style.fill_enabled && point_in_polygon(point, &vis_pts) {
                    return true;
                }
            }
            false
        }
        Shape::Curve { points, closed } => {
            if points.is_empty() {
                return false;
            }
            let raw_pts: Vec<iced::Point> = points
                .iter()
                .map(|p| {
                    let v = tf.norm_to_vis(*p);
                    iced::Point::new(v.x, v.y)
                })
                .collect();
            if raw_pts.len() == 1 {
                return point.distance(VisPoint::new(raw_pts[0].x, raw_pts[0].y)) <= tol;
            }
            let sampled = super::paths::sample_catmull_rom(&raw_pts, *closed, 12);
            let vis_pts: Vec<VisPoint> = sampled
                .into_iter()
                .map(|p| VisPoint::new(p.x, p.y))
                .collect();
            for pair in vis_pts.windows(2) {
                if point_to_segment_distance(point, pair[0], pair[1]) <= tol {
                    return true;
                }
            }
            if *closed && vis_pts.len() >= 3 && ann.style.fill_enabled {
                return point_in_polygon(point, &vis_pts);
            }
            false
        }
        Shape::Text { .. } | Shape::Bubble { .. } => {
            let pad = tf.px_to_vis(4.0);
            ann.visual_bounds(tf, page_points)
                .inflate(pad, pad)
                .contains(point)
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
            let pad = tf.px_to_vis(4.0);
            if ann
                .visual_bounds(tf, page_points)
                .inflate(pad, pad)
                .contains(point)
            {
                return true;
            }
            // Hit-test source highlight quads so clicking the highlighted text selects the note.
            for (a, b) in quads {
                let r =
                    super::geometry::VisRect::from_points(tf.norm_to_vis(*a), tf.norm_to_vis(*b))
                        .inflate(pad, pad);
                if r.contains(point) {
                    return true;
                }
            }
            // Hit-test leader curve.
            let (card, _, _) =
                super::model::margin_note_card_layout(*box_a, *box_b, content, ann.style, tf);
            if let Some(leader) = super::model::margin_note_leader_geometry(
                quads,
                card,
                control_points,
                *highlight_side,
                *box_side,
                tf,
            ) {
                let p_screen = tf.vis_to_screen(point);
                let hit_px = 6.5_f32;
                let samples: Vec<iced::Point> = if leader.control_points.is_empty() {
                    let (c1, c2) = leader.auto_bezier_handles();
                    (0..=16)
                        .map(|i| {
                            let t = i as f32 / 16.0;
                            let mt = 1.0 - t;
                            iced::Point::new(
                                mt * mt * mt * leader.start.x
                                    + 3.0 * mt * mt * t * c1.x
                                    + 3.0 * mt * t * t * c2.x
                                    + t * t * t * leader.end.x,
                                mt * mt * mt * leader.start.y
                                    + 3.0 * mt * mt * t * c1.y
                                    + 3.0 * mt * t * t * c2.y
                                    + t * t * t * leader.end.y,
                            )
                        })
                        .collect()
                } else {
                    let anchors = leader.anchors();
                    super::paths::sample_catmull_rom(&anchors, false, 12)
                };
                for pair in samples.windows(2) {
                    let a = VisPoint::new(pair[0].x, pair[0].y);
                    let b = VisPoint::new(pair[1].x, pair[1].y);
                    let p = VisPoint::new(p_screen.x, p_screen.y);
                    if point_to_segment_distance(p, a, b) <= hit_px {
                        return true;
                    }
                }
            }
            false
        }
        Shape::StickyNote { quads, anchor, .. } => {
            let badge = super::model::sticky_note_badge_rect(*anchor, tf);
            let p_screen = tf.vis_to_screen(point);
            let pad_px = 4.0;
            if p_screen.x >= badge.x - pad_px
                && p_screen.x <= badge.x + badge.width + pad_px
                && p_screen.y >= badge.y - pad_px
                && p_screen.y <= badge.y + badge.height + pad_px
            {
                return true;
            }
            let pad = tf.px_to_vis(2.0);
            quads.iter().any(|(a, b)| {
                let r = VisRect::from_points(tf.norm_to_vis(*a), tf.norm_to_vis(*b));
                r.inflate(pad, pad).contains(point)
            })
        }
        Shape::InternalLink { quads, .. } => {
            let pad = tf.px_to_vis(2.5);
            quads.iter().any(|(a, b)| {
                let r = VisRect::from_points(tf.norm_to_vis(*a), tf.norm_to_vis(*b));
                r.inflate(pad, pad).contains(point)
            })
        }
    }
}

/// Shortest Euclidean distance from point `p` to line segment `a..=b`.
pub fn point_to_segment_distance(p: VisPoint, a: VisPoint, b: VisPoint) -> f32 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len_sq = abx * abx + aby * aby;
    if len_sq < 1e-10 {
        return p.distance(a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len_sq).clamp(0.0, 1.0);
    let proj = VisPoint::new(a.x + t * abx, a.y + t * aby);
    p.distance(proj)
}

/// Standard even-odd ray-casting point-in-polygon test in visual page coordinates.
fn point_in_polygon(p: VisPoint, poly: &[VisPoint]) -> bool {
    let mut inside = false;
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let pi = poly[i];
        let pj = poly[j];
        let crosses = (pi.y > p.y) != (pj.y > p.y);
        if crosses {
            let x_int = pj.x + (p.y - pj.y) * (pi.x - pj.x) / (pi.y - pj.y);
            if p.x < x_int {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

#[cfg(test)]
mod tests {
    use iced::{Point, Rectangle};

    use super::*;
    use crate::annotation::geometry::NormPoint;
    use crate::annotation::model::{AnnotationId, AnnotationStyle};

    fn tf() -> PaperFrame {
        PaperFrame::identity(
            Rectangle::new(Point::ORIGIN, Size::new(600.0, 800.0)),
            Size::new(600.0, 800.0),
        )
    }

    #[test]
    fn unfilled_rect_hits_edges_but_leaves_center_for_text_selection() {
        let tf = tf();
        let page = Size::new(612.0, 792.0);
        let ann = Annotation {
            id: AnnotationId(1),
            shape: Shape::Rect {
                a: NormPoint::new(0.2, 0.2),
                b: NormPoint::new(0.8, 0.8),
            },
            style: AnnotationStyle::default_shape(),
            rotation: 0.0,
        };

        // Edge hit succeeds.
        assert!(hit_annotation(
            &ann,
            tf.norm_to_vis(NormPoint::new(0.2, 0.5)),
            tf,
            page
        ));
        // Interior of unfilled rect does NOT hijack clicks (1B Smart Select).
        assert!(!hit_annotation(
            &ann,
            tf.norm_to_vis(NormPoint::new(0.5, 0.5)),
            tf,
            page
        ));

        // When fill is enabled, interior hits.
        let mut filled = ann;
        filled.style.fill_enabled = true;
        assert!(hit_annotation(
            &filled,
            tf.norm_to_vis(NormPoint::new(0.5, 0.5)),
            tf,
            page
        ));
    }

    #[test]
    fn diagonal_line_rejects_far_points_inside_bbox() {
        let tf = tf();
        let page = Size::new(612.0, 792.0);
        let line = Annotation {
            id: AnnotationId(2),
            shape: Shape::Line {
                start: NormPoint::new(0.1, 0.1),
                end: NormPoint::new(0.9, 0.9),
                control_points: Vec::new(),
            },
            style: AnnotationStyle::default_shape(),
            rotation: 0.0,
        };
        assert!(hit_annotation(
            &line,
            tf.norm_to_vis(NormPoint::new(0.5, 0.5)),
            tf,
            page
        ));
        assert!(!hit_annotation(
            &line,
            tf.norm_to_vis(NormPoint::new(0.9, 0.1)),
            tf,
            page
        ));
    }
}
