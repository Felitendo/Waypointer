//! What all parts share: the settings, whether the pointer is on, where clicks go, and the
//! handles of the overlays and windows. Any thread may call it: the tray, D-Bus, the shortcut
//! listener and the overlays themselves.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rune::{AppHandle, OverlayHandle, OverlayInput};

use crate::art::Cache;
use crate::hands::{self, Custom};
use crate::i18n::{tr, trf};
use crate::ink::Held;
use crate::overlay::Screen;
use crate::settings::{InteractKey, Settings};
use crate::sound::Sound;

/// What the platform side does for the hub. Each part may be missing (not KDE, no KWin).
pub trait Services: Send + Sync {
    /// Esc turns the pointer off, but only while it is on.
    fn set_esc(&self, _on: bool) {}
    /// So many pointers of the toolbar have a shortcut now: none while the pointer is off.
    fn set_pointer_keys(&self, _count: usize) {}
    /// Follow the cursor while clicks pass through to the apps.
    fn set_tracking(&self, _on: bool) {}
    /// Ask where the panels are and where the cursor is; answered with `Hub::areas`.
    fn request_areas(&self) {}
    fn refresh_tray(&self) {}
    fn can_track(&self) -> bool {
        false
    }
}

pub struct NoServices;
impl Services for NoServices {}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mode {
    pub active: bool,
    /// Latched with a double tap on Shift or the ink button: clicks reach the apps, the hand
    /// stays, and the toolbar still takes its own.
    pub click_through: bool,
    pub interact_held: bool,
    /// The button is down on the screen, for a tap or a line.
    pub drawing: bool,
    pub held: Held,
    /// Clicks go to the apps right now.
    pub pass: bool,
    /// They pass but the toolbar still takes its own: not while Alt is held.
    pub bar_only: bool,
    /// The real cursor shows instead of the hand.
    pub hand_hidden: bool,
    pub tracking: bool,
}

pub struct OverlayEntry {
    pub handle: OverlayHandle<Screen>,
    /// The output's name (DP-1), to match KWin's answer.
    pub name: Option<String>,
    /// Its top-left in compositor coordinates.
    pub origin: (f32, f32),
}

pub struct Hub {
    settings: Mutex<Settings>,
    custom: Mutex<Vec<Custom>>,
    mode: Mutex<Mode>,
    overlays: Mutex<Vec<OverlayEntry>>,
    pub art: Arc<Cache>,
    pub sound: Sound,
    services: OnceLock<Box<dyn Services>>,
    settings_window: OnceLock<AppHandle<crate::ui::Ui>>,
    quitting: AtomicBool,
    shift: Mutex<ShiftTaps>,
    lines: Mutex<Lines>,
    clock: std::time::Instant,
    pub can_hold: AtomicBool,
}

/// The finished lines on all screens, oldest first, and those undone, last undone last. Each
/// is (screen, line id): the screens keep the lines themselves.
#[derive(Default)]
struct Lines {
    done: Vec<(usize, u64)>,
    undone: Vec<(usize, u64)>,
}

#[derive(Default)]
struct ShiftTaps {
    down_at: Option<f64>,
    last_tap: Option<f64>,
}

impl Hub {
    pub fn new(settings: Settings) -> Arc<Hub> {
        Arc::new(Hub {
            settings: Mutex::new(settings),
            custom: Mutex::new(hands::load_custom()),
            mode: Mutex::new(Mode::default()),
            overlays: Mutex::new(Vec::new()),
            art: Arc::new(Cache::default()),
            sound: Sound::new(),
            services: OnceLock::new(),
            settings_window: OnceLock::new(),
            quitting: AtomicBool::new(false),
            shift: Mutex::new(ShiftTaps::default()),
            lines: Mutex::new(Lines::default()),
            clock: std::time::Instant::now(),
            can_hold: AtomicBool::new(false),
        })
    }

    pub fn set_services(&self, services: Box<dyn Services>) {
        let _ = self.services.set(services);
    }

    fn services(&self) -> &dyn Services {
        static NONE: NoServices = NoServices;
        self.services.get().map(|s| s.as_ref()).unwrap_or(&NONE)
    }

