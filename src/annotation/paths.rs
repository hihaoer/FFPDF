//! Shared vector path builders and DPI-invariant geometry shared by both the
//! live `iced::widget::canvas` renderer (`render.rs` / `bubble.rs`) and the
//! offscreen `tiny_skia` rasterizer (`rasterize.rs`).
//!
//! Centralising path emission here guarantees zero visual drift between the
//! interactive canvas, PDF `Stamp` appearance bitmaps, printed pages, and
//! exported PNG/JPG images across any zoom factor or target DPI.

use iced::widget::canvas::{Path as CanvasPath, path::Builder as CanvasBuilder};
use iced::{Point, Rectangle, Size};
use resvg::tiny_skia::{Path as SkiaPath, PathBuilder as SkiaBuilder};

use super::bubble::{BubbleMetrics, BubbleSide, BubbleTail, beak_geometry};
use super::geometry::{NormPoint, PaperFrame};
use super::model::{EndpointStyle, StrokePattern};

/// Magic Bezier constant `(4/3) * tan(pi/8)` for quarter-circle / ellipse arcs.
pub const KAPPA: f32 = 0.552_284_8;

/// Backend-agnostic 2D vector path sink implemented for Iced Canvas and `tiny-skia`.
pub trait PathSink {
    fn move_to(&mut self, x: f32, y: f32);
    fn line_to(&mut self, x: f32, y: f32);
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32);
    fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32);
    fn close(&mut self);
}

impl PathSink for CanvasBuilder {
    #[inline]
    fn move_to(&mut self, x: f32, y: f32) {
        CanvasBuilder::move_to(self, Point::new(x, y));
    }

    #[inline]
    fn line_to(&mut self, x: f32, y: f32) {
        CanvasBuilder::line_to(self, Point::new(x, y));
    }

    #[inline]
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        CanvasBuilder::quadratic_curve_to(self, Point::new(cx, cy), Point::new(x, y));
    }

    #[inline]
    fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        CanvasBuilder::bezier_curve_to(
            self,
            Point::new(c1x, c1y),
            Point::new(c2x, c2y),
            Point::new(x, y),
        );
    }

    #[inline]
    fn close(&mut self) {
        CanvasBuilder::close(self);
    }
}

impl PathSink for SkiaBuilder {
    #[inline]
    fn move_to(&mut self, x: f32, y: f32) {
        SkiaBuilder::move_to(self, x, y);
    }

    #[inline]
    fn line_to(&mut self, x: f32, y: f32) {
        SkiaBuilder::line_to(self, x, y);
    }

    #[inline]
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        SkiaBuilder::quad_to(self, cx, cy, x, y);
    }

    #[inline]
    fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        SkiaBuilder::cubic_to(self, c1x, c1y, c2x, c2y, x, y);
    }

    #[inline]
    fn close(&mut self) {
        SkiaBuilder::close(self);
    }
}

/// Builds an `iced::widget::canvas::Path` from a shared path emitter.
#[inline]
pub fn canvas_path(emit: impl FnOnce(&mut CanvasBuilder)) -> CanvasPath {
    CanvasPath::new(emit)
}

/// Builds a `tiny_skia::Path` from a shared path emitter.
#[inline]
pub fn skia_path(emit: impl FnOnce(&mut SkiaBuilder)) -> Option<SkiaPath> {
    let mut pb = SkiaBuilder::new();
    emit(&mut pb);
    pb.finish()
}

/// Emits a closed rounded rectangle with cubic Bezier corner arcs.
pub fn emit_rounded_rect<S: PathSink>(sink: &mut S, rect: Rectangle, radius: f32) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let r = radius.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0);
    let k = r * KAPPA;
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.width;
    let y1 = rect.y + rect.height;

    sink.move_to(x0 + r, y0);
    sink.line_to(x1 - r, y0);
    sink.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
    sink.line_to(x1, y1 - r);
    sink.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    sink.line_to(x0 + r, y1);
    sink.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
    sink.line_to(x0, y0 + r);
    sink.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    sink.close();
}

/// Emits a closed axis-aligned ellipse centered at `(cx, cy)` with radii `(rx, ry)`.
pub fn emit_ellipse<S: PathSink>(sink: &mut S, cx: f32, cy: f32, rx: f32, ry: f32) {
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    let kx = rx * KAPPA;
    let ky = ry * KAPPA;
    sink.move_to(cx, cy - ry);
    sink.cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
    sink.cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
    sink.cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
    sink.cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
    sink.close();
}

