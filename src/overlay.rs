//! The see-through layer over one screen while the pointer is on: the hand (or the laser dot),
//! the drawing, the tap ripples and the toolbar. On Wayland it is a layer-shell surface above
//! everything, full screen windows too. Only the area without panels takes the pointer, so the
//! panels stay usable with the normal cursor, like the menu bar on the Mac.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rune::tok::motion;
use rune::{Align, Color, Cursor, Cx, Drag, El, Phase, Side, Transition, Tx, col, el, row, text};

use crate::arm::{self, Motion, Pose};
use crate::art::Art;
use crate::hands;
use crate::hub::Hub;
use crate::ink::{self, Held, Stroke};
use crate::raster::{self, KeptTiles, StrokeTiles};
use crate::settings::{Settings, Stick};

const BAR_GAP: f32 = 14.0;
/// How long a tray stays after the pointer left it and its button, to cross the gap.
const TRAY_GRACE: f64 = 0.35;
/// Between the toolbar and an open tray. It belongs to the tray, so the real cursor stays on
/// the way up.
const TRAY_GAP: f32 = 10.0;
/// Keys that go up this long before the button, in seconds, still shape the line: both are let
/// go together.
const TOGETHER: f64 = 0.12;
/// Around the toolbar's buttons.
const BAR_PADDING: f32 = 8.0;
/// How much of the pointer shows while clicks go through: the real cursor is what counts then.
const THROUGH_ALPHA: f32 = 0.2;
const GLASS: Color = Color { r: 0.075, g: 0.075, b: 0.09, a: 0.88 };
const EDGE: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.09 };

#[derive(Clone, Debug)]
struct Ripple {
    at: [f32; 2],
    born: f64,
    color: Color,
}

/// What opens above the toolbar while the pointer is on its button.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tray {
    Ink,
    Volume,
}

pub struct Screen {
    pub hub: Arc<Hub>,
    pub index: usize,
    /// The surface's size in points.
    pub size: [f32; 2],
    /// The part without panels, in the surface's points.
    pub work: Option<[f32; 4]>,
    pub pointer: Option<[f32; 2]>,
    /// The pointer is on this screen: it shows the toolbar and the hint.
    pub current: bool,
    pub motion: Motion,
    pub strokes: Vec<Stroke>,
    /// Lines undone here, to bring back.
    pub undone: Vec<Stroke>,
    drag_start: Option<[f32; 2]>,
    drawing: bool,
    held: Held,
    /// The keys held before some went up, and when that was.
    let_go: Option<(Held, f64)>,
    tray: Option<Tray>,
    tray_close_at: Option<f64>,
    /// On the toolbar or a tray: the hand steps aside, the real cursor shows.
    over_bar: bool,
    over_tray: bool,
    bar: Option<[f32; 4]>,
    reveal_until: f64,
    hint: Vec<(String, String)>,
    hint_until: f64,
    ripples: Vec<Ripple>,
    now: f64,
    last_poll: Option<f64>,
    /// The drawing's pictures, by stroke. Drawn in `view`, which knows the scale.
    pictures: RefCell<HashMap<u64, StrokeTiles>>,
    /// Those of the finished lines that stay.
    kept: RefCell<KeptTiles>,
}

impl Screen {
    pub fn new(hub: Arc<Hub>, index: usize) -> Screen {
        Screen {
            hub,
            index,
            size: [1920.0, 1080.0],
            work: None,
            pointer: None,
            current: index == 0,
            motion: Motion::default(),
            strokes: Vec::new(),
            undone: Vec::new(),
            drag_start: None,
            drawing: false,
            held: Held::default(),
            let_go: None,
            tray: None,
            tray_close_at: None,
            over_bar: false,
            over_tray: false,
            bar: None,
            reveal_until: 0.0,
            hint: Vec::new(),
            hint_until: 0.0,
            ripples: Vec::new(),
            now: 0.0,
            last_poll: None,
            pictures: RefCell::new(HashMap::new()),
            kept: RefCell::default(),
        }
    }

    fn work(&self) -> [f32; 4] {
        self.work.unwrap_or([0.0, 0.0, self.size[0], self.size[1]])
    }

    pub fn turned_on(&mut self, now: f64, hint: Option<Vec<(String, String)>>) {
        self.pointer = None;
        self.work = None;
        self.motion = Motion { stick: self.hub.with_settings(|s| s.stick), ..Motion::default() };
        self.drag_start = None;
        self.drawing = false;
        self.over_bar = false;
        self.close_tray();
        self.reveal_until = now + 3.0;
        self.ripples.clear();
        if let Some(hint) = hint {
            self.show_hint(hint, now, 10.0);
            self.reveal_until = now + 10.0;
        }
    }

    pub fn turned_off(&mut self) {
        self.clear();
        self.pointer = None;
        self.drag_start = None;
        self.drawing = false;
        self.hint.clear();
        self.ripples.clear();
    }

    pub fn clear(&mut self) {
        self.strokes.clear();
        self.undone.clear();
    }

    /// Takes a line away, to bring back with [`Self::redo_line`].
    pub fn undo_line(&mut self, id: u64, tx: &mut Tx) {
        if let Some(i) = self.strokes.iter().position(|st| st.id == id) {
            self.undone.push(self.strokes.remove(i));
            tx.wake_after(Duration::ZERO);
        }
    }

    /// Brings a line back. It fades, if it does, as if just drawn.
    pub fn redo_line(&mut self, id: u64, tx: &mut Tx) {
        if let Some(i) = self.undone.iter().position(|st| st.id == id) {
            let mut stroke = self.undone.remove(i);
            stroke.finished = Some(tx.clock());
            // Under the line being drawn, which stays the last.
            let at = if self.drawing { self.strokes.len().saturating_sub(1) } else { self.strokes.len() };
            self.strokes.insert(at, stroke);
            tx.wake_after(Duration::ZERO);
        }
    }

    pub fn show_hint(&mut self, hint: Vec<(String, String)>, now: f64, seconds: f64) {
        self.hint = hint;
        self.hint_until = now + seconds;
    }

    /// Other keys are held: the line being drawn takes on their shape.
    pub fn set_held(&mut self, held: Held, now: f64) {
        if !held.lacks(self.held) {
            self.let_go = None;
        } else if self.let_go.is_none_or(|(_, at)| now - at > TOGETHER) {
            self.let_go = Some((self.held, now));
        }
        self.held = held;
        if let Some(stroke) = self.strokes.last_mut()
            && stroke.finished.is_none()
        {
            stroke.set_held(held);
        }
    }

    pub fn areas(&mut self, area: Option<[f32; 4]>, cursor: Option<[f32; 2]>) {
        if std::env::var_os("WP_DEBUG").is_some() {
            eprintln!("waypointer: screen {} size {:?} area {area:?} cursor {cursor:?}", self.index, self.size);
        }
        self.work = area;
        if let Some(c) = cursor {
            let [x, y, w, h] = self.work();
            if c[0] >= x && c[1] >= y && c[0] < x + w && c[1] < y + h {
                if self.pointer.is_none() {
                    self.pointer = Some(c);
                }
                self.current = true;
                self.hub.pointer_on(self.index);
            }
        }
    }

    pub fn tracked(&mut self, at: [f32; 2], tx: &mut Tx) {
        let inside = at[0] >= 0.0 && at[1] >= 0.0 && at[0] < self.size[0] && at[1] < self.size[1];
        self.pointer = inside.then_some(at);
        if inside && !self.current {
            self.current = true;
            self.hub.pointer_on(self.index);
        }
        tx.wake_after(Duration::ZERO);
    }