    pub fn set_overlays(&self, overlays: Vec<OverlayEntry>) {
        *self.overlays.lock().unwrap() = overlays;
    }

    pub fn set_settings_window(&self, handle: AppHandle<crate::ui::Ui>) {
        let _ = self.settings_window.set(handle);
    }

    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    // --- settings -----------------------------------------------------------------------

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    pub fn with_settings<R>(&self, f: impl FnOnce(&Settings) -> R) -> R {
        f(&self.settings.lock().unwrap())
    }

    /// Changes the settings, saves them and tells everything that shows them.
    pub fn change(&self, f: impl FnOnce(&mut Settings)) {
        let (before, after) = {
            let mut s = self.settings.lock().unwrap();
            let before = s.clone();
            f(&mut s);
            s.size = s.size.clamp(crate::settings::SIZE_RANGE.0, crate::settings::SIZE_RANGE.1);
            s.volume = s.volume.clamp(0.0, 1.0);
            (before, s.clone())
        };
        if before == after {
            return;
        }
        after.save();
        if before.tap_sound != after.tap_sound {
            self.sound.load(&after.tap_sound);
        }
        if before.language != after.language {
            crate::i18n::set(&after.language);
        }
        if before.volume != after.volume {
            self.sound.set_volume(after.volume);
        }
        // Turned off while latched: let go, as nothing else might.
        if before.double_shift && !after.double_shift && self.mode().click_through {
            self.set_click_through(false);
        }
        self.change_mode(|_| {});
        self.refresh();
        self.services().refresh_tray();
    }

    pub fn custom_hands(&self) -> Vec<Custom> {
        self.custom.lock().unwrap().clone()
    }

    pub fn set_custom_hands(&self, list: Vec<Custom>) {
        let _ = hands::save_custom(&list);
        *self.custom.lock().unwrap() = list;
        self.refresh();
    }

    /// Every pointer id: built-in hands, the user's own, the laser, each with its copies.
    pub fn styles(&self) -> Vec<String> {
        let mut originals: Vec<String> = hands::BUILT_IN.iter().map(|b| b.id.to_string()).collect();
        originals.extend(self.custom.lock().unwrap().iter().map(|c| c.id.clone()));
        originals.push(hands::LASER.to_string());
        let copies = self.with_settings(|s| s.copies.clone());
        let mut ids = Vec::new();
        for id in originals {
            let of: Vec<String> = copies.iter().filter(|c| hands::base(c) == id && *c != &id).cloned().collect();
            ids.push(id);
            ids.extend(of);
        }
        ids
    }

    /// Makes a copy of a pointer, in a colour none of its others has, next to it in the
    /// toolbar if there is room. Returns its id.
    pub fn duplicate(&self, id: &str) -> Option<String> {
        if !self.is_style(id) {
            return None;
        }
        let base = hands::base(id);
        let styles = self.styles();
        let copy = (2..).map(|n| format!("{base}{}{n}", hands::COPY)).find(|c| !styles.contains(c))?;
        let used: Vec<u32> = styles.iter().filter(|s| hands::base(s) == base).map(|s| self.picked_ink(s).unwrap_or_else(|| self.own_ink(s))).collect();
        let ink = crate::settings::INKS.iter().map(|i| i.2).find(|i| !used.contains(i));
        let mut pinned = self.pinned();
        if pinned.len() < hands::MAX_PINNED {
            let at = pinned.iter().position(|p| p == id).map_or(pinned.len(), |i| i + 1);
            pinned.insert(at, copy.clone());
        }
        let new = copy.clone();
        self.change(|s| {
            s.copies.push(new.clone());
            s.pinned = pinned;
            if let Some(ink) = ink {
                s.inks.insert(new, ink);
            }
        });
        Some(copy)
    }

    /// Deletes a copy, or all copies of a hand of the user's that goes.
    pub fn delete_copies(&self, gone: impl Fn(&str) -> bool) {
        self.change(|s| {
            s.copies.retain(|c| !gone(c));
            s.pinned.retain(|p| !(p.contains(hands::COPY) && gone(p)));
            s.inks.retain(|id, _| !(id.contains(hands::COPY) && gone(id)));
            if s.pointer.contains(hands::COPY) && gone(&s.pointer) {
                s.pointer = hands::base(&s.pointer).to_string();
            }
        });
    }