/// Emits a smooth quadratic midpoint curve through sampled freehand points (`pts.len() >= 2`).
pub fn emit_smooth_freehand<S: PathSink>(sink: &mut S, pts: &[Point]) {
    if pts.len() < 2 {
        return;
    }
    sink.move_to(pts[0].x, pts[0].y);
    if pts.len() == 2 {
        sink.line_to(pts[1].x, pts[1].y);
        return;
    }
    for i in 1..pts.len() - 1 {
        let mid_x = (pts[i].x + pts[i + 1].x) * 0.5;
        let mid_y = (pts[i].y + pts[i + 1].y) * 0.5;
        sink.quad_to(pts[i].x, pts[i].y, mid_x, mid_y);
    }
    if let Some(&last) = pts.last() {
        sink.line_to(last.x, last.y);
    }
}

/// Emits a single closed Bezier path combining a rounded bubble card/capsule
/// with its C1-continuous concave pointer beak (zero overlap seam).
pub fn emit_bubble<S: PathSink>(
    sink: &mut S,
    body: Rectangle,
    tail: BubbleTail,
    m: BubbleMetrics,
    expand: f32,
) {
    let rect = Rectangle::new(
        Point::new(body.x - expand, body.y - expand),
        Size::new(
            (body.width + expand * 2.0).max(2.0),
            (body.height + expand * 2.0).max(2.0),
        ),
    );
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.width;
    let y1 = rect.y + rect.height;
    let r = (rect.width.min(rect.height) * 0.5).min(m.max_corner_r + expand);
    let k = r * KAPPA;
    let (tc, hw) = beak_geometry(rect, tail, m, r);
    let bh = m.beak_h + expand * 0.35;
    let draw_beak = hw >= 1.5 && bh >= 1.5;

    sink.move_to(x0 + r, y0);

    // Top edge (left -> right)
    if draw_beak && tail.side == BubbleSide::Top {
        sink.line_to(tc - hw, y0);
        sink.cubic_to(
            tc - hw * 0.42,
            y0,
            tc - hw * 0.10,
            y0 - bh * 0.72,
            tc,
            y0 - bh,
        );
        sink.cubic_to(
            tc + hw * 0.10,
            y0 - bh * 0.72,
            tc + hw * 0.42,
            y0,
            tc + hw,
            y0,
        );
    }
    sink.line_to(x1 - r, y0);
    sink.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);

    // Right edge (top -> bottom)
    if draw_beak && tail.side == BubbleSide::Right {
        sink.line_to(x1, tc - hw);
        sink.cubic_to(
            x1,
            tc - hw * 0.42,
            x1 + bh * 0.72,
            tc - hw * 0.10,
            x1 + bh,
            tc,
        );
        sink.cubic_to(
            x1 + bh * 0.72,
            tc + hw * 0.10,
            x1,
            tc + hw * 0.42,
            x1,
            tc + hw,
        );
    }
    sink.line_to(x1, y1 - r);
    sink.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);

    // Bottom edge (right -> left)
    if draw_beak && tail.side == BubbleSide::Bottom {
        sink.line_to(tc + hw, y1);
        sink.cubic_to(
            tc + hw * 0.42,
            y1,
            tc + hw * 0.10,
            y1 + bh * 0.72,
            tc,
            y1 + bh,
        );
        sink.cubic_to(
            tc - hw * 0.10,
            y1 + bh * 0.72,
            tc - hw * 0.42,
            y1,
            tc - hw,
            y1,
        );
    }
    sink.line_to(x0 + r, y1);
    sink.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);

    // Left edge (bottom -> top)
    if draw_beak && tail.side == BubbleSide::Left {
        sink.line_to(x0, tc + hw);
        sink.cubic_to(
            x0,
            tc + hw * 0.42,
            x0 - bh * 0.72,
            tc + hw * 0.10,
            x0 - bh,
            tc,
        );
        sink.cubic_to(
            x0 - bh * 0.72,
            tc - hw * 0.10,
            x0,
            tc - hw * 0.42,
            x0,
            tc - hw,
        );
    }
    sink.line_to(x0, y0 + r);
    sink.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    sink.close();
}

