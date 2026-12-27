//! The drawing's own rasterizer. Rune draws a line as one capsule per segment, and a
//! hand-drawn line has hundreds: their soft edges add up into hard, stepped ones, and anything
//! see-through doubles where they overlap. Here a line is drawn as real curves with tiny-skia,
//! into tiles of a fixed size that Rune shows as pictures. While a line grows, only the tiles
//! at its end are drawn again.

use std::collections::{BTreeMap, BTreeSet};

use rune::{Color, Pixels};
use tiny_skia::{LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Transform};

use crate::ink::{self, Cubic, Point, Shape, Stroke};

/// A tile's side in device pixels. Tiles keep their size, so Rune keeps their place in its
/// atlas.
pub const TILE: u32 = 256;

/// The soft shadow under a line: its offset in points, then extra width and alpha per pass,
/// widest first.
const SHADOW_OFFSET: Point = [1.0, 1.6];
const SHADOW: [(f32, f32); 3] = [(3.2, 0.045), (1.6, 0.06), (0.4, 0.08)];
/// A faint glow in the line's own colour: extra width and alpha per pass, widest first. Not
/// for the pencil.
const GLOW: [(f32, f32); 3] = [(12.0, 0.03), (7.0, 0.05), (3.5, 0.08)];

/// `[x0, y0, x1, y1]` in points.
type Rect = [f32; 4];

/// One stroke's pictures, by tile.
#[derive(Default)]
pub struct StrokeTiles {
    pub tiles: BTreeMap<(i32, i32), Pixels>,
    revision: Option<u64>,
    scale: f32,
    /// The line's shape when last drawn, how many curves it had and around all of it.
    shape: Shape,
    curves: usize,
    area: Rect,
    /// Around the part that could still change then.
    tail: Option<Rect>,
}

impl StrokeTiles {
    /// Draws the tiles that changed since the last call, at `scale` device pixels per point.
    pub fn update(&mut self, stroke: &Stroke, scale: f32) {
        if self.revision == Some(stroke.revision) && self.scale == scale {
            return;
        }
        let curve = stroke.curve();
        let head = stroke.head();
        let end = stroke.end();
        let area = bounds(&curve, &head, end);
        let dirty = if self.revision.is_none() || self.scale != scale {
            self.tiles.clear();
            area
        } else if stroke.shape != Shape::Free || self.shape != Shape::Free {
            // A straight shape moves as a whole.
            union(self.area, area)
        } else {
            let from = self.curves.saturating_sub(ink::UNSTABLE).min(curve.len());
            let new = bounds(&curve[from..], &head, end);
            self.tail.map_or(new, |tail| union(tail, new))
        };
        self.tail = Some(bounds(&curve[curve.len().saturating_sub(ink::UNSTABLE)..], &head, end));
        self.curves = curve.len();
        self.shape = stroke.shape;
        self.area = area;
        self.revision = Some(stroke.revision);
        self.scale = scale;

        for (tx, ty) in tiles_in(dirty, reach(stroke.width), scale) {
            match draw_tile(stroke, &curve, &head, scale, tx, ty) {
                Some(line) => self.tiles.entry((tx, ty)).or_default().set(TILE, TILE, straight(line.take())),
                None => {
                    self.tiles.remove(&(tx, ty));
                }
            }
        }
    }
}

/// The finished lines that stay, all in one set of pictures. However much is written, there are
/// never more of them than fit on the screen.
#[derive(Default)]
pub struct KeptTiles {
    pub tiles: BTreeMap<(i32, i32), Pixels>,
    paint: BTreeMap<(i32, i32), Pixmap>,
    /// The lines in there, in order.
    ids: Vec<u64>,
    scale: f32,
}

impl KeptTiles {
    /// Adds the lines that are new since the last call, or starts over when one is gone.
    pub fn update(&mut self, strokes: &[&Stroke], scale: f32) {
        let same = self.scale == scale && self.ids.len() <= strokes.len() && self.ids.iter().zip(strokes).all(|(id, s)| *id == s.id);
        if !same {
            *self = KeptTiles { scale, ..KeptTiles::default() };
        }
        let mut changed = BTreeSet::new();
        for stroke in &strokes[self.ids.len()..] {
            self.ids.push(stroke.id);
            let (curve, head) = (stroke.curve(), stroke.head());
            for (tx, ty) in tiles_in(bounds(&curve, &head, stroke.end()), reach(stroke.width), scale) {
                let Some(line) = draw_tile(stroke, &curve, &head, scale, tx, ty) else { continue };
                match self.paint.get_mut(&(tx, ty)) {
                    Some(under) => under.draw_pixmap(0, 0, line.as_ref(), &PixmapPaint::default(), Transform::identity(), None),
                    None => {
                        self.paint.insert((tx, ty), line);
                    }
                }
                changed.insert((tx, ty));
            }
        }
        for at in changed {
            self.tiles.entry(at).or_default().set(TILE, TILE, straight(self.paint[&at].data().to_vec()));
        }
    }
}