    pub fn is_style(&self, id: &str) -> bool {
        self.styles().iter().any(|s| s == id)
    }

    pub fn valid_style(&self, id: &str) -> String {
        if self.is_style(id) { id.to_string() } else { hands::PENCIL.to_string() }
    }

    pub fn pinned(&self) -> Vec<String> {
        let raw = self.with_settings(|s| s.pinned.clone());
        let mut out: Vec<String> = Vec::new();
        for id in raw {
            if self.is_style(&id) && !out.contains(&id) {
                out.push(id);
            }
        }
        if out.is_empty() {
            out = hands::DEFAULT_PINNED.iter().map(|s| s.to_string()).collect();
        }
        out.truncate(hands::MAX_PINNED);
        out
    }

    pub fn title(&self, id: &str) -> String {
        if let Some((base, n)) = id.split_once(hands::COPY) {
            return format!("{} {n}", self.title(base));
        }
        if id == hands::LASER {
            return tr("Laser pointer").into();
        }
        if let Some(c) = self.custom.lock().unwrap().iter().find(|c| c.id == id) {
            return c.name.clone();
        }
        hands::BUILT_IN.iter().find(|b| b.id == id).map(|b| tr(b.title).to_string()).unwrap_or_else(|| id.to_string())
    }

    /// The colour a pointer draws in: the one the user picked for it, or its own.
    pub fn ink_of(&self, id: &str) -> rune::Color {
        hands::rgb(self.picked_ink(id).unwrap_or_else(|| self.own_ink(id)))
    }

    /// A pointer's own colour, as `0xRRGGBB`.
    pub fn own_ink(&self, id: &str) -> u32 {
        let id = hands::base(id);
        if id == hands::LASER {
            return hands::RED;
        }
        if let Some(c) = self.custom.lock().unwrap().iter().find(|c| c.id == id) {
            return c.ink;
        }
        hands::BUILT_IN.iter().find(|b| b.id == id).map(|b| b.ink).unwrap_or(0x8754F2)
    }

    /// The colour the user picked for a pointer, if any, as `0xRRGGBB`.
    pub fn picked_ink(&self, id: &str) -> Option<u32> {
        self.with_settings(|s| s.inks.get(id).copied())
    }

    /// Picks the colour a pointer draws in, or `None` for its own. The others keep theirs.
    pub fn set_ink_of(&self, id: &str, ink: Option<u32>) {
        self.change(|s| {
            match ink {
                Some(c) => s.inks.insert(id.to_string(), c),
                None => s.inks.remove(id),
            };
        });
    }

    /// The colour lines are drawn in now: that of the pointer in use.
    pub fn ink(&self) -> rune::Color {
        self.ink_of(&self.style())
    }

    /// The colour a pencil or a cursor glove is painted in, when it isn't its own.
    pub fn tint_of(&self, id: &str) -> Option<u32> {
        if !hands::tints(id) {
            return None;
        }
        let ink = self.picked_ink(id)?;
        (ink != self.own_ink(id)).then_some(ink)
    }

    /// A pointer's picture for the toolbar and the settings: made in the background when it
    /// isn't there yet, and drawn again then.
    pub fn thumb(self: &Arc<Self>, id: &str) -> Option<rune::Pixels> {
        let hub = self.clone();
        self.art.thumb(hands::base(id), self.tint_of(id), move || hub.refresh())
    }

    /// What kind of pointer is in use: the pencil, the laser, or a hand's id.
    pub fn kind(&self) -> String {
        hands::base(&self.style()).to_string()
    }

    pub fn style(&self) -> String {
        let id = self.with_settings(|s| s.pointer.clone());
        self.valid_style(&id)
    }

    pub fn sound_on(&self) -> bool {
        let kind = self.kind();
        self.with_settings(|s| match kind.as_str() {
            hands::LASER => s.laser_sound,
            hands::PENCIL => s.pencil_sound,
            _ => s.hand_sound,
        })
    }

    pub fn set_sound_on(&self, on: bool) {
        let kind = self.kind();
        self.change(|s| match kind.as_str() {
            hands::LASER => s.laser_sound = on,
            hands::PENCIL => s.pencil_sound = on,
            _ => s.hand_sound = on,
        });
    }