    fn moved(&mut self, at: [f32; 2], tx: &mut Tx) {
        if !self.current && std::env::var_os("WP_DEBUG").is_some() {
            eprintln!("waypointer: pointer on screen {} at {at:?}", self.index);
        }
        if !self.current {
            self.current = true;
            self.hub.pointer_on(self.index);
            self.reveal_until = self.reveal_until.max(tx.clock() + 1.5);
        }
        self.pointer = Some(at);
        tx.wake_after(Duration::ZERO);
    }

    fn left(&mut self) {
        if !self.hub.mode().tracking && self.drag_start.is_none() {
            self.pointer = None;
        }
    }

    fn tap(&mut self, at: [f32; 2], tx: &mut Tx) {
        self.moved(at, tx);
        self.motion.press();
        self.hub.tapped();
        self.hint.clear();
        self.close_tray();
        // The pencil just writes.
        if self.hub.kind() != hands::PENCIL && self.hub.with_settings(|s| s.ripples) {
            self.ripples.push(Ripple { at, born: tx.clock(), color: self.hub.ink() });
        }
    }

    fn close_tray(&mut self) {
        self.tray = None;
        self.tray_close_at = None;
        self.over_tray = false;
    }

    /// The pointer went onto or off a tray or its button. The tray opens at once and goes a
    /// moment after the pointer left both.
    fn hover_tray(&mut self, tray: Tray, on: bool, tx: &mut Tx) {
        if on {
            self.tray = Some(tray);
            self.tray_close_at = None;
        } else if self.tray == Some(tray) {
            self.tray_close_at = Some(tx.clock() + TRAY_GRACE);
            tx.wake_after(Duration::from_secs_f64(TRAY_GRACE));
        }
    }

    fn drag(&mut self, d: &Drag, tx: &mut Tx) {
        let [ox, oy, _, _] = self.work();
        let at = [d.x + ox, d.y + oy];
        match d.phase {
            Phase::Down => {
                // From here on, not only once a line begins: a key held now shapes it.
                self.hub.set_drawing(true);
                self.tap(at, tx);
                self.drag_start = Some(at);
                self.let_go = None;
            }
            Phase::Up => {
                self.moved(at, tx);
                self.motion.held = false;
                // A click with the pencil leaves a dot, as on an i.
                if let Some(start) = self.drag_start.take()
                    && !self.drawing
                    && !d.cancelled()
                    && self.hub.kind() == hands::PENCIL
                {
                    self.begin(start);
                }
                if self.drawing {
                    self.drawing = false;
                    if let Some(stroke) = self.strokes.last_mut() {
                        if let Some((held, at)) = self.let_go
                            && tx.clock() - at <= TOGETHER
                        {
                            stroke.set_held(held);
                        }
                        stroke.finished = Some(tx.clock());
                        self.hub.line_done(self.index, stroke.id);
                    }
                }
                self.hub.set_drawing(false);
            }
            _ => {
                self.moved(at, tx);
                let Some(start) = self.drag_start else { return };
                if !self.drawing {
                    if (at[0] - start[0]).hypot(at[1] - start[1]) < ink::MIN_DRAG {
                        return;
                    }
                    self.begin(start);
                }
                let held = self.held;
                if let Some(stroke) = self.strokes.last_mut() {
                    stroke.set_held(held);
                    stroke.add(at);
                }
            }
        }
    }

    /// A line starts, in the colour of the pointer in use.
    fn begin(&mut self, start: [f32; 2]) {
        self.drawing = true;
        let pencil = self.hub.kind() == hands::PENCIL;
        let thick = if pencil { self.hub.with_settings(|s| s.pencil_width) } else { 1.0 };
        let width = (self.size[1] * 0.0055).max(3.0) * thick;
        let mut stroke = Stroke::new(start, self.hub.ink(), width);
        stroke.pencil = pencil;
        self.strokes.push(stroke);
    }

    fn revealed(&self, show_toolbar: bool) -> bool {
        if !show_toolbar || !self.current || self.drawing {
            return false;
        }
        // While clicks go through and no cursor comes from KWin, the toolbar is the way back.
        let mode = self.hub.mode();
        if self.now < self.reveal_until || self.tray.is_some() || (mode.bar_only && !mode.tracking) {
            return true;
        }
        let (Some(p), Some([x, y, w, h])) = (self.pointer, self.bar) else { return false };
        p[0] >= x - 80.0 && p[0] <= x + w + 80.0 && p[1] >= y - 100.0 && p[1] <= y + h + 10.0
    }
}

/// Runs every frame while something moves on its own, and at deadlines otherwise.
pub fn poll(s: &mut Screen, t: f64, tx: &mut Tx) -> bool {
    let dt = s.last_poll.map_or(0.0, |last| (t - last) as f32).clamp(0.0, 0.1);
    s.last_poll = Some(t);
    let before_reveal = s.revealed(true);
    s.now = t;
    let mut changed = false;
    let mut moving = false;

    let settings = s.hub.settings();
    // Another side picked: the grip glides over there.
    s.motion.stick = settings.stick;
    if let Some(p) = s.pointer {
        let target = s.motion.grip_target(p[0], s.size[0]);
        let before = (s.motion.grip_x, s.motion.press);
        moving |= s.motion.step(dt, target);
        changed |= before != (s.motion.grip_x, s.motion.press);
    }
    let gone: Vec<u64> = s.strokes.iter().filter(|st| st.gone(t, settings.fade(st.pencil))).map(|st| st.id).collect();
    if !gone.is_empty() {
        s.strokes.retain(|st| !gone.contains(&st.id));
        s.hub.lines_gone(s.index, &gone);
        changed = true;
    }
    if s.strokes.iter().any(|st| st.fades_at(settings.fade(st.pencil)).is_some_and(|at| t >= at)) {
        changed = true;
        moving = true;
    }
    if !s.ripples.is_empty() {
        s.ripples.retain(|r| t - r.born < 0.45);
        changed = true;
        moving = true;
    }
    if !s.hint.is_empty() && t > s.hint_until {
        s.hint.clear();
        changed = true;
    }
    if s.tray_close_at.is_some_and(|at| t >= at) {
        s.close_tray();
        changed = true;
    }
    changed |= before_reveal != s.revealed(true);

    if moving {
        tx.wake_after(Duration::ZERO);
    } else {
        let fades = s.strokes.iter().filter_map(|st| st.fades_at(settings.fade(st.pencil)));
        let next = [s.reveal_until, s.hint_until, s.tray_close_at.unwrap_or(0.0)].into_iter().chain(fades).filter(|d| *d > t).fold(f64::INFINITY, f64::min);
        if next.is_finite() {
            tx.wake_after(Duration::from_secs_f64(next - t));
        }
    }
    changed
}