/// The tiles that paint reaching `reach` past `area` can touch.
fn tiles_in(area: Rect, reach: f32, scale: f32) -> impl Iterator<Item = (i32, i32)> {
    let side = TILE as f32 / scale;
    let tile = move |v: f32| (v / side).floor() as i32;
    let (x0, x1) = (tile(area[0] - reach), tile(area[2] + reach));
    (tile(area[1] - reach)..=tile(area[3] + reach)).flat_map(move |ty| (x0..=x1).map(move |tx| (tx, ty)))
}

/// How far a line's paint reaches past its middle, shadow and glow included.
fn reach(width: f32) -> f32 {
    width * 0.5 + (SHADOW[0].0 * 0.5 + SHADOW_OFFSET[1]).max(GLOW[0].0 * 0.5) + 2.0
}

/// One tile of a stroke, or `None` when nothing of it shows there.
fn draw_tile(stroke: &Stroke, curve: &[Cubic], head: &[[Point; 2]], scale: f32, tx: i32, ty: i32) -> Option<Pixmap> {
    let side = TILE as f32 / scale;
    let reach = reach(stroke.width);
    let area = [tx as f32 * side - reach, ty as f32 * side - reach, (tx + 1) as f32 * side + reach, (ty + 1) as f32 * side + reach];

    // The runs of curves that come near the tile. A run is cut only where it is out of reach,
    // so its caps never show here.
    let mut pb = PathBuilder::new();
    let mut open = false;
    for c in curve {
        if overlaps(cubic_bounds(c), area) {
            if !open {
                pb.move_to(c[0][0], c[0][1]);
                open = true;
            }
            pb.cubic_to(c[1][0], c[1][1], c[2][0], c[2][1], c[3][0], c[3][1]);
        } else {
            open = false;
        }
    }
    let end = stroke.end();
    if curve.is_empty() && overlaps([end[0], end[1], end[0], end[1]], area) {
        // A single point: a dot.
        pb.move_to(end[0], end[1]);
        pb.line_to(end[0] + 0.01, end[1]);
    }
    for [a, b] in head {
        if overlaps([a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])], area) {
            pb.move_to(a[0], a[1]);
            pb.line_to(b[0], b[1]);
        }
    }
    let path = pb.finish()?;

    let mut pixmap = Pixmap::new(TILE, TILE)?;
    let at = Transform::from_row(scale, 0.0, 0.0, scale, -(tx as f32) * TILE as f32, -(ty as f32) * TILE as f32);
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    let mut pen = tiny_skia::Stroke { line_cap: LineCap::Round, line_join: LineJoin::Round, ..tiny_skia::Stroke::default() };
    let shadow_at = at.pre_translate(SHADOW_OFFSET[0], SHADOW_OFFSET[1]);
    for (extra, alpha) in SHADOW {
        paint.set_color(tiny_skia::Color::from_rgba(0.0, 0.0, 0.0, alpha)?);
        pen.width = stroke.width + extra;
        pixmap.stroke_path(&path, &paint, &pen, shadow_at, None);
    }
    let glow: &[_] = if stroke.pencil { &[] } else { &GLOW };
    for &(extra, alpha) in glow {
        paint.set_color(skia_color(stroke.color, alpha)?);
        pen.width = stroke.width + extra;
        pixmap.stroke_path(&path, &paint, &pen, at, None);
    }
    paint.set_color(skia_color(stroke.color, 1.0)?);
    pen.width = stroke.width;
    pixmap.stroke_path(&path, &paint, &pen, at, None);

    if pixmap.data().as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
        return None;
    }
    Some(pixmap)
}

/// A curve lies inside the box of its four points.
fn cubic_bounds(c: &Cubic) -> Rect {
    let xs = c.map(|p| p[0]);
    let ys = c.map(|p| p[1]);
    [xs.iter().copied().fold(f32::MAX, f32::min), ys.iter().copied().fold(f32::MAX, f32::min), xs.iter().copied().fold(f32::MIN, f32::max), ys.iter().copied().fold(f32::MIN, f32::max)]
}

fn bounds(curve: &[Cubic], head: &[[Point; 2]], end: Point) -> Rect {
    let mut r = [end[0], end[1], end[0], end[1]];
    for b in curve.iter().map(cubic_bounds).chain(head.iter().map(|[a, b]| [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])])) {
        r = union(r, b);
    }
    r
}