/// Computes DPI-invariant stroke dash segments (`[dash, gap, ...]`) for `pattern`
/// scaled by `stroke_px` and `dash_scale`. Returns `None` for [`StrokePattern::Solid`].
pub fn dash_segments(pattern: StrokePattern, stroke_px: f32, dash_scale: f32) -> Option<Vec<f32>> {
    let w = stroke_px.max(1.5);
    let s = dash_scale.clamp(0.4, 3.0);
    let raw = match pattern {
        StrokePattern::Solid => return None,
        StrokePattern::Dashed => vec![w * 3.6 * s, w * 2.4 * s],
        StrokePattern::LongDash => vec![w * 7.2 * s, w * 3.0 * s],
        StrokePattern::Dotted => vec![(w * 0.65).max(1.0), (w * 2.1 * s).max(2.0)],
        StrokePattern::DashDot => vec![w * 4.6 * s, w * 2.2 * s, (w * 0.75).max(1.0), w * 2.2 * s],
    };
    Some(raw)
}

/// Emits a closed wavy-border rectangle around `rect` (suitable for both fill and stroke).
pub fn emit_wavy_rect<S: PathSink>(sink: &mut S, rect: Rectangle, unit_px: f32) {
    if rect.width < 1.0 || rect.height < 1.0 {
        return;
    }
    let half_wave = (6.5 * unit_px).max(4.0);
    let amp = (2.6 * unit_px)
        .max(1.8)
        .min(rect.width * 0.18)
        .min(rect.height * 0.18);
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.width;
    let y1 = rect.y + rect.height;

    let emit_edge = |sink: &mut S, ax: f32, ay: f32, bx: f32, by: f32| {
        let dx = bx - ax;
        let dy = by - ay;
        let len = dx.hypot(dy);
        if len < 1.0 {
            sink.line_to(bx, by);
            return;
        }
        // Outward normal for clockwise rectangle traversal (top -> right -> bottom -> left).
        let nx = dy / len;
        let ny = -dx / len;
        let mut count = (len / half_wave).round().max(2.0) as usize;
        if !count.is_multiple_of(2) {
            count += 1;
        }
        for i in 0..count {
            let t0 = i as f32 / count as f32;
            let t1 = (i + 1) as f32 / count as f32;
            let tm = (t0 + t1) * 0.5;
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            let cx = ax + dx * tm + nx * (sign * amp * 1.45);
            let cy = ay + dy * tm + ny * (sign * amp * 1.45);
            let ex = ax + dx * t1;
            let ey = ay + dy * t1;
            sink.quad_to(cx, cy, ex, ey);
        }
    };

    sink.move_to(x0, y0);
    emit_edge(sink, x0, y0, x1, y0);
    emit_edge(sink, x1, y0, x1, y1);
    emit_edge(sink, x1, y1, x0, y1);
    emit_edge(sink, x0, y1, x0, y0);
    sink.close();
}

/// Converts a sequence of anchor points into Centripetal Catmull-Rom cubic Bezier
/// segments `(p1, c1, c2, p2)` (`alpha = 0.5`), preventing cusps and overshoot.
pub fn catmull_rom_cubics(pts: &[Point], closed: bool) -> Vec<(Point, Point, Point, Point)> {
    let n = pts.len();
    if n < 2 {
        return Vec::new();
    }
    if n == 2 && !closed {
        let p0 = pts[0];
        let p1 = pts[1];
        let c1 = Point::new(p0.x + (p1.x - p0.x) / 3.0, p0.y + (p1.y - p0.y) / 3.0);
        let c2 = Point::new(
            p0.x + (p1.x - p0.x) * 2.0 / 3.0,
            p0.y + (p1.y - p0.y) * 2.0 / 3.0,
        );
        return vec![(p0, c1, c2, p1)];
    }

    let seg_count = if closed { n } else { n - 1 };
    let mut out = Vec::with_capacity(seg_count);

    let get = |i: isize| -> Point {
        if closed {
            pts[i.rem_euclid(n as isize) as usize]
        } else if i < 0 {
            // Phantom start reflection for natural C2 endpoint tangent.
            Point::new(2.0 * pts[0].x - pts[1].x, 2.0 * pts[0].y - pts[1].y)
        } else if i >= n as isize {
            Point::new(
                2.0 * pts[n - 1].x - pts[n - 2].x,
                2.0 * pts[n - 1].y - pts[n - 2].y,
            )
        } else {
            pts[i as usize]
        }
    };

    for i in 0..seg_count {
        let idx = i as isize;
        let p0 = get(idx - 1);
        let p1 = get(idx);
        let p2 = get(idx + 1);
        let p3 = get(idx + 2);

        let d01 = p0.distance(p1).max(1e-4).sqrt();
        let d12 = p1.distance(p2).max(1e-4).sqrt();
        let d23 = p2.distance(p3).max(1e-4).sqrt();

        let t0 = 0.0_f32;
        let t1 = t0 + d01;
        let t2 = t1 + d12;
        let t3 = t2 + d23;

        let tangent = |pa: Point, pb: Point, pc: Point, ta: f32, tb: f32, tc: f32| -> (f32, f32) {
            let dt_ab = (tb - ta).max(1e-4);
            let dt_bc = (tc - tb).max(1e-4);
            let dt_ac = (tc - ta).max(1e-4);
            let mx = (pb.x - pa.x) / dt_ab - (pc.x - pa.x) / dt_ac + (pc.x - pb.x) / dt_bc;
            let my = (pb.y - pa.y) / dt_ab - (pc.y - pa.y) / dt_ac + (pc.y - pb.y) / dt_bc;
            (mx * d12, my * d12)
        };

        let m1 = tangent(p0, p1, p2, t0, t1, t2);
        let m2 = tangent(p1, p2, p3, t1, t2, t3);

        let c1 = Point::new(p1.x + m1.0 / 3.0, p1.y + m1.1 / 3.0);
        let c2 = Point::new(p2.x - m2.0 / 3.0, p2.y - m2.1 / 3.0);
        out.push((p1, c1, c2, p2));
    }

    out
}

