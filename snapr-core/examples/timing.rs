use snapr_core::*;
use std::{time::Instant, hint::black_box};

fn main() {
    let mut img = Image {
        width: 2880,
        height: 1800,
        rgba: vec![255; 2880 * 1800 * 4]
    };
    for (i, p) in img.rgba.chunks_exact_mut(4).enumerate() {
        p[0] = (i / 2880) as u8;
        p[1] = (i / 32) as u8;
    }
    let mut d = Document::new(img, 2.);
    d.shapes.push(Shape {
        id: 1,
        kind: ShapeKind::Rect(Rect { x: 120., y: 80., w: 800., h: 450. }),
        color: Rgba(255, 0, 0, 255),
        stroke: 3.
    });
    for _ in 0..3 {
        let start = Instant::now();
        for _ in 0..10 {
            black_box(render::render(&d, 2.));
        }
        println!("frame {:?} ", start.elapsed() / 10);
        let start = Instant::now();
        let png = export::encode_png(&d.base);
        println!("png {:?} {} bytes", start.elapsed(), png.len());
    }
}
