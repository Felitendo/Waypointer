//! Lines drawn with the pointer, fading after a while unless drawings are kept. Keys held while
//! drawing make them straight, a box, or an arrow: see [`Held`].
//!
//! The pointer comes in whole pixels, so a slow line is a staircase. A stroke walks its points
//! every [`STEP`] points, evens that out over a few points around each (a Gaussian), and draws
//! smooth curves through every [`EVERY`]th one. Both ends stay put, so the line always ends
//! under the fingertip. Only the last few curves change while it grows: see [`UNSTABLE`].

use std::sync::atomic::{AtomicU64, Ordering};

pub type Point = [f32; 2];
/// One curve of a line: start, two control points, end.
pub type Cubic = [Point; 4];

/// A drag shorter than this is a tap, not a line.
pub const MIN_DRAG: f32 = 4.0;
/// The line is walked in steps this long, in points.
const STEP: f32 = 1.5;
/// How far the evening out reaches, in steps: its sigma, and where it stops.
const SIGMA: f32 = 3.0;
const RADIUS: usize = 7;
/// Every this many steps, the curve gets a point.
const EVERY: usize = 3;
/// How many curves at a line's end can still change when a point comes in.
pub const UNSTABLE: usize = (RADIUS + 1).div_ceil(EVERY) + 4;

/// How close to a slant of 45° a straight line has to be to snap to it. TinyHand's.
const SNAP: f32 = std::f32::consts::PI / 30.0;
/// A straight line is cut into pieces this long at most, in points, so each lies in few tiles.
const PIECE: f32 = 64.0;

/// The keys held while drawing. Ctrl ends the line in an arrowhead, the others pick the
/// [`Shape`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Held {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// What a drag draws, from where it starts to where it ends.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Shape {
    /// The line as it was drawn.
    #[default]
    Free,
    Line,
    Rectangle,
    Square,
}

impl Held {
    pub fn shape(self) -> Shape {
        match (self.alt, self.shift) {
            (true, false) => Shape::Rectangle,
            (true, true) => Shape::Square,
            (false, true) => Shape::Line,
            (false, false) => Shape::Free,
        }
    }

    /// Whether a key of `other` is not held here.
    pub fn lacks(self, other: Held) -> bool {
        (other.ctrl && !self.ctrl) || (other.shift && !self.shift) || (other.alt && !self.alt)
    }
}

#[derive(Clone, Debug)]
pub struct Stroke {
    /// Names its pictures.
    pub id: u64,
    /// The points as they came in. The last one is where the line ends.
    raw: Vec<Point>,
    pub color: rune::Color,
    pub width: f32,
    pub arrow: bool,
    pub shape: Shape,
    /// Drawn with the pencil, whose lines fade on their own terms.
    pub pencil: bool,
    /// When it was finished, on the app clock. `None` while it is drawn.
    pub finished: Option<f64>,
    /// Goes up with every change, so its pictures know to draw again.
    pub revision: u64,
}