pub fn view(s: &Screen, cx: &mut Cx<Screen>) -> El {
    let settings = s.hub.settings();
    let style = s.hub.style();
    // Read from the hub each time: a copy here could stay behind when the pointer turns off.
    let mode = s.hub.mode();
    let [wx, wy, ww, wh] = s.work();
    let scale = cx.env().scale;

    let mut root = el().key("root").w_full().h_full().on_layout(|s: &mut Screen, r| s.size = [r[2], r[3]]);
    // The drawing, under everything else.
    root = drawing(root, s, &settings, scale);

    // Where the pointer is caught: everything but the panels, unless clicks go to the apps.
    let mut catcher = el().key("catcher").size(ww, wh).pin(Some(wx), Some(wy), None, None)
        .on_pointer_move_local(|s: &mut Screen, p, tx| s.moved([p.window_x, p.window_y], tx))
        .on_hover_change(|s: &mut Screen, on, _| if !on { s.left() });
    if !mode.pass {
        catcher = catcher.hit().cursor(Cursor::Hidden)
            .on_drag(|s: &mut Screen, d, tx| s.drag(d, tx))
            .on_secondary_press_local(|s: &mut Screen, p, tx| {
                // The toolbar passes its right clicks on to here.
                if s.over_bar || s.over_tray {
                    return;
                }
                s.tap([p.window_x, p.window_y], tx);
                s.motion.held = false;
            });
    }
    root = root.child(catcher);

    // Tap ripples.
    for r in &s.ripples {
        let t = ((s.now - r.born) / 0.45).clamp(0.0, 1.0) as f32;
        let ease = 1.0 - (1.0 - t).powi(3);
        let radius = 6.0 + 26.0 * ease;
        root = root.child(
            el().size(radius * 2.0, radius * 2.0).radius(radius).border(2.5 * (1.0 - t) + 0.5, r.color.alpha(0.85 * (1.0 - t)))
                .pin(Some(r.at[0] - radius), Some(r.at[1] - radius), None, None).motion(rune_motion_none()),
        );
    }

    // The toolbar and the hint, at the bottom of the screen without its panels.
    let revealed = s.revealed(settings.show_toolbar);
    let mut stack = col().key("bar-stack").w(ww).pin(Some(wx), None, None, Some(s.size[1] - (wy + wh) + BAR_GAP)).center().gap(10.0);
    if s.current && !s.hint.is_empty() {
        stack = stack.child(hint_view(&s.hint));
        // Room for an open tray, so the hint sits above it.
        if revealed && s.tray.is_some() {
            stack = stack.child(el().h(46.0));
        }
    }
    if revealed {
        stack = stack.child(toolbar(s, &style, &settings));
    }
    root = root.child(stack);
    // An open tray, right above its button.
    if revealed && s.tray == Some(Tray::Ink) && settings.show_ink_button {
        root = root.child(above_bar(Tray::Ink, ink_tray(&s.hub, &style)).anchored("ink", Side::Top, Align::Center, BAR_PADDING));
    }
    if revealed && s.tray == Some(Tray::Volume) {
        root = root.child(above_bar(Tray::Volume, volume_tray(s.hub.sound_on(), settings.volume)).anchored("sound", Side::Top, Align::Center, BAR_PADDING));
    }

    // The pointer, on top of everything. It fades while clicks go through.
    if let Some(p) = s.pointer
        && s.current
        && !mode.hand_hidden
        && !s.over_bar
        && !s.over_tray
    {
        let layer = el().key("pointer").size(s.size[0], s.size[1]).pin(Some(0.0), Some(0.0), None, None).motion(rune_motion_none())
            .opacity(if mode.click_through { THROUGH_ALPHA } else { 1.0 }).opacity_motion(rune::Curve::ease_in_out(0.25));
        root = root.child(if hands::base(&style) == hands::LASER { laser(layer, s, p, settings.size) } else { hand(layer, s, &style, p, &settings, scale) });
    }
    root
}

fn rune_motion_none() -> rune::Spring {
    rune::Spring::NONE
}

/// The drawing as tile pictures, drawn again where it changed.
fn drawing(root: El, s: &Screen, settings: &Settings, scale: f32) -> El {
    let side = raster::TILE as f32 / scale;
    let tile = |key: String, (tx, ty): (i32, i32), pixels: &rune::Pixels| {
        el().key(key).size(side, side).pin(Some(tx as f32 * side), Some(ty as f32 * side), None, None)
            .pixels(pixels).motion(rune_motion_none())
    };
    let mut root = root;

    let (staying, others): (Vec<&Stroke>, Vec<&Stroke>) =
        s.strokes.iter().partition(|st| st.finished.is_some() && st.fades_at(settings.fade(st.pencil)).is_none());
    let mut kept = s.kept.borrow_mut();
    kept.update(&staying, scale);
    for (at, pixels) in &kept.tiles {
        root = root.child(tile(format!("kept-{}-{}", at.0, at.1), *at, pixels));
    }

    let mut pictures = s.pictures.borrow_mut();
    pictures.retain(|id, _| others.iter().any(|st| st.id == *id));
    for stroke in others {
        let tiles = pictures.entry(stroke.id).or_default();
        tiles.update(stroke, scale);
        let alpha = stroke.opacity(s.now, settings.fade(stroke.pencil));
        if alpha <= 0.0 {
            continue;
        }
        for (at, pixels) in &tiles.tiles {
            root = root.child(tile(format!("ink-{}-{}-{}", stroke.id, at.0, at.1), *at, pixels).opacity(alpha));
        }
    }
    root
}

fn hand(root: El, s: &Screen, style: &str, p: [f32; 2], settings: &Settings, scale: f32) -> El {
    // The size at rest decides the picture's, so a tap doesn't swap it.
    let base = hands::base(style);
    let px = crate::art::picture_px(base, settings.size, s.size[1], scale);
    let hub = s.hub.clone();
    let Some(art) = s.hub.art.art(base, px, s.hub.tint_of(style), move || hub.refresh()) else { return root };
    let pose = if base == hands::PENCIL {
        arm::pencil(&art.metrics, settings.size, p[0], p[1], s.motion.press)
    } else {
        arm::pose(&art.metrics, settings.size, s.size[0], s.size[1], p[0], p[1], &s.motion)
    };
    posed(root, &art, &pose, settings)
}

/// The hand in its pose, on its stick if it has one, with their shadow under them.
pub fn posed(root: El, art: &Art, pose: &Pose, settings: &Settings) -> El {
    let (w, hh, rod) = (pose.width, pose.hand_height, pose.rod_length);
    let none = rune_motion_none();
    let stick = settings.stick != Stick::Off && rod > 0.0;
    let mut root = root;

    if settings.shadow {
        let pad = art.pad * w;
        let mut shadow_el = el().key("hand-shadow").size(w, pose.height())
            .pin(Some(pose.x + pose.shadow.0), Some(pose.y + pose.shadow.1), None, None)
            .origin(pose.origin.0, pose.origin.1).rotate(pose.turn).rotate_motion(none).motion(none)
            .opacity(pose.shadow_alpha)
            .child(el().size(w + 2.0 * pad, hh + 2.0 * pad).pixels(&art.hand_shadow).pin(Some(-pad), Some(-pad), None, None).motion(none));
        if stick {
            shadow_el = shadow_el.child(el().size(w + 2.0 * pad, rod + 2.0 * pad).pixels(&art.rod_shadow).pin(Some(-pad), Some(hh - pad), None, None).motion(none));
        }
        root = root.child(shadow_el);
    }
    let mut hand = el().key("hand").size(w, pose.height()).pin(Some(pose.x), Some(pose.y), None, None)
        .origin(pose.origin.0, pose.origin.1).rotate(pose.turn).rotate_motion(none).motion(none)
        .child(el().size(w, hh).pixels(&art.hand).pin(Some(0.0), Some(0.0), None, None).motion(none));
    if stick {
        hand = hand.child(el().key("rod").size(w, rod).pixels(&art.rod).pin(Some(0.0), Some(hh), None, None).motion(none));
    }
    root.child(hand)
}