#[inline]
pub fn eval_cubic(p0: Point, c1: Point, c2: Point, p3: Point, t: f32) -> Point {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    let uuu = uu * u;
    let ttt = tt * t;
    Point::new(
        uuu * p0.x + 3.0 * uu * t * c1.x + 3.0 * u * tt * c2.x + ttt * p3.x,
        uuu * p0.y + 3.0 * uu * t * c1.y + 3.0 * u * tt * c2.y + ttt * p3.y,
    )
}

/// Emits a smooth Centripetal Catmull-Rom curve through `pts`.
pub fn emit_catmull_rom<S: PathSink>(sink: &mut S, pts: &[Point], closed: bool) {
    let cubics = catmull_rom_cubics(pts, closed);
    if cubics.is_empty() {
        return;
    }
    sink.move_to(cubics[0].0.x, cubics[0].0.y);
    for (_, c1, c2, p2) in cubics {
        sink.cubic_to(c1.x, c1.y, c2.x, c2.y, p2.x, p2.y);
    }
    if closed {
        sink.close();
    }
}

/// Evaluates the midpoint (`t = 0.5`) of each segment along a Catmull-Rom curve
/// (used to place virtual `+` anchor-insertion handles directly on the curve).
pub fn catmull_rom_segment_midpoints(pts: &[Point], closed: bool) -> Vec<Point> {
    catmull_rom_cubics(pts, closed)
        .into_iter()
        .map(|(p1, c1, c2, p2)| eval_cubic(p1, c1, c2, p2, 0.5))
        .collect()
}

/// Samples a Catmull-Rom curve into a dense polyline for hit testing, tangent
/// extraction, and trimmed arrow shaft rendering.
pub fn sample_catmull_rom(pts: &[Point], closed: bool, steps_per_seg: usize) -> Vec<Point> {
    let cubics = catmull_rom_cubics(pts, closed);
    if cubics.is_empty() {
        return pts.to_vec();
    }
    let steps = steps_per_seg.max(2);
    let mut out = Vec::with_capacity(cubics.len() * steps + 1);
    out.push(cubics[0].0);
    for (p1, c1, c2, p2) in cubics {
        for s in 1..=steps {
            let t = s as f32 / steps as f32;
            out.push(eval_cubic(p1, c1, c2, p2, t));
        }
    }
    out
}

/// Emits an open or closed polyline directly through `pts`.
pub fn emit_polyline<S: PathSink>(sink: &mut S, pts: &[Point], closed: bool) {
    if pts.len() < 2 {
        return;
    }
    sink.move_to(pts[0].x, pts[0].y);
    for p in &pts[1..] {
        sink.line_to(p.x, p.y);
    }
    if closed {
        sink.close();
    }
}