fn union(a: Rect, b: Rect) -> Rect {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

/// Rune's colours are linear; the pictures are sRGB.
fn skia_color(c: Color, alpha: f32) -> Option<tiny_skia::Color> {
    let enc = |v: f32| rune::color::srgb_encode(v.clamp(0.0, 1.0));
    tiny_skia::Color::from_rgba(enc(c.r), enc(c.g), enc(c.b), alpha.clamp(0.0, 1.0))
}

/// tiny-skia keeps premultiplied pixels; Rune takes straight ones.
fn straight(mut rgba: Vec<u8>) -> Vec<u8> {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(points: &[Point]) -> Stroke {
        let mut s = Stroke::new(points[0], Color::WHITE, 6.0);
        for p in &points[1..] {
            s.add(*p);
        }
        s
    }

    #[test]
    fn a_line_shows_in_the_tiles_it_crosses() {
        let s = line(&[[10.0, 10.0], [200.0, 10.0], [400.0, 10.0]]);
        let mut tiles = StrokeTiles::default();
        tiles.update(&s, 1.0);
        let keys: Vec<_> = tiles.tiles.keys().copied().collect();
        assert_eq!(keys, vec![(0, 0), (1, 0)]);
    }

    #[test]
    fn the_pencil_does_not_glow() {
        let mut s = line(&[[20.0, 100.0], [200.0, 100.0]]);
        // The brightest pixel beside the white line. Its shadow is black.
        let beside = |s: &Stroke| {
            let tile = draw_tile(s, &s.curve(), &s.head(), 1.0, 0, 0).unwrap();
            assert_eq!(tile.pixel(100, 100).unwrap().red(), 255, "the line itself");
            (80..96).chain(105..120).map(|y| tile.pixel(100, y).unwrap().red()).max()
        };
        assert!(beside(&s) > Some(0), "a hand's line glows");
        s.pencil = true;
        assert_eq!(beside(&s), Some(0));
    }

    #[test]
    fn growing_draws_only_the_end_again() {
        let points: Vec<Point> = (0..200).map(|i| [10.0 + i as f32 * 3.0, 100.0]).collect();
        let mut s = line(&points[..150]);
        let mut tiles = StrokeTiles::default();
        tiles.update(&s, 1.0);
        let first = tiles.tiles[&(0, 0)].clone();
        let generation = format!("{first:?}");
        for p in &points[150..] {
            s.add(*p);
        }
        tiles.update(&s, 1.0);
        assert_eq!(format!("{:?}", tiles.tiles[&(0, 0)]), generation, "the start's tile stays as it was");
        assert!(tiles.tiles.contains_key(&(2, 0)), "the new end got its tile");
    }

    #[test]
    fn a_box_leaves_nothing_behind_when_it_changes() {
        use crate::ink::Held;
        let mut s = line(&[[20.0, 20.0], [400.0, 300.0], [900.0, 900.0]]);
        let mut tiles = StrokeTiles::default();
        tiles.update(&s, 1.0);
        let keys = |tiles: &StrokeTiles| tiles.tiles.keys().copied().collect::<Vec<_>>();
        let free = keys(&tiles);

        s.set_held(Held { alt: true, ..Held::default() });
        tiles.update(&s, 1.0);
        assert!(tiles.tiles.contains_key(&(3, 0)) && tiles.tiles.contains_key(&(0, 3)), "its corners");
        assert!(!tiles.tiles.contains_key(&(1, 1)), "the line it was is gone, and it is empty inside");
        s.add([200.0, 200.0]);
        tiles.update(&s, 1.0);
        assert_eq!(keys(&tiles), vec![(0, 0)], "smaller, it takes its old sides along");

        s.add([900.0, 900.0]);
        s.set_held(Held::default());
        tiles.update(&s, 1.0);
        assert!(free.iter().all(|at| tiles.tiles.contains_key(at)), "the line as drawn is back");
        assert!(!tiles.tiles.contains_key(&(3, 0)));
    }

    #[test]
    fn lines_that_stay_share_their_pictures() {
        let words: Vec<Stroke> = (0..60).map(|i| line(&[[20.0 + i as f32 * 3.0, 40.0], [24.0 + i as f32 * 3.0, 80.0]])).collect();
        let all: Vec<&Stroke> = words.iter().collect();
        let mut kept = KeptTiles::default();
        kept.update(&all[..59], 1.0);
        assert_eq!(kept.tiles.len(), 1, "all in one tile");
        let shows = |kept: &KeptTiles, x: u32| kept.paint.get(&(0, 0)).is_some_and(|p| p.pixel(x, 60).is_some_and(|px| px.alpha() == 255));
        assert!(shows(&kept, 22));
        kept.update(&all, 1.0);
        assert!(shows(&kept, 22) && shows(&kept, 199), "a new line joins the others");
        kept.update(&all[50..], 1.0);
        assert!(!shows(&kept, 22) && shows(&kept, 199), "a line that is gone is gone from the picture");
        kept.update(&[], 1.0);
        assert!(kept.tiles.is_empty(), "cleared");
    }
}