impl Stroke {
    pub fn new(start: Point, color: rune::Color, width: f32) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self { id: NEXT.fetch_add(1, Ordering::Relaxed), raw: vec![start], color, width, arrow: false, shape: Shape::Free, pencil: false, finished: None, revision: 0 }
    }

    pub fn add(&mut self, p: Point) {
        if distance(p, self.end()) < 0.5 {
            return;
        }
        self.raw.push(p);
        self.revision += 1;
    }

    /// Takes on the shape of the keys held.
    pub fn set_held(&mut self, held: Held) {
        let (arrow, shape) = (held.ctrl, held.shape());
        if (self.arrow, self.shape) != (arrow, shape) {
            (self.arrow, self.shape) = (arrow, shape);
            self.revision += 1;
        }
    }

    /// Points every `STEP` along the line, and its end.
    fn walked(&self) -> Vec<Point> {
        let mut out = vec![self.raw[0]];
        let mut left = STEP;
        for pair in self.raw.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let len = distance(a, b);
            let mut at = left;
            while at <= len {
                let t = at / len;
                out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
                at += STEP;
            }
            left = at - len;
        }
        let end = self.end();
        if out.last().is_some_and(|last| distance(*last, end) > 0.01) {
            out.push(end);
        }
        out
    }

    /// The points the curve goes through: the walked line evened out, every `EVERY`th point
    /// and the end. Near the ends the evening out reaches less far, so the ends stay put.
    pub fn smoothed(&self) -> Vec<Point> {
        let p = self.walked();
        let n = p.len();
        let weights: Vec<f32> = (0..=RADIUS).map(|j| (-((j * j) as f32) / (2.0 * SIGMA * SIGMA)).exp()).collect();
        let even = |i: usize| {
            let r = RADIUS.min(i).min(n - 1 - i);
            let (mut x, mut y, mut total) = (0.0, 0.0, 0.0);
            for k in i - r..=i + r {
                let w = weights[k.abs_diff(i)];
                (x, y, total) = (x + p[k][0] * w, y + p[k][1] * w, total + w);
            }
            [x / total, y / total]
        };
        let mut out: Vec<Point> = (0..n).step_by(EVERY).map(even).collect();
        if !(n - 1).is_multiple_of(EVERY) {
            out.push(p[n - 1]);
        }
        out
    }

    /// The line as curves: through the smoothed points (Catmull-Rom), or along the sides of its
    /// shape. Empty for a single point.
    pub fn curve(&self) -> Vec<Cubic> {
        match self.shape {
            Shape::Free => curve_through(&self.smoothed()),
            _ => self.corners().windows(2).flat_map(|side| straight(side[0], side[1])).collect(),
        }
    }

    /// The corners of a straight shape, from its start on. A box ends where it starts.
    fn corners(&self) -> Vec<Point> {
        let (a, b) = (self.raw[0], self.end());
        let (w, h) = (b[0] - a[0], b[1] - a[1]);
        let sides = |w: f32, h: f32| vec![a, [a[0] + w, a[1]], [a[0] + w, a[1] + h], [a[0], a[1] + h], a];
        match self.shape {
            Shape::Free | Shape::Line => vec![a, snapped(a, b)],
            Shape::Rectangle => sides(w, h),
            Shape::Square => {
                let side = w.abs().max(h.abs());
                sides(side.copysign(w), side.copysign(h))
            }
        }
    }

    /// Where the line ends.
    pub fn end(&self) -> Point {
        self.raw[self.raw.len() - 1]
    }

    /// The two strokes of the arrowhead, from the end back, when the line has one. A box never
    /// does.
    pub fn head(&self) -> Vec<[Point; 2]> {
        let line = match self.shape {
            Shape::Free if self.arrow => self.smoothed(),
            Shape::Line if self.arrow => self.corners(),
            _ => return vec![],
        };
        head(&line, (self.width * 3.2).max(14.0))
    }

    /// When it starts to fade: `fade` seconds after it was finished. Kept drawings (`fade` 0)
    /// never do.
    pub fn fades_at(&self, fade: f64) -> Option<f64> {
        self.finished.filter(|_| fade > 0.0).map(|done| done + fade.max(0.5))
    }

    /// How visible it is at `now`: 1 until it fades, then down to 0 over 0.6 s.
    pub fn opacity(&self, now: f64, fade: f64) -> f32 {
        let Some(at) = self.fades_at(fade) else { return 1.0 };
        let t = ((now - at) / 0.6).clamp(0.0, 1.0) as f32;
        1.0 - t * t
    }

    pub fn gone(&self, now: f64, fade: f64) -> bool {
        self.fades_at(fade).is_some_and(|at| now > at + 0.6)
    }
}

pub fn distance(a: Point, b: Point) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// The end of a straight line from `a` to `b`: level, upright or at 45° when it is close to it.
fn snapped(a: Point, b: Point) -> Point {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let step = std::f32::consts::FRAC_PI_4;
    let angle = dy.atan2(dx);
    let nearest = (angle / step).round() * step;
    if (angle - nearest).abs() > SNAP {
        return b;
    }
    let length = dx * nearest.cos() + dy * nearest.sin();
    [a[0] + nearest.cos() * length, a[1] + nearest.sin() * length]
}