/// Trims `trim_start` pixels from the start and `trim_end` pixels from the end
/// of an open polyline so arrow shafts stop cleanly inside arrowheads/caps.
pub fn trim_polyline_ends(pts: &[Point], trim_start: f32, trim_end: f32) -> Vec<Point> {
    if pts.len() < 2 {
        return pts.to_vec();
    }
    let mut cum = Vec::with_capacity(pts.len());
    cum.push(0.0_f32);
    for pair in pts.windows(2) {
        let prev = *cum.last().unwrap();
        cum.push(prev + pair[0].distance(pair[1]));
    }
    let total = *cum.last().unwrap();
    if total <= 1e-4 {
        return Vec::new();
    }
    let s0 = trim_start.max(0.0);
    let s1 = (total - trim_end.max(0.0)).max(s0);
    if s1 - s0 < 0.25 {
        return Vec::new();
    }
    let sample_at = |target: f32| -> Point {
        let idx = cum.partition_point(|&d| d < target);
        if idx == 0 {
            return pts[0];
        }
        if idx >= pts.len() {
            return *pts.last().unwrap();
        }
        let d0 = cum[idx - 1];
        let d1 = cum[idx];
        let frac = if (d1 - d0).abs() < 1e-5 {
            0.0
        } else {
            ((target - d0) / (d1 - d0)).clamp(0.0, 1.0)
        };
        Point::new(
            pts[idx - 1].x + (pts[idx].x - pts[idx - 1].x) * frac,
            pts[idx - 1].y + (pts[idx].y - pts[idx - 1].y) * frac,
        )
    };
    let mut out = Vec::with_capacity(pts.len());
    out.push(sample_at(s0));
    for (i, &d) in cum.iter().enumerate() {
        if d > s0 + 1e-3 && d < s1 - 1e-3 {
            out.push(pts[i]);
        }
    }
    out.push(sample_at(s1));
    out
}

/// Rendering mode for a PPT-style arrow endpoint cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapDrawMode {
    Filled,
    Stroked,
}

/// Metrics returned for an arrow start/end cap so the shaft trims cleanly behind it.
#[derive(Debug, Clone, Copy)]
pub struct EndpointCapMetrics {
    pub shaft_trim: f32,
    pub mode: CapDrawMode,
    pub head_len: f32,
}

/// Computes DPI-invariant cap sizing and shaft trim distance for `style`.
pub fn endpoint_cap_metrics(
    style: EndpointStyle,
    stroke_px: f32,
    unit_px: f32,
    total_len: f32,
) -> Option<EndpointCapMetrics> {
    if style == EndpointStyle::None || total_len < 0.5 {
        return None;
    }
    let min_head = (10.0 * unit_px).max(3.5);
    let max_head = (38.0 * unit_px).max(min_head);
    let head_len = (stroke_px * 4.4)
        .clamp(min_head, max_head)
        .min(total_len * 0.45);
    let (shaft_trim, mode) = match style {
        EndpointStyle::None => return None,
        EndpointStyle::Triangle => (head_len * 0.72, CapDrawMode::Filled),
        EndpointStyle::Stealth => (head_len * 0.62, CapDrawMode::Filled),
        EndpointStyle::OpenArrow => (head_len * 0.18, CapDrawMode::Stroked),
        EndpointStyle::Circle => (head_len * 0.34, CapDrawMode::Filled),
        EndpointStyle::Diamond => (head_len * 0.52, CapDrawMode::Filled),
        EndpointStyle::Bar => (0.0, CapDrawMode::Stroked),
    };
    Some(EndpointCapMetrics {
        shaft_trim,
        mode,
        head_len,
    })
}