    /// Plays the tap sound once, at the volume set, to hear a change.
    pub fn preview(&self) {
        let name = self.with_settings(|s| s.tap_sound.clone());
        self.sound.preview(&name);
    }

    pub fn pick(&self, id: &str) {
        let id = self.valid_style(id);
        self.change(|s| s.pointer = id);
    }

    /// Picks the pointer at place `i` of the toolbar.
    pub fn pick_pinned(&self, i: usize) {
        if let Some(id) = self.pinned().get(i) {
            self.pick(id);
        }
    }

    // --- on and off ---------------------------------------------------------------------

    pub fn mode(&self) -> Mode {
        *self.mode.lock().unwrap()
    }

    pub fn active(&self) -> bool {
        self.mode().active
    }

    pub fn toggle(&self) {
        if self.active() { self.deactivate("toggled") } else { self.activate() }
    }

    pub fn activate(&self) {
        let before = self.change_mode(|m| {
            if !m.active {
                *m = Mode { active: true, held: m.held, ..Mode::default() };
            }
        });
        if before.active {
            return;
        }
        let first = !self.with_settings(|s| s.hint_shown);
        let hint = first.then(|| self.first_hint());
        if first {
            self.change(|s| s.hint_shown = true);
        }
        let now = self.now();
        for o in self.overlays.lock().unwrap().iter() {
            let hint = hint.clone();
            o.handle.update(move |s: &mut Screen, _| s.turned_on(now, hint));
            o.handle.show();
        }
        self.services().request_areas();
        self.services().refresh_tray();
    }

    pub fn deactivate(&self, reason: &str) {
        let before = self.change_mode(|m| {
            if m.active {
                *m = Mode { held: m.held, ..Mode::default() };
            }
        });
        if !before.active {
            return;
        }
        eprintln!("waypointer: pointer off ({reason})");
        *self.lines.lock().unwrap() = Lines::default();
        for o in self.overlays.lock().unwrap().iter() {
            o.handle.update(|s: &mut Screen, _| s.turned_off());
            o.handle.hide();
        }
        self.services().refresh_tray();
    }

    pub fn clear(&self) {
        *self.lines.lock().unwrap() = Lines::default();
        for o in self.overlays.lock().unwrap().iter() {
            o.handle.update(|s: &mut Screen, _| s.clear());
        }
    }

    /// A screen finished a line. What was undone can't come back after it.
    pub fn line_done(&self, screen: usize, id: u64) {
        let dropped = {
            let mut lines = self.lines.lock().unwrap();
            lines.done.push((screen, id));
            !std::mem::take(&mut lines.undone).is_empty()
        };
        if dropped {
            for o in self.overlays.lock().unwrap().iter() {
                o.handle.update(|s: &mut Screen, _| s.undone.clear());
            }
        }
    }

    /// Lines that faded away: there is nothing to undo there.
    pub fn lines_gone(&self, screen: usize, ids: &[u64]) {
        self.lines.lock().unwrap().done.retain(|(i, id)| *i != screen || !ids.contains(id));
    }

    /// The line to take away, from the newest, and on which screen.
    pub(crate) fn take_undo(&self) -> Option<(usize, u64)> {
        let mut lines = self.lines.lock().unwrap();
        let line = lines.done.pop()?;
        lines.undone.push(line);
        Some(line)
    }

    /// The line to bring back, the last one undone first.
    pub(crate) fn take_redo(&self) -> Option<(usize, u64)> {
        let mut lines = self.lines.lock().unwrap();
        let line = lines.undone.pop()?;
        lines.done.push(line);
        Some(line)
    }

    pub fn undo(&self) {
        let Some((screen, id)) = self.take_undo() else { return };
        if let Some(o) = self.overlays.lock().unwrap().get(screen) {
            o.handle.update(move |s: &mut Screen, tx| s.undo_line(id, tx));
        }
    }

    pub fn redo(&self) {
        let Some((screen, id)) = self.take_redo() else { return };
        if let Some(o) = self.overlays.lock().unwrap().get(screen) {
            o.handle.update(move |s: &mut Screen, tx| s.redo_line(id, tx));
        }
    }

