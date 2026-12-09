//! OCR selection works in source-image pixels and UTF-8 ranges, independent of
//! zoom, Win32 handles and the recognition backend.
use gooosnip_ocr::{OcrResult, Point};

struct Glyph {
    line: usize,
    start: usize,
    end: usize,
    corners: [Point; 4],
}
pub(crate) struct Selection {
    pub(crate) result: OcrResult,
    glyphs: Vec<Glyph>,
    anchor: Option<usize>,
    focus: Option<usize>,
    dragging: bool,
}
impl Selection {
    pub(crate) fn new(result: OcrResult) -> Self {
        let mut glyphs = vec![];
        for (index, line) in result.lines.iter().enumerate() {
            let start = glyphs.len();
            for span in &line.spans {
                if span.range.start < span.range.end && line.text.get(span.range.clone()).is_some()
                {
                    glyphs.push(Glyph {
                        line: index,
                        start: span.range.start,
                        end: span.range.end,
                        corners: span.corners,
                    });
                }
            }
            // A backend without character positions still allows selecting lines.
            if glyphs.len() == start && !line.text.is_empty() {
                glyphs.push(Glyph {
                    line: index,
                    start: 0,
                    end: line.text.len(),
                    corners: line.corners,
                });
            }
        }
        Self {
            result,
            glyphs,
            anchor: None,
            focus: None,
            dragging: false,
        }
    }
    pub(crate) fn hit(&self, point: Point) -> Option<usize> {
        self.glyphs
            .iter()
            .enumerate()
            .filter(|(_, g)| in_quad(g.corners, point, 1.0))
            .min_by(|(_, a), (_, b)| {
                distance(center(a.corners), point).total_cmp(&distance(center(b.corners), point))
            })
            .map(|(i, _)| i)
    }
    pub(crate) fn hit_line(&self, point: Point) -> Option<usize> {
        self.hit(point).map(|index| self.glyphs[index].line)
    }
    pub(crate) fn has_text(&self) -> bool {
        !self.glyphs.is_empty() && !self.result.text().trim().is_empty()
    }
    pub(crate) fn has_selection(&self) -> bool {
        self.range().is_some()
    }
    fn nearest(&self, point: Point) -> Option<usize> {
        let line = self
            .result
            .lines
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let cost = |quad: [Point; 4]| {
                    let c = center(quad);
                    let dx = quad[1].x - quad[0].x;
                    let dy = quad[1].y - quad[0].y;
                    let length = dx.hypot(dy).max(1.0);
                    let across =
                        ((point.x - c.x) * (-dy / length) + (point.y - c.y) * (dx / length)).abs();
                    let height = (quad[3].x - quad[0].x)
                        .hypot(quad[3].y - quad[0].y)
                        .max(1.0);
                    ((across - height / 2.0).max(0.0), distance(c, point))
                };
                let a = cost(a.corners);
                let b = cost(b.corners);
                a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
            })
            .map(|(i, _)| i)?;
        self.glyphs
            .iter()
            .enumerate()
            .filter(|(_, g)| g.line == line)
            .min_by(|(_, a), (_, b)| {
                distance(center(a.corners), point).total_cmp(&distance(center(b.corners), point))
            })
            .map(|(i, _)| i)
    }
    pub(crate) fn begin(&mut self, point: Point) -> bool {
        self.anchor = self.hit(point);
        self.focus = self.anchor;
        self.dragging = self.anchor.is_some();
        self.dragging
    }
    pub(crate) fn update(&mut self, point: Point) {
        if self.dragging {
            self.focus = self.nearest(point);
        }
    }
    pub(crate) fn end(&mut self) {
        self.dragging = false;
    }
    pub(crate) fn is_dragging(&self) -> bool {
        self.dragging
    }
    pub(crate) fn select_all(&mut self) {
        self.anchor = (!self.glyphs.is_empty()).then_some(0);
        self.focus = self.glyphs.len().checked_sub(1);
        self.dragging = false;
    }
    pub(crate) fn select_line(&mut self, point: Point) {
        if let Some(index) = self.hit(point) {
            let line = self.glyphs[index].line;
            self.anchor = self.glyphs.iter().position(|g| g.line == line);
            self.focus = self.glyphs.iter().rposition(|g| g.line == line);
            self.dragging = false;
        }
    }
    fn range(&self) -> Option<(usize, usize)> {
        let (a, b) = (self.anchor?, self.focus?);
        Some((a.min(b), a.max(b)))
    }
    pub(crate) fn text(&self) -> String {
        let Some((start, end)) = self.range() else {
            return String::new();
        };
        let first = &self.glyphs[start];
        let last = &self.glyphs[end];
        (first.line..=last.line)
            .map(|i| {
                let text = &self.result.lines[i].text;
                let from = if i == first.line { first.start } else { 0 };
                let to = if i == last.line { last.end } else { text.len() };
                &text[from..to]
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub(crate) fn highlights(&self) -> Vec<[Point; 4]> {
        let Some((start, end)) = self.range() else {
            return vec![];
        };
        let mut out = vec![];
        let mut first = start;
        while first <= end {
            let mut last = first;
            while last < end && self.glyphs[last + 1].line == self.glyphs[first].line {
                last += 1;
            }
            let (a, b) = (self.glyphs[first].corners, self.glyphs[last].corners);
            out.push([a[0], b[1], b[2], a[3]]);
            first = last + 1;
        }
        out
    }
}
fn center(quad: [Point; 4]) -> Point {
    Point {
        x: quad.iter().map(|p| p.x).sum::<f32>() / 4.0,
        y: quad.iter().map(|p| p.y).sum::<f32>() / 4.0,
    }
}
fn distance(a: Point, b: Point) -> f32 {
    (a.x - b.x).powi(2) + (a.y - b.y).powi(2)
}
pub(crate) fn in_quad(quad: [Point; 4], point: Point, padding: f32) -> bool {
    let mut positive = false;
    let mut negative = false;
    let mut area = 0.0;
    for i in 0..4 {
        let (a, b) = (quad[i], quad[(i + 1) % 4]);
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let cross = dx * (point.y - a.y) - dy * (point.x - a.x);
        let tolerance = padding * dx.hypot(dy);
        positive |= cross > tolerance;
        negative |= cross < -tolerance;
        area += a.x * b.y - b.x * a.y;
    }
    area.abs() > 0.1 && !(positive && negative)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gooosnip_ocr::{TextLine, TextSpan};
    fn quad(x: f32, y: f32, w: f32) -> [Point; 4] {
        [
            Point { x, y },
            Point { x: x + w, y },
            Point {
                x: x + w,
                y: y + 10.0,
            },
            Point { x, y: y + 10.0 },
        ]
    }
    fn document() -> Selection {
        let lines = ["甲乙丙", "Rust FFI", "A😀B"]
            .iter()
            .enumerate()
            .map(|(row, text)| {
                let y = row as f32 * 20.0;
                let spans = text
                    .char_indices()
                    .enumerate()
                    .filter(|(_, (_, c))| !c.is_whitespace())
                    .map(|(i, (start, c))| TextSpan {
                        range: start..start + c.len_utf8(),
                        confidence: Some(1.0),
                        corners: quad(i as f32 * 10.0, y, 10.0),
                    })
                    .collect();
                TextLine {
                    text: (*text).into(),
                    confidence: Some(1.0),
                    corners: quad(0.0, y, text.chars().count() as f32 * 10.0),
                    spans,
                }
            })
            .collect();
        Selection::new(OcrResult {
            backend: "test",
            width: 100,
            height: 60,
            lines,
        })
    }
    #[test]
    fn selects_partial_chinese_and_keeps_spaces_and_reverse_cross_line_order() {
        let mut doc = document();
        assert!(doc.begin(Point { x: 15.0, y: 5.0 }));
        doc.update(Point { x: 25.0, y: 5.0 });
        doc.end();
        assert_eq!(doc.text(), "乙丙");
        doc.begin(Point { x: 75.0, y: 25.0 });
        doc.update(Point { x: 15.0, y: 5.0 });
        doc.end();
        assert_eq!(doc.text(), "乙丙\nRust FFI");
        assert_eq!(doc.highlights().len(), 2);
        doc.select_line(Point { x: 5.0, y: 25.0 });
        assert_eq!(doc.text(), "Rust FFI");
        doc.begin(Point { x: 15.0, y: 45.0 });
        doc.end();
        assert_eq!(doc.text(), "😀");
        doc.begin(Point { x: 90.0, y: 55.0 });
        assert!(doc.text().is_empty());
        doc.select_all();
        assert_eq!(doc.text(), "甲乙丙\nRust FFI\nA😀B");
    }
    #[test]
    fn dragging_past_line_end_stays_on_that_line_and_polygons_handle_rotation() {
        let mut doc = document();
        doc.begin(Point { x: 5.0, y: 5.0 });
        doc.update(Point { x: 90.0, y: 5.0 });
        assert_eq!(doc.text(), "甲乙丙");
        let rotated = [
            Point { x: 10.0, y: 0.0 },
            Point { x: 20.0, y: 10.0 },
            Point { x: 10.0, y: 20.0 },
            Point { x: 0.0, y: 10.0 },
        ];
        assert!(in_quad(rotated, Point { x: 10.0, y: 10.0 }, 0.0));
        assert!(!in_quad(rotated, Point { x: 0.0, y: 0.0 }, 0.0));
    }
}