fn laser(root: El, s: &Screen, p: [f32; 2], size: f32) -> El {
    let r = (s.size[1] * 0.0038 * size / 0.13).max(4.0);
    // About as big as a mouse cursor, like the pencil.
    let length = 32.0 * size / arm::DEFAULT_SIZE;
    laser_pointer(root, p, r, length * 0.55, length, s.motion.press, true)
}

/// Which way the laser pointer leans, as the pencil does: from the dot down to the right.
const LASER_TURN: f32 = -0.7;

/// A laser pointer: its red dot at `at` with radius `r`, the beam, and the pointer itself,
/// `length` long and `beam` away. `press` from 0 to 1 brings it closer and the dot bigger.
pub fn laser_pointer(root: El, at: [f32; 2], r: f32, beam: f32, length: f32, press: f32, keyed: bool) -> El {
    let none = rune_motion_none();
    let red = hands::rgb(hands::RED);
    let (dx, dy) = (-LASER_TURN.sin(), LASER_TURN.cos());
    let beam = beam * (1.0 - 0.25 * press);
    let tip = [at[0] + dx * beam, at[1] + dy * beam];
    let w = length * 0.22;
    let across = std::f32::consts::FRAC_PI_2;
    let shade = |dark: u32, light: u32, mid: u32| [(0.0, hands::rgb(dark)), (0.32, hands::rgb(light)), (0.7, hands::rgb(mid)), (1.0, hands::rgb(dark))];
    let part = |y: f32, h: f32| el().size(w, h).pin(Some(0.0), Some(y), None, None).motion(none);

    let bw = (w * 0.24).max(1.2);
    let beam_el = el().size(bw, beam).radius(bw / 2.0).pin(Some(at[0] - bw / 2.0), Some(at[1]), None, None).motion(none)
        .origin(0.5, 0.0).rotate(LASER_TURN).rotate_motion(none)
        .linear_gradient(std::f32::consts::PI, [(0.0, red.alpha(0.85)), (1.0, red.alpha(0.2))])
        .shadow(0.0, bw * 2.5, red.alpha(0.45));
    let device = el().size(w, length).pin(Some(tip[0] - w / 2.0), Some(tip[1]), None, None).motion(none)
        .origin(0.5, 0.0).rotate(LASER_TURN).rotate_motion(none)
        // The body, its shadow under everything.
        // A light rim keeps it apart from a dark screen.
        .child(part(length * 0.24, length * 0.76).radius(w * 0.48).shadow(w * 0.3, w * 0.7, Color::BLACK.alpha(0.45))
            .linear_gradient(across, shade(0x1B1C21, 0x6A6E79, 0x33353D)).border((w * 0.07).max(0.5), Color::WHITE.alpha(0.22)))
        // The metal head, the nozzle with its red lens, and the ring under the head.
        .child(part(length * 0.06, length * 0.2).radius(w * 0.22).linear_gradient(across, shade(0x7D828C, 0xF4F6F9, 0xB9BEC7)))
        .child(el().size(w * 0.64, length * 0.08).pin(Some(w * 0.18), Some(0.0), None, None).motion(none).radius(w * 0.2)
            .linear_gradient(across, shade(0x101114, 0x4A4D55, 0x24262B))
            .child(el().size(w * 0.34, w * 0.2).pin(Some(w * 0.15), Some(w * 0.04), None, None).motion(none).radius(w * 0.1).fill(red)
                .shadow(0.0, w * 0.5, red.alpha(0.8))))
        .child(part(length * 0.255, length * 0.025).linear_gradient(across, shade(0x5E636C, 0xDADDE3, 0x9DA2AB)))
        // The button.
        .child(el().size(w * 0.44, length * 0.1).pin(Some(w * 0.28), Some(length * 0.36), None, None).motion(none).radius(w * 0.18)
            .linear_gradient(across, shade(0x8E1510, 0xFF6A5C, 0xD02A20)));

    let d = 2.0 * r * (1.0 + 0.2 * press);
    let mut dot = el().size(d, d).radius(d / 2.0).fill(red)
        .shadow(0.0, d * (1.5 + 0.75 * press), red.alpha(0.95))
        .shadow(0.0, d * (4.0 + 1.5 * press), red.alpha(0.5))
        .pin(Some(at[0] - d / 2.0), Some(at[1] - d / 2.0), None, None).motion(none)
        .child(el().size(d * 0.45, d * 0.45).radius(d * 0.225).fill(Color { r: 1.0, g: 0.86, b: 0.82, a: 0.95 })
            .pin(Some(d * 0.275), Some(d * 0.275), None, None).motion(none));
    if keyed {
        dot = dot.key("laser");
    }
    root.child(beam_el).child(device).child(dot)
}

/// The laser pointer for the toolbar and the settings, in a square `side` points wide.
pub fn laser_picture(side: f32) -> El {
    laser_pointer(el().size(side, side), [side * 0.22, side * 0.2], side * 0.07, side * 0.2, side * 0.72, 0.0, false)
}

fn hint_view(parts: &[(String, String)]) -> El {
    let mut r = row().key("hint").px(16.0).py(9.0).gap(14.0).radius(12.0).fill(GLASS).border(1.0, EDGE)
        .shadow(6.0, 18.0, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.3 })
        .transition(Transition::offset(0.0, 10.0).combined(Transition::opacity()));
    for (key, what) in parts {
        r = r.child(row().gap(5.0)
            .child(text(key.as_str()).font(rune::tok::TextStyle::new(13.0, 600.0)).color(Color::WHITE))
            .child(text(what.as_str()).font(rune::tok::TextStyle::new(13.0, 400.0)).color(Color::WHITE.alpha(0.68))));
    }
    r
}

fn toolbar(s: &Screen, style: &str, settings: &Settings) -> El {
    let mut styles = s.hub.pinned();
    if !styles.iter().any(|id| id == style) {
        styles.push(style.to_string());
    }
    let mut bar = row().key("toolbar").hit().cursor(Cursor::Default).padding(BAR_PADDING).gap(6.0).radius(18.0)
        .fill(GLASS).border(1.0, EDGE).shadow(10.0, 30.0, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.35 })
        .transition(Transition::offset(0.0, 18.0).combined(Transition::scale(0.96)).combined(Transition::opacity()))
        .on_layout(|s: &mut Screen, r| s.bar = Some(r))
        // Takes the clicks between the buttons: the screen under it would draw.
        .on_press(|_: &mut Screen| {})
        .on_hover_change(|s: &mut Screen, on, _| s.over_bar = on)
        .on_pointer_move_local(|s: &mut Screen, p, tx| s.moved([p.window_x, p.window_y], tx));
    for id in styles {
        let selected = id == style;
        let mut b = tool_button(&format!("style-{id}"), selected);
        if hands::base(&id) == hands::LASER {
            b = b.child(laser_picture(36.0));
        } else if let Some(thumb) = s.hub.thumb(&id) {
            b = b.child(el().size(36.0, 36.0).pixels(&thumb));
        }
        let pick = id.clone();
        bar = bar.child(b.on_press(move |s: &mut Screen| s.hub.pick(&pick)));
    }
    bar = bar.child(el().size(1.0, 24.0).fill(Color::WHITE.alpha(0.16)));
    // A click lets clicks through (no drawing) or mutes the sound; the pointer on the button
    // opens its tray.
    if settings.show_ink_button {
        let through = s.hub.mode().click_through;
        let mut b = tool_button("ink", false).child(ink_dot(s.hub.ink(), 24.0).opacity(if through { 0.4 } else { 1.0 }));
        if through {
            b = b.child(crate::icons::slash(30.0, Color::WHITE.alpha(0.9)).pin(Some(6.0), Some(6.0), None, None));
        }
        bar = bar.child(b
            .on_hover_change(|s: &mut Screen, on, tx| s.hover_tray(Tray::Ink, on, tx))
            .on_press(|s: &mut Screen| {
                let on = !s.hub.mode().click_through;
                s.hub.set_click_through(on);
            }));
    }
    let sound = s.hub.sound_on() && settings.volume > 0.0;
    bar = bar.child(tool_button("sound", false).child(crate::icons::speaker(sound, 18.0, Color::WHITE.alpha(if sound { 0.88 } else { 0.45 })))
        .on_hover_change(|s: &mut Screen, on, tx| s.hover_tray(Tray::Volume, on, tx))
        .on_press(move |s: &mut Screen| {
            if sound {
                s.hub.set_sound_on(false);
                return;
            }
            if s.hub.with_settings(|st| st.volume) <= 0.0 {
                s.hub.change(|st| st.volume = 0.5);
            }
            s.hub.set_sound_on(true);
            s.hub.preview();
        }));
    bar.child(tool_button("exit", false).child(crate::icons::close(16.0, Color::WHITE.alpha(0.88)))
        .on_press(|s: &mut Screen| s.hub.exit()))
}