    /// Esc, or the toolbar's close button.
    pub fn exit(&self) {
        self.clear();
        self.deactivate("exit");
    }

    fn first_hint(&self) -> Vec<(String, String)> {
        let s = self.settings();
        let mut parts = vec![(tr("Click").to_string(), tr("to tap").to_string()), (tr("Drag").into(), tr("to draw").into())];
        if self.can_hold.load(Ordering::Relaxed) && s.interact_key != InteractKey::Off {
            let key = if s.interact_key == InteractKey::Ctrl { tr("Ctrl") } else { tr("Alt") };
            parts.push((trf("Hold {}", &[&key]), tr("to click for real").into()));
        }
        if self.can_hold.load(Ordering::Relaxed) && s.double_shift {
            parts.push((tr("Double-tap ⇧").into(), tr("to click through").into()));
        }
        parts.push((tr("Esc").into(), tr("to exit").into()));
        parts
    }

    /// Redraws every overlay and the settings window with the latest settings.
    pub fn refresh(&self) {
        for o in self.overlays.lock().unwrap().iter() {
            o.handle.update(|_: &mut Screen, _| {});
        }
        if let Some(window) = self.settings_window.get() {
            window.update(|_, _| {});
        }
    }

    pub fn refresh_tray(&self) {
        self.services().refresh_tray();
    }

    pub fn can_track(&self) -> bool {
        self.services().can_track()
    }

    // --- where clicks go ----------------------------------------------------------------

    pub fn set_drawing(&self, on: bool) {
        self.change_mode(|m| {
            m.drawing = on;
            // The click came here, so a key that is held already shapes the line too. It can be
            // a moment ahead: the keys come from a thread of their own.
            m.interact_held &= !on;
        });
    }

    /// Changes the mode and tells the overlays and KWin what is new. Returns the mode before.
    /// The overlays stay locked until all is sent: the shortcut and its keys going up come from
    /// two threads, and the last change has to arrive last.
    fn change_mode(&self, change: impl FnOnce(&mut Mode)) -> Mode {
        let s = self.settings();
        let can_track = self.services().can_track();
        let overlays = self.overlays.lock().unwrap();
        let (before, after) = {
            let mut m = self.mode.lock().unwrap();
            let before = *m;
            change(&mut m);
            let interact = m.interact_held && !m.drawing && s.interact_key != InteractKey::Off;
            m.pass = m.active && (m.click_through || interact);
            m.bar_only = m.pass && !interact;
            let keep = m.pass && can_track && (m.click_through || s.interact_keeps_hand);
            m.hand_hidden = m.pass && !keep;
            m.tracking = keep;
            (before, *m)
        };
        // All clicks pass (Alt held), or the overlay takes those on its `hit` parts: everything,
        // or while clicks go through just the toolbar.
        let all = |m: &Mode| m.pass && !m.bar_only;
        if all(&before) != all(&after) {
            let input = if all(&after) { OverlayInput::None } else { OverlayInput::Regions };
            for o in overlays.iter() {
                o.handle.set_input(input);
            }
            // Back from passing every click on: show the hand where the cursor is now.
            if after.active && !all(&after) {
                self.services().request_areas();
            }
        }
        if before.tracking != after.tracking {
            self.services().set_tracking(after.tracking);
        }
        self.services().set_esc(after.active && !after.click_through);
        self.services().set_pointer_keys(if after.active && s.pointer_shortcuts { self.pinned().len() } else { 0 });
        if before != after && (before.active || after.active) {
            // They read the mode as they draw.
            for o in overlays.iter() {
                o.handle.update(|_: &mut Screen, _| {});
            }
        }
        if before.click_through != after.click_through {
            self.services().refresh_tray();
        }
        before
    }

