//! Engraved pages as a PDF file. They are outlines only, so nothing but paths is written.

use crate::Page;
use std::fmt::Write;
use usvg::tiny_skia_path::PathSegment;

/// A4 across, in points.
const ACROSS: f32 = 595.276;

pub fn pdf(pages: &[Page]) -> Vec<u8> {
    let mut out = b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut places = Vec::new();
    let mut object = |out: &mut Vec<u8>, n: usize, body: &[u8]| {
        places.push((n, out.len()));
        out.extend(format!("{n} 0 obj\n").bytes());
        out.extend(body);
        out.extend(b"\nendobj\n");
    };
    // 1 is the catalog and 2 the list of pages; each page has two objects from 3 on.
    object(&mut out, 1, b"<< /Type /Catalog /Pages 2 0 R >>");
    let kids: String = (0..pages.len()).map(|i| format!("{} 0 R ", 3 + i * 2)).collect();
    object(&mut out, 2, format!("<< /Type /Pages /Count {} /Kids [ {kids}] >>", pages.len()).as_bytes());
    for (i, p) in pages.iter().enumerate() {
        let scale = ACROSS / p.width.max(1.0);
        let height = p.height * scale;
        let n = 3 + i * 2;
        let page = format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {ACROSS} {height}] /Resources << >> /Contents {} 0 R >>", n + 1);
        object(&mut out, n, page.as_bytes());
        let drawn = miniz_oxide::deflate::compress_to_vec_zlib(drawing(p, scale, height).as_bytes(), 7);
        let mut body = format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", drawn.len()).into_bytes();
        body.extend(drawn);
        body.extend(b"\nendstream");
        object(&mut out, n + 1, &body);
    }
    let table = out.len();
    let mut end = format!("xref\n0 {}\n0000000000 65535 f \n", places.len() + 1);
    for (_, at) in &places {
        let _ = writeln!(end, "{at:010} 00000 n ");
    }
    let _ = write!(end, "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n", places.len() + 1);
    out.extend(end.bytes());
    out
}

fn drawing(p: &Page, scale: f32, height: f32) -> String {
    let mut d = String::new();
    // Up is up in a PDF.
    let _ = writeln!(d, "{scale:.6} 0 0 {:.6} 0 {height:.3} cm 0 g 0 G", -scale);
    for (path, t, width) in p.outlines() {
        let _ = writeln!(d, "q {:.6} {:.6} {:.6} {:.6} {:.4} {:.4} cm", t.sx, t.ky, t.kx, t.sy, t.tx, t.ty);
        let mut at = [0.0f32; 2];
        for s in path {
            at = segment(&mut d, s, at);
        }
        let _ = match width {
            Some(w) => writeln!(d, "{w:.3} w S Q"),
            None => writeln!(d, "f Q"),
        };
    }
    d
}

fn segment(d: &mut String, s: PathSegment, at: [f32; 2]) -> [f32; 2] {
    match s {
        PathSegment::MoveTo(p) => {
            let _ = write!(d, "{:.3} {:.3} m ", p.x, p.y);
            [p.x, p.y]
        }
        PathSegment::LineTo(p) => {
            let _ = write!(d, "{:.3} {:.3} l ", p.x, p.y);
            [p.x, p.y]
        }
        // A curve with one handle is one with two, each two thirds of the way to it.
        PathSegment::QuadTo(c, p) => {
            let near = |a: f32, c: f32| a + (c - a) * 2.0 / 3.0;
            let (x1, y1, x2, y2) = (near(at[0], c.x), near(at[1], c.y), near(p.x, c.x), near(p.y, c.y));
            let _ = write!(d, "{x1:.3} {y1:.3} {x2:.3} {y2:.3} {:.3} {:.3} c ", p.x, p.y);
            [p.x, p.y]
        }
        PathSegment::CubicTo(a, b, p) => {
            let _ = write!(d, "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c ", a.x, a.y, b.x, b.y, p.x, p.y);
            [p.x, p.y]
        }
        PathSegment::Close => {
            d.push_str("h ");
            at
        }
    }
}