fn tool_button(key: &str, selected: bool) -> El {
    let mut b = el().key(key).size(42.0, 42.0).radius(12.0).center().hit().cursor(Cursor::Default)
        .hover(Color::WHITE.alpha(0.08)).press_scale(0.88);
    if selected {
        // One highlight that glides from the old choice to the new one.
        b = b.child(el().key("selection").matched("toolbar-selection").size(42.0, 42.0).radius(12.0)
            .fill(Color::WHITE.alpha(0.17)).pin(Some(0.0), Some(0.0), None, None).motion(motion::SNAPPY));
    }
    b
}

fn ink_dot(color: Color, size: f32) -> El {
    el().size(size, size).radius(size / 2.0).fill(color).border(1.5, Color::WHITE.alpha(0.25))
        .shadow(1.5, 4.0, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.4 })
}

/// A tray and the gap under it, down to the toolbar.
fn above_bar(tray: Tray, content: El) -> El {
    col().key(format!("tray-{tray:?}")).hit().cursor(Cursor::Default).pb(TRAY_GAP)
        .on_press(|_: &mut Screen| {})
        .transition(Transition::offset(0.0, 8.0).combined(Transition::scale(0.9)).combined(Transition::opacity()))
        .on_pointer_move_local(|s: &mut Screen, p, tx| s.moved([p.window_x, p.window_y], tx))
        .on_hover_change(move |s: &mut Screen, on, tx| {
            s.over_tray = on;
            s.hover_tray(tray, on, tx);
        })
        .child(content)
}

/// The colours for the pointer in use: its own, then the others. The pencil's thicknesses
/// come after them.
fn ink_tray(hub: &Hub, style: &str) -> El {
    let picked = hub.picked_ink(style);
    let mut r = row().key("ink-tray").padding(6.0).gap(2.0).radius(15.0)
        .fill(GLASS).border(1.0, EDGE).shadow(8.0, 22.0, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.3 })
        .center_y();
    let dot = |key: &str, rgb: u32, ink: Option<u32>| {
        let mut b = el().key(format!("ink-{key}")).size(32.0, 32.0).radius(16.0).center().hit().cursor(Cursor::Default)
            .hover(Color::WHITE.alpha(0.08)).press_scale(0.85);
        if ink == picked {
            b = b.child(el().matched("ink-selection").size(32.0, 32.0).radius(16.0).fill(Color::WHITE.alpha(0.2))
                .pin(Some(0.0), Some(0.0), None, None));
        }
        // Picking a colour means drawing.
        b.child(ink_dot(hands::rgb(rgb), 20.0)).on_press(move |s: &mut Screen| {
            s.hub.set_ink_of(&s.hub.style(), ink);
            s.hub.set_click_through(false);
            s.close_tray();
        })
    };
    r = r.child(dot("own", hub.own_ink(style), None))
        .child(el().size(1.0, 18.0).mx(4.0).fill(Color::WHITE.alpha(0.16)));
    for (id, _, rgb) in crate::settings::INKS {
        r = r.child(dot(id, *rgb, Some(*rgb)));
    }
    if hands::base(style) == hands::PENCIL {
        let now = hub.with_settings(|s| s.pencil_width);
        r = r.child(el().size(1.0, 18.0).mx(4.0).fill(Color::WHITE.alpha(0.16)));
        for (i, (width, _)) in crate::settings::WIDTHS.iter().enumerate() {
            let mut b = el().key(format!("width-{i}")).size(32.0, 32.0).radius(16.0).center().hit().cursor(Cursor::Default)
                .hover(Color::WHITE.alpha(0.08)).press_scale(0.85);
            if (now - width).abs() < 0.01 {
                b = b.child(el().matched("width-selection").size(32.0, 32.0).radius(16.0).fill(Color::WHITE.alpha(0.2))
                    .pin(Some(0.0), Some(0.0), None, None));
            }
            let d = 4.0 + 4.0 * width;
            let width = *width;
            r = r.child(b.child(el().size(d, d).radius(d / 2.0).fill(Color::WHITE.alpha(0.9))).on_press(move |s: &mut Screen| {
                s.hub.change(|st| st.pencil_width = width);
                s.hub.set_click_through(false);
                s.close_tray();
            }));
        }
    }
    r
}

/// Above the speaker button: a slider for the volume.
fn volume_tray(on: bool, volume: f32) -> El {
    let (w, h, k, bar) = (150.0, 26.0, 16.0, 4.0);
    let travel = w - k;
    let value = move |x: f32| ((x - k / 2.0) / travel).clamp(0.0, 1.0);
    let shown = if on { volume } else { 0.0 };
    let slider = el().key("volume-slider").hit().cursor(Cursor::Default).size(w, h)
        .on_drag(move |s: &mut Screen, d: &mut Drag, tx| {
            let v = value(d.x);
            tx.instant();
            s.hub.change(|st| st.volume = v);
            if !s.hub.sound_on() && v > 0.0 {
                s.hub.set_sound_on(true);
            }
            if d.phase == Phase::Up {
                s.hub.preview();
            }
        })
        .child(el().size(w, bar).pin(Some(0.0), Some((h - bar) / 2.0), None, None).radius(bar / 2.0).fill(Color::WHITE.alpha(0.18)))
        .child(el().size(k / 2.0 + shown * travel, bar).pin(Some(0.0), Some((h - bar) / 2.0), None, None).radius(bar / 2.0).fill(Color::WHITE.alpha(0.9)))
        .child(el().size(k, k).pin(Some(shown * travel), Some((h - k) / 2.0), None, None).radius(k / 2.0).fill(Color::WHITE)
            .shadow(1.0, 3.0, Color::BLACK.alpha(0.35)));
    row().key("volume-tray").padding(6.0).px(12.0).gap(10.0).center_y().radius(15.0)
        .fill(GLASS).border(1.0, EDGE).shadow(8.0, 22.0, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.3 })
        .child(slider)
        .child(text(format!("{:.0} %", shown * 100.0)).w(40.0).font(rune::tok::TextStyle::new(12.5, 600.0)).color(Color::WHITE.alpha(0.75)))
}