    /// Clicks go through to the apps, or the hand taps and draws again: a double tap on Shift
    /// or the toolbar's ink button.
    pub fn set_click_through(&self, on: bool) {
        let before = self.change_mode(|m| m.click_through = m.active && on);
        if !before.active || before.click_through == on {
            return;
        }
        let shift = self.can_hold.load(Ordering::Relaxed) && self.with_settings(|s| s.double_shift);
        let mut hint: Vec<(String, String)> = if on {
            vec![(tr("Clicks go through").into(), tr("to the apps").into())]
        } else {
            vec![(tr("Taps").into(), tr("clicks don't reach apps").into())]
        };
        if shift {
            hint.push((tr("Double-tap ⇧").into(), if on { tr("to tap again") } else { tr("to click through") }.into()));
        }
        let now = self.now();
        for o in self.overlays.lock().unwrap().iter() {
            let hint = hint.clone();
            o.handle.update(move |s: &mut Screen, _| s.show_hint(hint, now, 1.6));
        }
    }

    /// Alt, Ctrl, Shift or Meta went down or up anywhere.
    pub fn modifier(&self, key: Modifier, pressed: bool) {
        let s = self.settings();
        let (held, drawing) = {
            let mut m = self.mode.lock().unwrap();
            match key {
                Modifier::Ctrl => m.held.ctrl = pressed,
                Modifier::Shift => m.held.shift = pressed,
                Modifier::Alt => m.held.alt = pressed,
                Modifier::Meta => {}
            }
            (m.held, m.drawing)
        };
        if key != Modifier::Meta {
            for o in self.overlays.lock().unwrap().iter() {
                o.handle.update(move |s: &mut Screen, tx| s.set_held(held, tx.clock()));
            }
        }
        let interact = match s.interact_key {
            InteractKey::Alt => Some(Modifier::Alt),
            InteractKey::Ctrl => Some(Modifier::Ctrl),
            InteractKey::Off => None,
        };
        if Some(key) == interact {
            // Pressed while drawing, it shapes the line, and the next ones until it goes up.
            self.change_mode(|m| m.interact_held = pressed && !m.drawing);
        }

        // A clean double tap on Shift: two short presses, nothing else in between.
        let now = self.now();
        let mut taps = self.shift.lock().unwrap();
        if key != Modifier::Shift {
            if pressed {
                *taps = ShiftTaps::default();
            }
            return;
        }
        if !self.active() || !s.double_shift || drawing {
            *taps = ShiftTaps::default();
            return;
        }
        if pressed {
            taps.down_at = Some(now);
            return;
        }
        let Some(down) = taps.down_at.take() else { return };
        if now - down > 0.3 {
            taps.last_tap = None;
            return;
        }
        if taps.last_tap.is_some_and(|last| down - last < 0.35) {
            taps.last_tap = None;
            drop(taps);
            let on = !self.mode().click_through;
            self.set_click_through(on);
            return;
        }
        taps.last_tap = Some(now);
    }

    /// A click on an overlay spoils a double tap on Shift.
    pub fn tapped(&self) {
        *self.shift.lock().unwrap() = ShiftTaps::default();
        if self.sound_on() {
            self.sound.play();
        }
    }

    /// From KWin: where the panels leave room on each screen, and where the cursor is.
    pub fn areas(&self, areas: HashMap<String, [f32; 4]>, cursor: Option<(f32, f32)>) {
        if !self.active() {
            return;
        }
        for o in self.overlays.lock().unwrap().iter() {
            let area = o.name.as_ref().and_then(|n| areas.get(n)).map(|a| [a[0] - o.origin.0, a[1] - o.origin.1, a[2], a[3]]);
            let local = cursor.map(|c| [c.0 - o.origin.0, c.1 - o.origin.1]);
            o.handle.update(move |s: &mut Screen, _| s.areas(area, local));
        }
    }

    /// From KWin, while clicks pass through: where the cursor went.
    pub fn tracked(&self, x: f32, y: f32) {
        if !self.mode().tracking {
            return;
        }
        for o in self.overlays.lock().unwrap().iter() {
            let local = [x - o.origin.0, y - o.origin.1];
            o.handle.update(move |s: &mut Screen, tx| s.tracked(local, tx));
        }
    }

    /// One overlay got the pointer: it shows the toolbar, the others don't.
    pub fn pointer_on(&self, index: usize) {
        for (i, o) in self.overlays.lock().unwrap().iter().enumerate() {
            if i != index {
                o.handle.update(|s: &mut Screen, _| s.current = false);
            }
        }
    }

    // --- windows ------------------------------------------------------------------------

