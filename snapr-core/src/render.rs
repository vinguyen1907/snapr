use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapMut, Stroke, Transform,
};

use crate::history::Document;
use crate::imageops;
use crate::shapes::{Shape, ShapeKind};
use crate::text::draw_text;
use crate::types::{Image, Point, Rect};

/// Pixelation block edge at scale 1.0, in pixels.
const BLUR_BLOCK: f32 = 10.0;

/// Renders the document at `out_scale` pixels per point. Shapes are in points.
pub fn render(doc: &Document, out_scale: f32) -> Image {
    render_with_shapes(doc, &doc.shapes, out_scale)
}

/// Render previews without cloning the screenshot to replace the shape list.
pub fn render_with_shapes(doc: &Document, shapes: &[Shape], out_scale: f32) -> Image {
    let (wp, hp) = doc.size_points();
    let out_w = ((wp * out_scale).round() as u32).max(1);
    let out_h = ((hp * out_scale).round() as u32).max(1);

    // Base layer (+ blurs, which only ever see the base).
    let mut base = if (out_scale - doc.scale).abs() < 1e-6 && (out_w, out_h) == (doc.base.width, doc.base.height) {
        doc.base.clone()
    } else {
        resample(&doc.base, out_w, out_h)
    };
    let block = ((BLUR_BLOCK * out_scale).round() as u32).max(1);
    for s in shapes {
        if let ShapeKind::Blur(r) = &s.kind {
            imageops::pixelate(&mut base, r.scaled(out_scale), block);
        }
    }

    // Opaque display pixels already have the representation tiny-skia expects.
    // Source-over drawing on opaque pixels preserves full alpha.
    if base.rgba.chunks_exact(4).all(|p| p[3] == 255) {
        if shapes.iter().all(|s| matches!(s.kind, ShapeKind::Blur(_))) {
            return base;
        }
        let size = tiny_skia::IntSize::from_wh(out_w, out_h).expect("nonzero dimensions");
        let mut pixmap = Pixmap::from_vec(base.rgba, size).expect("valid image length");
        for s in shapes {
            draw_shape(&mut pixmap, s, out_scale);
        }
        base.rgba = pixmap.take();
        return base;
    }

    let mut pixmap = Pixmap::new(out_w, out_h).expect("non-zero pixmap size");
    for (dst, src) in pixmap.data_mut().chunks_mut(4).zip(base.rgba.chunks(4)) {
        let a = src[3] as u32;
        for c in 0..3 {
            dst[c] = ((src[c] as u32 * a + 127) / 255) as u8;
        }
        dst[3] = src[3];
    }

    for s in shapes {
        draw_shape(&mut pixmap, s, out_scale);
    }

    let mut rgba = Vec::with_capacity(pixmap.data().len());
    for px in pixmap.pixels() {
        let c = px.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Image { width: out_w, height: out_h, rgba }
}

/// Nearest-neighbour resample to the output size.
fn resample(src: &Image, w: u32, h: u32) -> Image {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let sy = ((y as u64 * src.height as u64) / h as u64).min(src.height.saturating_sub(1) as u64) as usize;
        for x in 0..w {
            let sx = ((x as u64 * src.width as u64) / w as u64).min(src.width.saturating_sub(1) as u64) as usize;
            let i = (sy * src.width as usize + sx) * 4;
            rgba.extend_from_slice(&src.rgba[i..i + 4]);
        }
    }
    Image { width: w, height: h, rgba }
}

fn paint_for(s: &Shape) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(s.color.0, s.color.1, s.color.2, s.color.3));
    paint.anti_alias = true;
    paint
}

fn stroke_for(width: f32, cap: LineCap, join: LineJoin) -> Stroke {
    Stroke { width: width.max(0.1), line_cap: cap, line_join: join, ..Stroke::default() }
}

fn sk_rect(r: Rect, k: f32) -> Option<tiny_skia::Rect> {
    tiny_skia::Rect::from_xywh(r.x * k, r.y * k, r.w * k, r.h * k)
}

fn polyline(pts: &[Point], k: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let (first, rest) = pts.split_first()?;
    pb.move_to(first.x * k, first.y * k);
    for q in rest {
        pb.line_to(q.x * k, q.y * k);
    }
    pb.finish()
}

fn draw_polyline(pm: &mut PixmapMut, s: &Shape, pts: &[Point], k: f32) {
    let width = s.stroke * k;
    let paint = paint_for(s);
    match pts {
        [] => {}
        [q] => {
            if let Some(path) = PathBuilder::from_circle(q.x * k, q.y * k, width / 2.0) {
                pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
        _ => {
            if let Some(path) = polyline(pts, k) {
                let stroke = stroke_for(width, LineCap::Round, LineJoin::Round);
                pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
    }
}

fn draw_arrow(pm: &mut PixmapMut, s: &Shape, from: Point, to: Point, k: f32) {
    let (fx, fy, tx, ty) = (from.x * k, from.y * k, to.x * k, to.y * k);
    let (dx, dy) = (tx - fx, ty - fy);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 0.5 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let width = s.stroke * k;
    let head_len = (width * 4.0).min(len);
    let half = head_len * 0.5;
    let (bx, by) = (tx - ux * head_len, ty - uy * head_len);
    let paint = paint_for(s);

    let mut pb = PathBuilder::new();
    pb.move_to(fx, fy);
    pb.line_to(bx, by);
    if let Some(path) = pb.finish() {
        let stroke = stroke_for(width, LineCap::Round, LineJoin::Round);
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
    let mut pb = PathBuilder::new();
    pb.move_to(tx, ty);
    pb.line_to(bx - uy * half, by + ux * half);
    pb.line_to(bx + uy * half, by - ux * half);
    pb.close();
    if let Some(path) = pb.finish() {
        pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_shape(pixmap: &mut Pixmap, s: &Shape, k: f32) {
    if let ShapeKind::Text { origin, text, size } = &s.kind {
        draw_text(pixmap, origin.x * k, origin.y * k, text, size * k, s.color);
        return;
    }
    let mut pm = pixmap.as_mut();
    match &s.kind {
        ShapeKind::Arrow { from, to } => draw_arrow(&mut pm, s, *from, *to, k),
        ShapeKind::Rect(r) => {
            if let Some(rect) = sk_rect(*r, k) {
                let path = PathBuilder::from_rect(rect);
                let stroke = stroke_for(s.stroke * k, LineCap::Butt, LineJoin::Miter);
                pm.stroke_path(&path, &paint_for(s), &stroke, Transform::identity(), None);
            }
        }
        ShapeKind::Ellipse(r) => {
            if let Some(path) = sk_rect(*r, k).and_then(PathBuilder::from_oval) {
                let stroke = stroke_for(s.stroke * k, LineCap::Butt, LineJoin::Round);
                pm.stroke_path(&path, &paint_for(s), &stroke, Transform::identity(), None);
            }
        }
        ShapeKind::Pen(pts) | ShapeKind::Highlight(pts) => draw_polyline(&mut pm, s, pts, k),
        // Blur is applied to the base layer before any shape is drawn; text is handled above.
        ShapeKind::Blur(_) | ShapeKind::Text { .. } => {}
    }
}