/// Scenes for checking the drawing and the laser without a desktop:
/// `waypointer --snap out.png --scene ink` (or `laser`), with `--scale 2` for a HiDPI screen.
pub fn preview_spec() -> rune::AppSpec<Screen> {
    rune::AppSpec {
        scenes: &[("ink", preview_ink), ("laser", preview_laser), ("toolbar", preview_toolbar)],
        ..rune::AppSpec::new("Waypointer", (900.0, 560.0), || Screen::new(Hub::new(Settings::default()), 0), preview_view)
    }
}

/// The overlay over a light and a dark half, as over a slide and a dark app. The toolbar's
/// scene shows it over a dark desktop.
fn preview_view(s: &Screen, cx: &mut Cx<Screen>) -> El {
    let backdrop = if s.reveal_until.is_infinite() {
        el().w_full().h_full().fill(hands::rgb(0x1C1C21))
    } else {
        row().w_full().h_full()
            .child(el().grow(1.0).h_full().fill(hands::rgb(0xEDEDF0)))
            .child(el().grow(1.0).h_full().fill(hands::rgb(0x1C1C21)))
    };
    el().w_full().h_full()
        .child(backdrop.pin(Some(0.0), Some(0.0), None, None))
        .child(view(s, cx).pin(Some(0.0), Some(0.0), None, None))
}

pub fn is_preview(scene: &str) -> bool {
    matches!(scene, "ink" | "laser" | "toolbar")
}

/// Like a mouse: whole pixels.
fn mouse(points: impl Iterator<Item = [f32; 2]>) -> Vec<[f32; 2]> {
    points.map(|p| [p[0].round(), p[1].round()]).collect()
}

fn preview_stroke(s: &mut Screen, points: Vec<[f32; 2]>, color: u32, held: Held) {
    let mut stroke = Stroke::new(points[0], hands::rgb(color), 6.0);
    for p in &points[1..] {
        stroke.add(*p);
    }
    stroke.set_held(held);
    stroke.finished = Some(0.0);
    s.strokes.push(stroke);
}

fn preview_ink(s: &mut Screen) {
    // Loops, a ring around something, an arrow, a slow diagonal, a straight arrow and a box.
    let (free, arrow_key) = (Held::default(), Held { ctrl: true, ..Held::default() });
    let loops = mouse((0..520).map(|i| {
        let a = i as f32 * 0.03;
        [90.0 + a * 22.0 + 34.0 * a.cos(), 130.0 + 30.0 * a.sin()]
    }));
    preview_stroke(s, loops, hands::RED, free);
    let ring = mouse((0..400).map(|i| {
        let a = 0.4 + i as f32 * 0.0155;
        [660.0 + 150.0 * a.cos(), 330.0 + 85.0 * a.sin()]
    }));
    preview_stroke(s, ring, 0x0A84FF, free);
    let arrow = mouse((0..300).map(|i| {
        let t = i as f32 / 299.0;
        [110.0 + 380.0 * t, 470.0 - 160.0 * t - 70.0 * (t * std::f32::consts::PI).sin()]
    }));
    preview_stroke(s, arrow, 0x30C25A, arrow_key);
    let stairs = mouse((0..180).map(|i| [560.0 + i as f32 * 1.3, 470.0 + i as f32 * 0.35]));
    preview_stroke(s, stairs, 0xFFCC00, free);
    preview_stroke(s, vec![[60.0, 240.0], [380.0, 215.0]], hands::PURPLE, Held { shift: true, ..arrow_key });
    preview_stroke(s, vec![[520.0, 60.0], [840.0, 190.0]], 0xFF8A00, Held { alt: true, ..free });
}

/// The toolbar with the colours open, as the pointer on the ink button opens them.
fn preview_toolbar(s: &mut Screen) {
    // Its pictures first, so they show.
    let (done, wait) = std::sync::mpsc::channel();
    let looks = s.hub.pinned().iter().map(|id| (hands::base(id).to_string(), s.hub.tint_of(id))).collect();
    s.hub.art.load_thumbs(looks, move || {
        let _ = done.send(());
    });
    let _ = wait.recv_timeout(Duration::from_secs(10));
    // A snap is one frame, before layout tells the size.
    s.size = [900.0, 560.0];
    s.reveal_until = f64::INFINITY;
    s.tray = Some(Tray::Ink);
}