    pub fn show_settings(&self) {
        // The overlay would sit over the window.
        self.exit();
        if let Some(window) = self.settings_window.get() {
            window.open();
        }
    }

    pub fn quit(&self) {
        if self.quitting.swap(true, Ordering::SeqCst) {
            return;
        }
        self.deactivate("quit");
        if let Some(window) = self.settings_window.get() {
            window.quit();
        }
    }

    /// The state for scripts, as `$XDG_RUNTIME_DIR/waypointer/state.json` and over D-Bus.
    pub fn state_json(&self) -> String {
        let styles: Vec<serde_json::Value> = self
            .styles()
            .iter()
            .map(|id| {
                let base = hands::base(id);
                let kind = if base == hands::LASER { "laser" } else if base == hands::PENCIL { "pencil" } else if base.starts_with("custom-") { "custom" } else { "hand" };
                serde_json::json!({ "id": id, "name": self.title(id), "type": kind })
            })
            .collect();
        let m = self.mode();
        serde_json::to_string_pretty(&serde_json::json!({
            "pid": std::process::id(),
            "active": m.active,
            "clickThrough": m.click_through,
            "style": self.style(),
            "soundOn": self.sound_on(),
            "styles": styles,
        }))
        .unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    Alt,
    Ctrl,
    Shift,
    Meta,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tap_shift(hub: &Hub) {
        hub.modifier(Modifier::Shift, true);
        hub.modifier(Modifier::Shift, false);
    }

    #[test]
    fn a_copy_has_its_own_colour_and_goes_again() {
        crate::settings::test_config();
        let hub = Hub::new(Settings::default());
        assert_eq!(hub.pinned(), hands::DEFAULT_PINNED, "the pencil, three gloves and the laser");
        assert_eq!(hub.title("glove~2"), format!("{} 2", hub.title("glove")));
        let copy = hub.duplicate("pencil").expect("a copy");
        assert_eq!(copy, "pencil~2");
        assert_eq!(hub.pinned()[1], "pencil~2", "next to the pencil");
        assert_ne!(hub.ink_of(&copy), hub.ink_of("pencil"), "in another colour");
        assert!(hub.tint_of(&copy).is_some(), "and painted in it");
        assert_eq!(hub.duplicate("glove~3").as_deref(), Some("glove~4"));
        hub.pick(&copy);
        assert_eq!(hub.kind(), hands::PENCIL, "a copy of the pencil writes");
        hub.delete_copies(|c| c == copy);
        assert!(!hub.is_style(&copy) && !hub.pinned().contains(&copy));
        assert_eq!(hub.style(), "pencil", "the pencil itself is back in use");
    }

    #[test]
    fn undo_goes_back_and_redo_forward_until_a_new_line() {
        crate::settings::test_config();
        let hub = Hub::new(Settings::default());
        hub.line_done(0, 1);
        hub.line_done(1, 2);
        hub.line_done(0, 3);
        hub.lines_gone(0, &[3]);
        assert_eq!(hub.take_undo(), Some((1, 2)), "the newest line still there");
        assert_eq!(hub.take_undo(), Some((0, 1)));
        assert_eq!(hub.take_undo(), None);
        assert_eq!(hub.take_redo(), Some((0, 1)), "back in the order it went");
        hub.line_done(0, 4);
        assert_eq!(hub.take_redo(), None, "a new line ends redo");
        hub.clear();
        assert_eq!(hub.take_undo(), None, "nothing to undo after clearing");
    }

    #[test]
    fn double_shift_and_the_ink_button_are_one_switch() {
        crate::settings::test_config();
        let hub = Hub::new(Settings { hint_shown: true, ..Settings::default() });
        hub.activate();
        assert!(!hub.mode().pass, "the hand taps and draws at first");

        hub.set_click_through(true);
        let m = hub.mode();
        assert!(m.click_through && m.pass && m.bar_only, "clicks go to the apps, the toolbar takes its own");
        tap_shift(&hub);
        tap_shift(&hub);
        assert!(!hub.mode().pass, "a double tap on Shift turns it off again");
        tap_shift(&hub);
        tap_shift(&hub);
        assert!(hub.mode().click_through && hub.mode().bar_only, "and on, with the toolbar still working");

        hub.modifier(Modifier::Alt, true);
        let m = hub.mode();
        assert!(m.pass && !m.bar_only, "holding Alt lets every click through");
        hub.modifier(Modifier::Alt, false);
        hub.set_click_through(false);
        assert!(!hub.mode().pass);
    }

    #[test]
    fn keys_pressed_while_drawing_only_shape_the_line() {
        crate::settings::test_config();
        let hub = Hub::new(Settings { hint_shown: true, ..Settings::default() });
        hub.activate();
        hub.set_drawing(true);
        hub.modifier(Modifier::Alt, true);
        assert_eq!(hub.mode().held, Held { alt: true, ..Held::default() });
        assert!(!hub.mode().pass, "Alt draws a box");
        hub.set_drawing(false);
        assert!(!hub.mode().pass, "and the next one too, while it stays down");
        hub.modifier(Modifier::Alt, false);
        hub.modifier(Modifier::Alt, true);
        assert!(hub.mode().pass, "pressed again, it clicks for real");
        hub.set_drawing(true);
        hub.set_drawing(false);
        assert!(!hub.mode().pass, "unless a line begins at the same moment");
        hub.modifier(Modifier::Alt, false);

        hub.set_drawing(true);
        tap_shift(&hub);
        tap_shift(&hub);
        assert!(!hub.mode().click_through, "Shift twice while drawing is no double tap");
        hub.set_drawing(false);
    }

    #[test]
    fn the_toolbars_pointers_have_shortcuts_while_it_is_on() {
        #[derive(Clone, Default)]
        struct Desktop(Arc<Mutex<usize>>);
        impl Services for Desktop {
            fn set_pointer_keys(&self, count: usize) {
                *self.0.lock().unwrap() = count;
            }
        }
        crate::settings::test_config();
        let hub = Hub::new(Settings { hint_shown: true, ..Settings::default() });
        let desktop = Desktop::default();
        hub.set_services(Box::new(desktop.clone()));
        let keys = || *desktop.0.lock().unwrap();
        hub.activate();
        assert_eq!(keys(), hands::DEFAULT_PINNED.len());
        hub.change(|s| s.pinned = vec!["robot".into(), "glove".into()]);
        assert_eq!(keys(), 2, "as many as there are pointers");
        hub.pick_pinned(1);
        assert_eq!(hub.style(), "glove");
        hub.pick_pinned(5);
        assert_eq!(hub.style(), "glove", "nothing at that place");
        hub.change(|s| s.pointer_shortcuts = false);
        assert_eq!(keys(), 0, "switched off");
        hub.change(|s| s.pointer_shortcuts = true);
        assert_eq!(keys(), 2);
        hub.deactivate("test");
        assert_eq!(keys(), 0, "other apps get them back");
    }

    /// Ctrl+Alt+H, the default shortcut: Alt, the key that lets clicks through, is held in it.
    fn press_shortcut(hub: &Hub) {
        hub.modifier(Modifier::Ctrl, true);
        hub.modifier(Modifier::Alt, true);
        hub.toggle();
        hub.modifier(Modifier::Alt, false);
        hub.modifier(Modifier::Ctrl, false);
    }

    #[test]
    fn turning_off_by_shortcut_tells_the_desktop() {
        #[derive(Clone, Default)]
        struct Desktop(Arc<Mutex<Vec<bool>>>);
        impl Services for Desktop {
            fn set_tracking(&self, on: bool) {
                self.0.lock().unwrap().push(on);
            }
            fn can_track(&self) -> bool {
                true
            }
        }
        crate::settings::test_config();
        let hub = Hub::new(Settings { hint_shown: true, interact_keeps_hand: true, ..Settings::default() });
        let desktop = Desktop::default();
        hub.set_services(Box::new(desktop.clone()));
        for _ in 0..2 {
            press_shortcut(&hub);
            assert_eq!(hub.mode(), Mode { active: true, ..Mode::default() });
            press_shortcut(&hub);
            assert_eq!(hub.mode(), Mode::default());
            assert_eq!(std::mem::take(&mut *desktop.0.lock().unwrap()), [true, false], "KWin stops following the cursor");
        }
    }
}