/// A straight line in pieces, or nothing when it has no length.
fn straight(a: Point, b: Point) -> Vec<Cubic> {
    let pieces = (distance(a, b) / PIECE).ceil();
    let at = |t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
    (0..pieces as usize).map(|i| [0.0, 1.0, 2.0, 3.0].map(|third| at((i as f32 + third / 3.0) / pieces))).collect()
}

/// Catmull-Rom curves through `p`, as cubic Béziers.
pub fn curve_through(p: &[Point]) -> Vec<Cubic> {
    let n = p.len();
    (0..n.saturating_sub(1))
        .map(|i| {
            let (a, b) = (p[i], p[i + 1]);
            let before = if i > 0 { p[i - 1] } else { a };
            let after = if i + 2 < n { p[i + 2] } else { b };
            [
                a,
                [a[0] + (b[0] - before[0]) / 6.0, a[1] + (b[1] - before[1]) / 6.0],
                [b[0] - (after[0] - a[0]) / 6.0, b[1] - (after[1] - a[1]) / 6.0],
                b,
            ]
        })
        .collect()
}

/// An arrowhead aimed along the last stretch, so a wobble at the very end doesn't twist it.
pub fn head(p: &[Point], size: f32) -> Vec<[Point; 2]> {
    let Some(&end) = p.last() else { return vec![] };
    let back = p.iter().rev().find(|q| distance(end, **q) >= size * 1.2).copied().unwrap_or(p[0]);
    let length = distance(end, back);
    if length <= 1.0 {
        return vec![];
    }
    let len = size.min(length * 0.8);
    let angle = (end[1] - back[1]).atan2(end[0] - back[0]);
    let spread = std::f32::consts::PI / 7.0;
    [-1.0f32, 1.0]
        .iter()
        .map(|side| {
            let a = angle + std::f32::consts::PI + side * spread;
            [end, [end[0] + a.cos() * len, end[1] + a.sin() * len]]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(points: &[Point]) -> Stroke {
        let mut s = Stroke::new(points[0], rune::Color::WHITE, 4.0);
        for p in &points[1..] {
            s.add(*p);
        }
        s
    }

    #[test]
    fn the_line_keeps_its_ends() {
        let s = stroke(&[[0.0, 0.0], [10.0, 0.0], [20.0, 10.0], [21.0, 10.5]]);
        let curve = s.curve();
        assert_eq!(curve.first().unwrap()[0], [0.0, 0.0]);
        assert_eq!(curve.last().unwrap()[3], [21.0, 10.5], "the line ends under the fingertip");
    }

    #[test]
    fn stairs_come_out_smooth() {
        // A slow diagonal in whole pixels: right, down, right, down.
        let stairs: Vec<Point> = (0..40).map(|i| [((i + 1) / 2) as f32, (i / 2) as f32]).collect();
        let s = stroke(&stairs);
        let line = s.smoothed();
        // The steps' middle runs half a pixel right of the diagonal.
        for p in &line[3..line.len() - 3] {
            assert!((p[0] - p[1] - 0.5).abs() < 0.15, "{p:?} is off the line");
        }
    }

    #[test]
    fn only_the_end_changes_while_drawing() {
        let points: Vec<Point> = (0..400).map(|i| [i as f32 * 0.7, ((i as f32 * 0.05).sin() * 20.0).round()]).collect();
        let full = stroke(&points).curve();
        for cut in [120, 121, 122, 200, 333] {
            let before = stroke(&points[..cut]).curve();
            let stable = before.len().saturating_sub(UNSTABLE);
            assert_eq!(before[..stable], full[..stable], "cut at {cut}");
        }
    }

    #[test]
    fn the_head_points_back_along_the_line() {
        let points: Vec<Point> = (0..20).map(|i| [i as f32 * 5.0, 0.0]).collect();
        let head = head(&points, 14.0);
        assert_eq!(head.len(), 2);
        for side in head {
            assert!(side[1][0] < side[0][0], "both strokes go back left");
        }
    }

    const SHIFT: Held = Held { shift: true, ctrl: false, alt: false };
    const ALT: Held = Held { alt: true, ctrl: false, shift: false };

    fn held(points: &[Point], held: Held) -> Stroke {
        let mut s = stroke(points);
        s.set_held(held);
        s
    }

    /// Around the curves of a stroke: left, top, right, bottom.
    fn around(s: &Stroke) -> [f32; 4] {
        s.curve().iter().flatten().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |r, p| {
            [r[0].min(p[0]), r[1].min(p[1]), r[2].max(p[0]), r[3].max(p[1])]
        })
    }

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
    }

    #[test]
    fn shift_draws_a_straight_line() {
        let wobbly = [[0.0, 0.0], [90.0, 70.0], [200.0, 100.0]];
        let s = held(&wobbly, SHIFT);
        let curve = s.curve();
        assert!(close(&curve[0][0], &[0.0, 0.0]) && close(&curve[curve.len() - 1][3], &[200.0, 100.0]));
        for p in curve.iter().flatten() {
            assert!((p[0] / 2.0 - p[1]).abs() < 0.01, "{p:?} is off the line");
        }
        assert!(s.head().is_empty());

        let arrow = held(&wobbly, Held { ctrl: true, ..SHIFT }).head();
        assert_eq!(arrow.len(), 2, "with Ctrl it is a straight arrow");
        assert!(close(&arrow[0][0], &[200.0, 100.0]), "its head is at the end");

        let mut free = held(&wobbly, SHIFT);
        free.set_held(Held::default());
        assert_eq!(free.curve(), stroke(&wobbly).curve(), "let go of Shift, and the line is as it was drawn");
    }

    #[test]
    fn a_straight_line_snaps_when_it_is_close() {
        let end = |b: Point| held(&[[0.0, 0.0], b], SHIFT).curve().last().unwrap()[3];
        assert!(close(&end([200.0, 9.0]), &[200.0, 0.0]), "level");
        assert!(close(&end([-9.0, -200.0]), &[0.0, -200.0]), "upright");
        assert!(close(&end([100.0, 110.0]), &[105.0, 105.0]), "at 45°");
        assert!(close(&end([200.0, 60.0]), &[200.0, 60.0]), "in between it stays as it is");
    }

    #[test]
    fn alt_draws_a_box() {
        let s = held(&[[100.0, 100.0], [130.0, 60.0], [40.0, 70.0]], ALT);
        assert!(close(&around(&s), &[40.0, 70.0, 100.0, 100.0]), "from corner to corner, any way it is drawn");
        let curve = s.curve();
        assert_eq!(curve[0][0], curve[curve.len() - 1][3], "it closes");
        assert!(held(&[[0.0, 0.0], [50.0, 50.0]], Held { ctrl: true, ..ALT }).head().is_empty(), "a box has no arrowhead");

        let square = held(&[[100.0, 100.0], [40.0, 70.0]], Held { shift: true, ..ALT });
        assert!(close(&around(&square), &[40.0, 40.0, 100.0, 100.0]), "with Shift all sides are the same");
        assert!(held(&[[5.0, 5.0], [50.0, 5.0], [5.0, 5.0]], ALT).curve().is_empty(), "back at the start it is a dot");
    }

    #[test]
    fn a_finished_stroke_fades_and_goes() {
        let mut s = Stroke::new([0.0, 0.0], rune::Color::WHITE, 4.0);
        s.finished = Some(10.0);
        assert_eq!(s.opacity(11.0, 3.0), 1.0);
        assert!(s.opacity(13.3, 3.0) < 1.0);
        assert!(s.gone(13.7, 3.0));
        assert!(!s.gone(100.0, 0.0), "kept drawings stay");
    }
}