fn preview_laser(s: &mut Screen) {
    s.hub = Hub::new(Settings { pointer: hands::LASER.into(), ..Default::default() });
    // On the edge of the two halves.
    s.pointer = Some([450.0, 280.0]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    /// One overlay with its toolbar showing and settled, its settings in a file of its own.
    fn overlay(settings: Settings) -> (Arc<Hub>, Runtime<Screen>) {
        crate::settings::test_config();
        let hub = Hub::new(settings);
        let mut screen = Screen::new(hub.clone(), 0);
        screen.pointer = Some([800.0, 500.0]);
        screen.reveal_until = f64::INFINITY;
        let mut rt = Runtime::new(screen, view, (1600.0, 1000.0), Env { system_dark: true, scale: 1.0 });
        frames(&mut rt, 90);
        (hub, rt)
    }

    fn frames(rt: &mut Runtime<Screen>, n: usize) {
        for _ in 0..n {
            rt.frame(1.0 / 60.0);
        }
    }

    fn hover(rt: &mut Runtime<Screen>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} shows"));
        rt.pointer_move(x, y);
        frames(rt, 10);
    }

    fn click(rt: &mut Runtime<Screen>, key: &str) {
        hover(rt, key);
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        frames(rt, 10);
    }

    /// The pointer goes off the toolbar, and the tray's moment to cross the gap runs out.
    fn away(rt: &mut Runtime<Screen>) {
        rt.pointer_move(800.0, 300.0);
        frames(rt, 2);
        rt.update(|s, tx| {
            poll(s, tx.clock() + 1.0, tx);
        });
        frames(rt, 40);
    }

    /// What the hub's overlay handles do in the app when the mode changes: draw again.
    fn sync(rt: &mut Runtime<Screen>) {
        rt.update(|_, _| {});
        frames(rt, 2);
    }

    fn catches(rt: &Runtime<Screen>, (x, y): (f32, f32)) -> bool {
        rt.hit_regions().iter().any(|r| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3])
    }

    fn strokes(rt: &mut Runtime<Screen>) -> usize {
        let mut n = 0;
        rt.update(|s, _| n = s.strokes.len());
        n
    }

    fn drag(rt: &mut Runtime<Screen>) {
        rt.pointer_down(300.0, 300.0);
        for i in 1..=10 {
            rt.pointer_move(300.0 + i as f32 * 20.0, 300.0 + i as f32 * 8.0);
        }
        rt.pointer_up(500.0, 380.0);
        frames(rt, 2);
    }

    #[test]
    fn the_speaker_mutes_on_a_click_and_shows_the_volume_on_hover() {
        // The laser dot: the hands' pictures load in the background.
        let (hub, mut rt) = overlay(Settings { pointer: hands::LASER.into(), laser_sound: true, ..Default::default() });
        hover(&mut rt, "sound");
        assert!(rt.find("volume-tray").is_some(), "the pointer on the speaker opens the volume");

        assert!(hub.sound_on());
        click(&mut rt, "sound");
        assert!(!hub.sound_on(), "a click mutes");
        click(&mut rt, "sound");
        assert!(hub.sound_on(), "a second click turns the sound back on");

        let [sx, sy, sw, _] = rt.presented("volume-slider").expect("the slider shows").0;
        let y = sy + 13.0;
        rt.pointer_move(sx + sw * 0.9, y);
        frames(&mut rt, 10);
        rt.pointer_down(sx + sw * 0.9, y);
        rt.pointer_move(sx + sw * 0.3, y);
        rt.pointer_up(sx + sw * 0.3, y);
        frames(&mut rt, 2);
        let volume = hub.settings().volume;
        assert!(volume > 0.2 && volume < 0.4, "the drag set the volume: {volume}");

        away(&mut rt);
        assert!(rt.find("volume-tray").is_none(), "the volume goes once the pointer left");
    }

    #[test]
    fn on_the_toolbar_the_real_cursor_shows_instead_of_the_hand() {
        // The laser dot: the hands' pictures load in the background.
        let (_hub, mut rt) = overlay(Settings { pointer: hands::LASER.into(), ..Default::default() });
        let real = |rt: &Runtime<Screen>, at: &str| {
            assert_eq!(rt.cursor(), Cursor::Default, "{at}: the real cursor shows");
            assert!(rt.find("laser").is_none(), "{at}: the pointer steps aside");
        };
        let pointer = |rt: &Runtime<Screen>, at: &str| {
            assert_eq!(rt.cursor(), Cursor::Hidden, "{at}: no real cursor");
            assert!(rt.find("laser").is_some(), "{at}: the pointer shows");
        };
        away(&mut rt);
        pointer(&rt, "on the screen");
        for key in ["style-glove", "sound", "exit"] {
            hover(&mut rt, key);
            real(&rt, key);
        }
        let [bx, by, _, _] = rt.presented("toolbar").unwrap().0;
        rt.pointer_move(bx + 4.0, by + 25.0);
        frames(&mut rt, 2);
        real(&rt, "between the buttons");
        rt.pointer_down(bx + 4.0, by + 25.0);
        rt.pointer_up(bx + 4.0, by + 25.0);
        frames(&mut rt, 2);
        rt.update(|s, _| assert!(s.ripples.is_empty() && s.strokes.is_empty(), "a click there doesn't reach the screen"));

        // From the ink button up to its colours, without a blink on the way.
        hover(&mut rt, "ink");
        frames(&mut rt, 40);
        let (x, y) = rt.find("ink").unwrap();
        let (_, top) = rt.find("ink-tray").unwrap();
        for step in 0..=(y - top) as i32 {
            rt.pointer_move(x, y - step as f32);
            frames(&mut rt, 1);
            real(&rt, "on the way to the colours");
        }
        // Over to the speaker: the other tray opens, also on the way up to it.
        hover(&mut rt, "sound");
        frames(&mut rt, 40);
        assert!(rt.find("volume-tray").is_some() && rt.find("ink-tray").is_none(), "the volume is open");
        let (x, y) = rt.find("volume-tray").unwrap();
        rt.pointer_move(x, y);
        frames(&mut rt, 40);
        assert!(rt.find("volume-tray").is_some() && rt.find("ink-tray").is_none(), "and stays open");
        real(&rt, "on the volume");
        hover(&mut rt, "ink");
        frames(&mut rt, 40);

        click(&mut rt, "ink-red");
        frames(&mut rt, 40);
        pointer(&rt, "with a colour picked the tray is gone");

        hover(&mut rt, "sound");
        away(&mut rt);
        pointer(&rt, "back on the screen");
    }

    #[test]
    fn with_drawing_off_clicks_reach_the_apps_but_the_toolbar_works() {
        let (hub, mut rt) = overlay(Settings { hint_shown: true, ..Default::default() });
        hub.activate();
        sync(&mut rt);
        assert!(catches(&rt, (300.0, 300.0)), "with drawing on, the screen takes the clicks");
        hover(&mut rt, "ink");
        assert!(rt.find("ink-tray").is_some(), "the pointer on the ink button opens the colours");

        click(&mut rt, "ink");
        assert!(hub.mode().click_through, "a click lets clicks through");
        sync(&mut rt);
        away(&mut rt);
        assert!(rt.find("ink-tray").is_none(), "the colours go once the pointer left");
        assert!(!catches(&rt, (300.0, 300.0)), "clicks on the screen reach the apps");
        let ink = rt.find("ink").expect("the toolbar stays");
        assert!(catches(&rt, ink), "the toolbar still takes its clicks");
        drag(&mut rt);
        assert_eq!(strokes(&mut rt), 0, "a drag draws nothing");

        hover(&mut rt, "ink");
        click(&mut rt, "ink-red");
        assert!(!hub.mode().click_through, "picking a colour means drawing again");
        assert_eq!(hub.picked_ink("pencil"), Some(hands::RED));
        assert_eq!(hub.picked_ink("lavender"), None, "only for the pointer in use");
        sync(&mut rt);
        away(&mut rt);
        assert!(catches(&rt, (300.0, 300.0)));
        drag(&mut rt);
        assert_eq!(strokes(&mut rt), 1, "now a drag draws");
    }

    #[test]
    fn it_draws_again_after_turning_off_with_alt_held() {
        use crate::hub::Modifier;
        // The laser dot: the hands' pictures load in the background.
        let (hub, mut rt) = overlay(Settings { pointer: hands::LASER.into(), hint_shown: true, ..Default::default() });
        for round in 1..=3 {
            // Alt is part of the default shortcut, and lets clicks through while it is held.
            for on in [true, false] {
                hub.modifier(Modifier::Alt, true);
                sync(&mut rt);
                hub.toggle();
                hub.modifier(Modifier::Alt, false);
                sync(&mut rt);
                assert_eq!(hub.active(), on);
                if on {
                    away(&mut rt);
                    assert!(catches(&rt, (300.0, 300.0)), "round {round}: the screen takes the clicks");
                    assert!(rt.find("laser").is_some(), "round {round}: the pointer shows");
                    drag(&mut rt);
                    assert_eq!(strokes(&mut rt), 1, "round {round}: a drag draws");
                    rt.update(|s, _| s.strokes.clear());
                }
            }
        }
    }

    #[test]
    fn keys_held_while_drawing_shape_the_line() {
        use crate::hub::Modifier;
        use crate::ink::Shape;
        let (hub, mut rt) = overlay(Settings { hint_shown: true, ..Default::default() });
        hub.activate();
        sync(&mut rt);
        // What the hub's overlay handles do in the app.
        let key = |rt: &mut Runtime<Screen>, key, down| {
            hub.modifier(key, down);
            let held = hub.mode().held;
            rt.update(|s, tx| s.set_held(held, tx.clock()));
            frames(rt, 2);
        };
        let shape = |rt: &mut Runtime<Screen>| {
            let mut last = None;
            rt.update(|s, _| last = s.strokes.last().map(|st| (st.shape, st.arrow)));
            last
        };
        // Alt goes down before the line begins, when it would let clicks through otherwise.
        rt.pointer_down(300.0, 300.0);
        key(&mut rt, Modifier::Alt, true);
        rt.pointer_move(500.0, 380.0);
        frames(&mut rt, 2);
        assert_eq!(shape(&mut rt), Some((Shape::Rectangle, false)));
        key(&mut rt, Modifier::Shift, true);
        assert_eq!(shape(&mut rt), Some((Shape::Square, false)), "it changes with the keys");
        key(&mut rt, Modifier::Alt, false);
        key(&mut rt, Modifier::Ctrl, true);
        assert_eq!(shape(&mut rt), Some((Shape::Line, true)));
        rt.pointer_up(500.0, 380.0);
        frames(&mut rt, 2);
        key(&mut rt, Modifier::Shift, false);
        key(&mut rt, Modifier::Ctrl, false);
        assert_eq!(shape(&mut rt), Some((Shape::Line, true)), "finished, it stays as it is");
        drag(&mut rt);
        assert_eq!(shape(&mut rt), Some((Shape::Free, false)));

        for (wait, want) in [(1, Shape::Square), (20, Shape::Free)] {
            rt.pointer_down(300.0, 300.0);
            rt.pointer_move(500.0, 380.0);
            key(&mut rt, Modifier::Alt, true);
            key(&mut rt, Modifier::Shift, true);
            key(&mut rt, Modifier::Shift, false);
            key(&mut rt, Modifier::Alt, false);
            frames(&mut rt, wait);
            rt.pointer_up(500.0, 380.0);
            frames(&mut rt, 2);
            assert_eq!(shape(&mut rt), Some((want, false)), "{wait} frames after the keys went up");
        }
    }

    #[test]
    fn the_ring_where_you_click_can_be_turned_off() {
        let (hub, mut rt) = overlay(Settings { pointer: "glove".into(), hint_shown: true, ..Default::default() });
        hub.activate();
        sync(&mut rt);
        let rings = |rt: &mut Runtime<Screen>| {
            let mut n = 0;
            rt.update(|s, _| n = s.ripples.len());
            n
        };
        rt.pointer_down(300.0, 300.0);
        rt.pointer_up(300.0, 300.0);
        frames(&mut rt, 2);
        assert_eq!(rings(&mut rt), 1, "a click leaves a ring");
        hub.change(|s| s.ripples = false);
        rt.pointer_down(400.0, 300.0);
        rt.pointer_up(400.0, 300.0);
        frames(&mut rt, 2);
        assert_eq!(rings(&mut rt), 1, "with the ring off, no new one");
    }

    #[test]
    fn the_pencil_has_no_ring_and_no_sound() {
        let (hub, mut rt) = overlay(Settings { hint_shown: true, ..Default::default() });
        hub.activate();
        sync(&mut rt);
        assert!(!hub.sound_on(), "quiet from the start");
        rt.pointer_down(300.0, 300.0);
        frames(&mut rt, 2);
        rt.update(|s, _| assert!(s.ripples.is_empty(), "no ring, though the ring is on"));
        rt.pointer_up(300.0, 300.0);

        hub.set_sound_on(true);
        assert!(hub.sound_on(), "the speaker turns its sound on");
        hub.set_sound_on(false);
        hub.pick("glove");
        assert!(hub.sound_on(), "the hands keep theirs");
    }

    #[test]
    fn a_line_goes_and_comes_back() {
        let (hub, mut rt) = overlay(Settings { hint_shown: true, ..Default::default() });
        hub.activate();
        sync(&mut rt);
        drag(&mut rt);
        drag(&mut rt);
        let ids = |rt: &mut Runtime<Screen>| {
            let mut ids = Vec::new();
            rt.update(|s, _| ids = s.strokes.iter().map(|st| st.id).collect());
            ids
        };
        let both = ids(&mut rt);
        assert_eq!(both.len(), 2);
        let (screen, last) = hub.take_undo().expect("a line to undo");
        assert_eq!((screen, last), (0, both[1]), "the newest line");
        rt.update(|s, tx| s.undo_line(last, tx));
        frames(&mut rt, 2);
        assert_eq!(ids(&mut rt), vec![both[0]]);
        assert_eq!(hub.take_redo(), Some((0, last)));
        rt.update(|s, tx| s.redo_line(last, tx));
        frames(&mut rt, 2);
        assert_eq!(ids(&mut rt), both, "back where it was");
    }

    #[test]
    fn the_pointer_fades_while_clicks_go_through() {
        // On KDE, where the pointer follows the cursor while clicks go through.
        struct KWin;
        impl crate::hub::Services for KWin {
            fn can_track(&self) -> bool {
                true
            }
        }
        let (hub, mut rt) = overlay(Settings { pointer: hands::LASER.into(), hint_shown: true, ..Default::default() });
        hub.set_services(Box::new(KWin));
        hub.activate();
        sync(&mut rt);
        rt.pointer_move(700.0, 400.0);
        frames(&mut rt, 30);
        let alpha = |rt: &Runtime<Screen>| rt.presented("laser").expect("the dot shows").1;
        assert!(alpha(&rt) > 0.99);
        hub.set_click_through(true);
        sync(&mut rt);
        frames(&mut rt, 60);
        assert!((alpha(&rt) - THROUGH_ALPHA).abs() < 0.02, "faint: {}", alpha(&rt));
    }

    #[test]
    fn the_pencil_writes_and_the_others_fade() {
        let (hub, mut rt) = overlay(Settings { hint_shown: true, ..Default::default() });
        hub.activate();
        sync(&mut rt);
        drag(&mut rt);
        rt.pointer_down(700.0, 300.0);
        rt.pointer_up(700.0, 300.0);
        frames(&mut rt, 2);
        assert_eq!(strokes(&mut rt), 2, "a line, and a dot for a click");

        hub.pick("glove");
        rt.pointer_down(800.0, 300.0);
        rt.pointer_up(800.0, 300.0);
        frames(&mut rt, 2);
        assert_eq!(strokes(&mut rt), 2, "a click with a hand only taps");
        drag(&mut rt);
        assert_eq!(strokes(&mut rt), 3);
        rt.update(|s, tx| {
            poll(s, tx.clock() + 60.0, tx);
        });
        assert_eq!(strokes(&mut rt), 2, "the hand's line is gone, the pencil's stay");
        hub.change(|s| s.pencil_fade_seconds = 3.0);
        rt.update(|s, tx| {
            poll(s, tx.clock() + 60.0, tx);
        });
        assert_eq!(strokes(&mut rt), 0, "unless the user wants them to fade");
    }

    #[test]
    fn a_line_fades_while_the_pointer_rests() {
        let (hub, mut rt) = overlay(Settings { pointer: "glove".into(), hint_shown: true, ..Default::default() });
        hub.activate();
        sync(&mut rt);
        rt.update(|s, tx| {
            s.reveal_until = 0.0;
            let mut line = Stroke::new([300.0, 300.0], Color::WHITE, 6.0);
            line.finished = Some(tx.clock());
            s.strokes.push(line);
            // Let the tap and the stick come to rest first.
            for _ in 0..600 {
                poll(s, tx.clock(), tx);
                s.last_poll = Some(tx.clock() - 0.1);
            }
            let fades = tx.clock() + 3.0;
            for t in [fades, fades + 1e-9, fades + 0.3] {
                assert!(poll(s, t, tx), "it goes on fading, whenever the wake comes");
            }
            poll(s, fades + 0.7, tx);
            assert!(s.strokes.is_empty());
        });
    }

    #[test]
    fn each_pointer_keeps_its_own_colour() {
        let (hub, _rt) = overlay(Settings { pointer: "glove".into(), ..Default::default() });
        let purple = hub.ink_of("lavender");
        hub.set_ink_of("glove", Some(0x30C25A));
        assert_eq!(hub.ink(), hands::rgb(0x30C25A));
        assert_eq!(hub.ink_of("lavender"), purple, "the lavender hand still draws purple");
        hub.pick("lavender");
        assert_eq!(hub.ink(), purple);
        hub.pick("glove");
        assert_eq!(hub.ink(), hands::rgb(0x30C25A), "and the glove kept its green");
    }
}
