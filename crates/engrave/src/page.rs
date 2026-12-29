//! A page as it is engraved: its outlines, and where the notes and staves are on it.

use usvg::tiny_skia_path::PathSegment;

/// The paper a score is laid out on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paper {
    /// In tenths of a millimetre.
    pub width: u32,
    pub height: u32,
    /// How large the staves are; 100 for a staff of 7 mm.
    pub percent: u32,
}

impl Paper {
    pub const A4: Self = Self { width: 2100, height: 2970, percent: 100 };
}

/// One staff in one measure.
#[derive(Debug, Clone, PartialEq)]
pub struct Staff {
    /// The measure, from 0.
    pub measure: usize,
    /// Which one of the measure's staves, from the top.
    pub index: usize,
    pub left: f32,
    pub right: f32,
    /// The top line, and the bottom one.
    pub top: f32,
    pub bottom: f32,
}

/// A note head or a rest, by the id it has in the MusicXML.
#[derive(Debug, Clone, PartialEq)]
pub struct Sign {
    pub id: String,
    /// The left edge of a head and its middle.
    pub x: f32,
    pub y: f32,
}

/// One engraved page. Its places are in units of its own, `width` across.
pub struct Page {
    pub width: f32,
    pub height: f32,
    pub staves: Vec<Staff>,
    pub signs: Vec<Sign>,
    tree: usvg::Tree,
}

impl Page {
    pub(crate) fn read(svg: &str) -> Option<Self> {
        let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
        let (width, height) = (tree.size().width(), tree.size().height());
        let doc = roxmltree::Document::parse(svg).ok()?;
        let inner = doc.descendants().find(|n| n.attribute("class") == Some("definition-scale"))?;
        let across: f32 = inner.attribute("viewBox")?.split_whitespace().nth(2)?.parse().ok()?;
        let mut page = Self { width, height, staves: Vec::new(), signs: Vec::new(), tree };
        page.gather(inner, [0.0, 0.0], width / across.max(1.0), None);
        Some(page)
    }

    fn gather(&mut self, node: roxmltree::Node<'_, '_>, from: [f32; 2], scale: f32, measure: Option<usize>) {
        for n in node.children().filter(roxmltree::Node::is_element) {
            let by = moved(n);
            let at = [from[0] + by[0], from[1] + by[1]];
            // What an element is comes first in its class.
            let class = n.attribute("class").and_then(|c| c.split_whitespace().next()).unwrap_or_default();
            let mut measure = measure;
            match class {
                "measure" => measure = n.attribute("id").and_then(|id| id.rsplit('-').next()?.parse().ok()),
                "staff" => self.staff(n, at, scale, measure),
                "note" | "rest" | "mRest" => self.sign(n, at, scale),
                _ => {}
            }
            self.gather(n, at, scale, measure);
        }
    }

    fn staff(&mut self, n: roxmltree::Node<'_, '_>, at: [f32; 2], scale: f32, measure: Option<usize>) {
        let lines: Vec<[f32; 4]> =
            n.children().filter(|c| c.has_tag_name("path")).filter_map(|c| line(c.attribute("d")?)).filter(|l| l[1] == l[3]).collect();
        let (Some(first), Some(last), Some(measure)) = (lines.first(), lines.last(), measure) else { return };
        let index = self.staves.iter().rev().take_while(|s| s.measure == measure).count();
        self.staves.push(Staff {
            measure,
            index,
            left: (at[0] + first[0]) * scale,
            right: (at[0] + first[2]) * scale,
            top: (at[1] + first[1]) * scale,
            bottom: (at[1] + last[1]) * scale,
        });
    }

    fn sign(&mut self, n: roxmltree::Node<'_, '_>, at: [f32; 2], scale: f32) {
        let rest = n.attribute("class").is_some_and(|c| !c.starts_with("note"));
        let head = if rest { Some(n) } else { n.children().find(|c| c.attribute("class").is_some_and(|c| c.starts_with("notehead"))) };
        let glyph = head.and_then(|h| h.descendants().find(|c| c.has_tag_name("use")));
        if let (Some(id), Some(glyph)) = (n.attribute("id"), glyph) {
            let by = moved(glyph);
            self.signs.push(Sign { id: id.to_owned(), x: (at[0] + by[0]) * scale, y: (at[1] + by[1]) * scale });
        }
    }

    /// Draws it `width` pixels wide, black on nothing, as the coverage of each pixel; and how high it is.
    pub fn draw(&self, width: u32) -> Option<(Vec<u8>, u32)> {
        let scale = width as f32 / self.width.max(1.0);
        let height = (self.height * scale).round().max(1.0) as u32;
        let mut map = resvg::tiny_skia::Pixmap::new(width, height)?;
        resvg::render(&self.tree, usvg::Transform::from_scale(scale, scale), &mut map.as_mut());
        Some((map.data().as_chunks::<4>().0.iter().map(|p| p[3]).collect(), height))
    }

    /// Every outline on it, in its units: the path, how it is placed, and the width of its line, or none when it is filled.
    pub(crate) fn outlines(&self) -> Vec<(Vec<PathSegment>, usvg::Transform, Option<f32>)> {
        let mut all = Vec::new();
        outlines(self.tree.root(), &mut all);
        all
    }
}

fn outlines(group: &usvg::Group, into: &mut Vec<(Vec<PathSegment>, usvg::Transform, Option<f32>)>) {
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => outlines(g, into),
            usvg::Node::Path(p) if p.is_visible() => {
                let path: Vec<PathSegment> = p.data().segments().collect();
                if p.fill().is_some() {
                    into.push((path.clone(), p.abs_transform(), None));
                }
                if let Some(s) = p.stroke() {
                    into.push((path, p.abs_transform(), Some(s.width().get())));
                }
            }
            _ => {}
        }
    }
}

/// The two numbers of a `translate(x, y)`.
fn moved(n: roxmltree::Node<'_, '_>) -> [f32; 2] {
    let by = n.attribute("transform").and_then(|t| {
        let inside = t.split("translate(").nth(1)?.split(')').next()?;
        let mut v = inside.split([',', ' ']).filter(|p| !p.is_empty()).filter_map(|p| p.parse::<f32>().ok());
        Some([v.next()?, v.next().unwrap_or(0.0)])
    });
    by.unwrap_or([0.0; 2])
}

/// The ends of a path that is one straight line.
fn line(d: &str) -> Option<[f32; 4]> {
    let numbers: Vec<f32> = d.split(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-'))).filter_map(|p| p.parse().ok()).collect();
    <[f32; 4]>::try_from(numbers).ok()
}