/// Emits a PPT-style endpoint cap positioned at `tip` pointing along unit vector `(ux, uy)`.
pub fn emit_endpoint_cap<S: PathSink>(
    sink: &mut S,
    tip: Point,
    ux: f32,
    uy: f32,
    style: EndpointStyle,
    head_len: f32,
) {
    let px = -uy;
    let py = ux;
    let half_w = head_len * 0.42;

    match style {
        EndpointStyle::None => {}
        EndpointStyle::Triangle => {
            let base = Point::new(tip.x - ux * head_len, tip.y - uy * head_len);
            sink.move_to(tip.x, tip.y);
            sink.line_to(base.x + px * half_w, base.y + py * half_w);
            sink.line_to(base.x - px * half_w, base.y - py * half_w);
            sink.close();
        }
        EndpointStyle::Stealth => {
            let back = Point::new(tip.x - ux * head_len * 1.08, tip.y - uy * head_len * 1.08);
            let notch = Point::new(tip.x - ux * head_len * 0.70, tip.y - uy * head_len * 0.70);
            let wing = half_w * 1.08;
            sink.move_to(tip.x, tip.y);
            sink.line_to(back.x + px * wing, back.y + py * wing);
            sink.line_to(notch.x, notch.y);
            sink.line_to(back.x - px * wing, back.y - py * wing);
            sink.close();
        }
        EndpointStyle::OpenArrow => {
            let base = Point::new(tip.x - ux * head_len * 0.88, tip.y - uy * head_len * 0.88);
            sink.move_to(base.x + px * half_w, base.y + py * half_w);
            sink.line_to(tip.x, tip.y);
            sink.line_to(base.x - px * half_w, base.y - py * half_w);
        }
        EndpointStyle::Circle => {
            let r = (head_len * 0.34).max(1.5);
            let cx = tip.x - ux * r;
            let cy = tip.y - uy * r;
            emit_ellipse(sink, cx, cy, r, r);
        }
        EndpointStyle::Diamond => {
            let mid = Point::new(tip.x - ux * head_len * 0.52, tip.y - uy * head_len * 0.52);
            let tail = Point::new(tip.x - ux * head_len * 1.04, tip.y - uy * head_len * 1.04);
            let wing = half_w * 0.85;
            sink.move_to(tip.x, tip.y);
            sink.line_to(mid.x + px * wing, mid.y + py * wing);
            sink.line_to(tail.x, tail.y);
            sink.line_to(mid.x - px * wing, mid.y - py * wing);
            sink.close();
        }
        EndpointStyle::Bar => {
            let bar_half = half_w * 1.15;
            sink.move_to(tip.x + px * bar_half, tip.y + py * bar_half);
            sink.line_to(tip.x - px * bar_half, tip.y - py * bar_half);
        }
    }
}

/// Outward unit tangents and total arc length of an open polyline.
#[derive(Debug, Clone, Copy)]
pub struct PolylineTangents {
    pub start_dir: (f32, f32),
    pub end_dir: (f32, f32),
    pub total_len: f32,
}

/// Computes outward unit tangents at the start (pointing away from curve interior
/// toward `pts[0]`) and end (pointing away from curve interior toward `pts.last()`).
pub fn polyline_end_tangents(pts: &[Point]) -> Option<PolylineTangents> {
    if pts.len() < 2 {
        return None;
    }
    let total_len: f32 = pts.windows(2).map(|w| w[0].distance(w[1])).sum();
    if total_len < 0.5 {
        return None;
    }
    let first = pts[0];
    let after_first = pts
        .iter()
        .skip(1)
        .find(|p| first.distance(**p) > 0.5)
        .copied()
        .unwrap_or(pts[1]);
    let sdx = first.x - after_first.x;
    let sdy = first.y - after_first.y;
    let slen = sdx.hypot(sdy).max(1e-5);
    let start_dir = (sdx / slen, sdy / slen);

    let last = *pts.last().unwrap();
    let before_last = pts
        .iter()
        .rev()
        .skip(1)
        .find(|p| last.distance(**p) > 0.5)
        .copied()
        .unwrap_or(pts[pts.len() - 2]);
    let edx = last.x - before_last.x;
    let edy = last.y - before_last.y;
    let elen = edx.hypot(edy).max(1e-5);
    let end_dir = (edx / elen, edy / elen);

    Some(PolylineTangents {
        start_dir,
        end_dir,
        total_len,
    })
}

/// Emits a smooth horizontal squiggly underline from `x0` to `x1` along baseline `y`.
pub fn emit_squiggly_line<S: PathSink>(sink: &mut S, x0: f32, x1: f32, y: f32, unit_px: f32) {
    let span = x1 - x0;
    if span < 1.0 {
        return;
    }
    let half_wave = (2.8 * unit_px).max(2.0);
    let amp = (1.15 * unit_px).max(0.85);
    let count = (span / half_wave).round().max(1.0) as usize;
    let step = span / count as f32;
    sink.move_to(x0, y);
    for i in 0..count {
        let sx = x0 + i as f32 * step;
        let ex = x0 + (i + 1) as f32 * step;
        let cx = (sx + ex) * 0.5;
        let dir = if i % 2 == 0 { -1.0 } else { 1.0 };
        sink.quad_to(cx, y + dir * amp * 1.4, ex, y);
    }
}

/// Computes the unpadded screen-space glyph-box rectangle for a single text
/// markup quad, used by underline/squiggly/strikeout so lines hug the selected
/// text's baseline without drifting onto the line below.
pub fn text_markup_rect_screen(a: NormPoint, b: NormPoint, tf: PaperFrame) -> Rectangle {
    let p0 = tf.norm_to_screen(a);
    let p1 = tf.norm_to_screen(b);
    Rectangle::new(
        Point::new(p0.x.min(p1.x), p0.y.min(p1.y)),
        Size::new((p1.x - p0.x).abs(), (p1.y - p0.y).abs()),
    )
}

/// Vertical screen coordinate for underline (`squiggly = false`) or squiggly
/// underline (`squiggly = true`), tucked cleanly under the glyph descender line
/// without touching the top of the next text row.
pub fn text_underline_y(raw_rect: Rectangle, unit_px: f32, squiggly: bool) -> f32 {
    let lift = if squiggly {
        (raw_rect.height * 0.14).clamp(1.2 * unit_px, 3.6 * unit_px)
    } else {
        (raw_rect.height * 0.16).clamp(1.4 * unit_px, 4.0 * unit_px)
    };
    raw_rect.y + (raw_rect.height - lift).max(raw_rect.height * 0.65)
}

/// Computes the screen-space rectangle and corner radius for a single highlight quad,
/// scaling optical vertical padding and corner rounding proportionally with `unit_px`.
pub fn highlight_quad_screen(
    a: NormPoint,
    b: NormPoint,
    tf: PaperFrame,
    unit_px: f32,
) -> (Rectangle, f32) {
    let p0 = tf.norm_to_screen(a);
    let p1 = tf.norm_to_screen(b);
    let pad_y = 0.35 * unit_px;
    let tl = Point::new(p0.x.min(p1.x), p0.y.min(p1.y) - pad_y);
    let size = Size::new((p1.x - p0.x).abs(), (p1.y - p0.y).abs() + pad_y * 2.0);
    let radius = (2.2 * unit_px).max(1.0);
    (Rectangle::new(tl, size), radius)
}

/// Computes screen-space rectangles and corner radii for a multi-line highlight
/// quad list, trimming any vertical overlap between horizontally overlapping
/// adjacent lines so semi-transparent highlight bands never double-darken.
pub fn highlight_quads_screen(
    quads: &[(NormPoint, NormPoint)],
    tf: PaperFrame,
    unit_px: f32,
) -> Vec<(Rectangle, f32)> {
    let mut rects: Vec<(Rectangle, f32)> = quads
        .iter()
        .map(|&(a, b)| highlight_quad_screen(a, b, tf, unit_px))
        .collect();
    if rects.len() < 2 {
        return rects;
    }

    let min_gap = (0.85 * unit_px).max(0.6);
    let mut order: Vec<usize> = (0..rects.len()).collect();
    order.sort_by(|&a, &b| {
        rects[a]
            .0
            .y
            .total_cmp(&rects[b].0.y)
            .then_with(|| rects[a].0.x.total_cmp(&rects[b].0.x))
    });

    for idx_i in 0..order.len() {
        let i = order[idx_i];
        for &j in &order[idx_i + 1..] {
            let ri = rects[i].0;
            let rj = rects[j].0;
            let ri_bot = ri.y + ri.height;
            if rj.y > ri_bot + min_gap {
                break;
            }
            let same_row = (rj.y - ri.y).abs() < ri.height.min(rj.height) * 0.45;
            if same_row {
                continue;
            }
            let horiz_overlap = ri.x.max(rj.x) < (ri.x + ri.width).min(rj.x + rj.width);
            if !horiz_overlap {
                continue;
            }
            if ri_bot + min_gap > rj.y {
                let mid = (ri_bot + rj.y) * 0.5;
                let half_gap = min_gap * 0.5;
                let min_hi = (ri.height * 0.45).max(1.0);
                let min_hj = (rj.height * 0.45).max(1.0);
                let rj_bot = rj.y + rj.height;
                let new_ri_bot = (mid - half_gap).max(ri.y + min_hi);
                let new_rj_top = (mid + half_gap).min(rj_bot - min_hj);
                let (final_i_bot, final_j_top) = if new_ri_bot <= new_rj_top {
                    (new_ri_bot, new_rj_top)
                } else {
                    let split = (new_ri_bot + new_rj_top) * 0.5;
                    (split, split)
                };
                rects[i].0.height = (final_i_bot - ri.y).max(1.0);
                rects[j].0.y = final_j_top;
                rects[j].0.height = (rj_bot - final_j_top).max(1.0);
            }
        }
    }

    rects
}

/// Single concentric layer of the 16-step analytical Gaussian bubble drop shadow.
#[derive(Debug, Clone, Copy)]
pub struct BubbleShadowStep {
    pub rect: Rectangle,
    pub radius: f32,
    pub alpha: f32,
}

/// Generates the 16-step analytical Gaussian ambient shadow layers for a bubble body.
/// All radii and vertical offsets scale linearly with `m.font_px` so screen rendering,
/// 216 DPI PDF Stamps, and 300 DPI PNG exports produce identical shadow falloff.
pub fn bubble_shadow_steps(
    body: Rectangle,
    m: BubbleMetrics,
    is_light: bool,
    opacity: f32,
) -> Vec<BubbleShadowStep> {
    const SHADOW_STEPS: usize = 16;
    let op = opacity.clamp(0.1, 1.0);
    let blur_r = (m.font_px * 0.42).max(2.0);
    let offset_y = (m.font_px * 0.14).max(0.5);
    let peak_alpha = if is_light { 0.075 } else { 0.11 } * op;
    let base_r = (body.width.min(body.height) * 0.5).min(m.max_corner_r);

    let gaussian = |u: f32| -> f32 {
        let fade = 1.0 - u;
        peak_alpha * (-3.6 * u * u).exp() * fade * fade
    };

    let mut out = Vec::with_capacity(SHADOW_STEPS);
    let mut prev_cum = 0.0_f32;
    for i in 0..SHADOW_STEPS {
        let u = 1.0 - (i + 1) as f32 / SHADOW_STEPS as f32;
        let target_cum = gaussian(u);
        let step_alpha = ((target_cum - prev_cum) / (1.0 - prev_cum).max(1e-4)).clamp(0.0, 1.0);
        prev_cum = target_cum;
        if step_alpha < 0.0005 {
            continue;
        }
        let expand = u * blur_r;
        let dy = (0.30 + 0.70 * u) * offset_y;
        let rect = Rectangle::new(
            Point::new(body.x - expand, body.y - expand + dy),
            Size::new(body.width + expand * 2.0, body.height + expand * 2.0),
        );
        out.push(BubbleShadowStep {
            rect,
            radius: base_r + expand * 0.65,
            alpha: step_alpha,
        });
    }
    out
}

/// Emits an Adobe Acrobat-style compact sticky note speech-bubble badge path
/// (rounded square with a crisp bottom-left pointer tail) inside `rect`.
pub fn emit_sticky_note_badge<S: PathSink>(sink: &mut S, rect: Rectangle) {
    if rect.width <= 0.5 || rect.height <= 0.5 {
        return;
    }
    let x0 = rect.x;
    let y0 = rect.y;
    let w = rect.width;
    let h = rect.height;
    let body_h = h * 0.80;
    let x1 = x0 + w;
    let yb = y0 + body_h;
    let r = (w.min(body_h) * 0.24).max(1.5);
    let k = r * KAPPA;

    // Top edge
    sink.move_to(x0 + r, y0);
    sink.line_to(x1 - r, y0);
    sink.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
    // Right edge
    sink.line_to(x1, yb - r);
    sink.cubic_to(x1, yb - r + k, x1 - r + k, yb, x1 - r, yb);
    // Bottom edge with compact Acrobat-like pointer tail on bottom-left
    sink.line_to(x0 + w * 0.44, yb);
    sink.line_to(x0 + w * 0.16, y0 + h);
    sink.line_to(x0 + w * 0.22, yb);
    sink.line_to(x0 + r, yb);
    sink.cubic_to(x0 + r - k, yb, x0, yb - r + k, x0, yb - r);
    // Left edge
    sink.line_to(x0, y0 + r);
    sink.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    sink.close();
}

/// Emits the three clean horizontal note glyph lines inside a sticky note badge.
pub fn emit_sticky_note_lines<S: PathSink>(sink: &mut S, rect: Rectangle) {
    if rect.width <= 0.5 || rect.height <= 0.5 {
        return;
    }
    let x0 = rect.x + rect.width * 0.24;
    let x1_full = rect.x + rect.width * 0.76;
    let x1_short = rect.x + rect.width * 0.58;
    let y1 = rect.y + rect.height * 0.25;
    let y2 = rect.y + rect.height * 0.42;
    let y3 = rect.y + rect.height * 0.59;

    sink.move_to(x0, y1);
    sink.line_to(x1_full, y1);
    sink.move_to(x0, y2);
    sink.line_to(x1_full, y2);
    sink.move_to(x0, y3);
    sink.line_to(x1_short, y3);
}
