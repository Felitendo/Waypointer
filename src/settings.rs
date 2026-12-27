//! Everything the user can set, kept in ~/.config/waypointer/settings.json. Nobody ever has to
//! open that file: every setting is in the settings window. WP_CONFIG points it elsewhere.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::hands;

pub const TAP_SOUNDS: &[(&str, &str)] = &[
    ("thock", n!("Thock")), ("click", n!("Click")), ("tock", n!("Tock")), ("clack", n!("Clack")),
    ("typewriter", n!("Typewriter")), ("snap", n!("Snap")), ("wood", n!("Wood block")), ("pop", n!("Pop")),
    ("boop", n!("Boop")), ("blip", n!("Blip")), ("coin", n!("Coin")), ("pew", n!("Pew")),
    ("squeak", n!("Squeak")), ("quack", n!("Quack")), ("chirp", n!("Chirp")),
];

/// The ink colours to pick from, next to a pointer's own.
pub const INKS: &[(&str, &str, u32)] = &[
    ("red", n!("Red"), hands::RED),
    ("orange", n!("Orange"), 0xFF8A00),
    ("yellow", n!("Yellow"), 0xFFCC00),
    ("green", n!("Green"), 0x30C25A),
    ("blue", n!("Blue"), 0x0A84FF),
    ("purple", n!("Purple"), 0x8754F2),
    ("white", n!("White"), 0xFFFFFF),
    ("black", n!("Black"), 0x1D1D21),
];

/// How thick the pencil writes, times its usual line.
pub const WIDTHS: &[(f32, &str)] = &[(0.5, n!("Thin")), (1.0, n!("Medium")), (1.8, n!("Thick")), (3.0, n!("Very thick"))];

/// Drawings fade after this many seconds; 0 keeps them.
pub const FADES: &[(f64, &str)] = &[(1.0, n!("1 s")), (2.0, n!("2 s")), (3.0, n!("3 s")), (5.0, n!("5 s")), (10.0, n!("10 s")), (0.0, n!("Keep"))];

pub const SIZE_RANGE: (f32, f32) = (0.08, 0.20);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InteractKey {
    #[default]
    Alt,
    Ctrl,
    Off,
}

/// Where the stick comes up from, at the bottom of the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stick {
    Left,
    Middle,
    #[default]
    Right,
    /// No stick: just the hand, leaning as with `Right`.
    Off,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Which Waypointer wrote the file: see [`upgrade`].
    pub version: u64,
    pub pointer: String,
    pub size: f32,
    pub shadow: bool,
    pub stick: Stick,
    pub fade_seconds: f64,
    /// The same for what the pencil draws.
    pub pencil_fade_seconds: f64,
    /// How thick the pencil writes, one of [`WIDTHS`].
    pub pencil_width: f32,
    pub hand_sound: bool,
    pub pencil_sound: bool,
    pub laser_sound: bool,
    pub tap_sound: String,
    /// The tap sound's volume, 0 to 1.
    pub volume: f32,
    pub interact_key: InteractKey,
    pub interact_keeps_hand: bool,
    pub double_shift: bool,
    /// Ctrl+Alt+1 to 8 pick the pointers of the toolbar while the pointer is on.
    pub pointer_shortcuts: bool,
    /// A ring spreads where you click or start a line. Never with the pencil.
    pub ripples: bool,
    /// The colour each pointer draws in, where the user picked one: its id, then `0xRRGGBB`.
    pub inks: std::collections::BTreeMap<String, u32>,
    /// The copies of pointers, by id: `glove~2`.
    pub copies: Vec<String>,
    /// A language code, or "system".
    pub language: String,
    pub show_toolbar: bool,
    pub show_ink_button: bool,
    pub pinned: Vec<String>,
    /// Shown once each.
    pub welcome_shown: bool,
    pub hint_shown: bool,
    pub login_set_up: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: VERSION,
            pointer: hands::PENCIL.into(),
            size: crate::arm::DEFAULT_SIZE,
            shadow: true,
            stick: Stick::Right,
            fade_seconds: 3.0,
            pencil_fade_seconds: 0.0,
            pencil_width: 1.0,
            hand_sound: true,
            pencil_sound: false,
            laser_sound: false,
            tap_sound: "thock".into(),
            volume: 0.5,
            interact_key: InteractKey::Alt,
            interact_keeps_hand: false,
            double_shift: true,
            pointer_shortcuts: true,
            ripples: true,
            inks: hands::DEFAULT_INKS.iter().map(|(id, ink)| (id.to_string(), *ink)).collect(),
            copies: hands::DEFAULT_COPIES.iter().map(|s| s.to_string()).collect(),
            language: "system".into(),
            show_toolbar: true,
            show_ink_button: true,
            pinned: hands::DEFAULT_PINNED.iter().map(|s| s.to_string()).collect(),
            welcome_shown: false,
            hint_shown: false,
            login_set_up: false,
        }
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        if let Some(path) = std::env::var_os("WP_CONFIG") {
            return PathBuf::from(path);
        }
        dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("waypointer/settings.json")
    }

    pub fn load() -> Settings {
        let mut s = std::fs::read(Self::path()).ok().and_then(|bytes| Self::parse(&bytes)).unwrap_or_default();
        s.size = s.size.clamp(SIZE_RANGE.0, SIZE_RANGE.1);
        s.volume = s.volume.clamp(0.0, 1.0);
        if !TAP_SOUNDS.iter().any(|t| t.0 == s.tap_sound) {
            s.tap_sound = "thock".into();
        }
        s
    }

    fn parse(bytes: &[u8]) -> Option<Settings> {
        let mut file: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        upgrade(&mut file);
        serde_json::from_value(file).ok()
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if let Ok(bytes) = serde_json::to_vec_pretty(self)
            && std::fs::write(&tmp, bytes).is_ok()
        {
            let _ = std::fs::rename(tmp, path);
        }
    }

    /// Back to how it was at first. The one-time flags stay.
    pub fn reset(&mut self) {
        *self = Settings {
            language: self.language.clone(),
            welcome_shown: self.welcome_shown,
            hint_shown: self.hint_shown,
            login_set_up: self.login_set_up,
            ..Settings::default()
        };
    }

    /// After how many seconds a drawing fades, the pencil's or another pointer's; 0 keeps it.
    pub fn fade(&self, pencil: bool) -> f64 {
        if pencil { self.pencil_fade_seconds } else { self.fade_seconds }
    }
}

const VERSION: u64 = 2;

/// Brings a settings file from an older Waypointer up to date.
fn upgrade(file: &mut serde_json::Value) {
    let Some(file) = file.as_object_mut() else { return };
    let version = file.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    if version >= VERSION {
        return;
    }
    // 0.1 had one ink colour over those of all pointers. It stays with the pointer in use.
    let ink = file.remove("ink").and_then(|ink| INKS.iter().find(|i| ink == i.0));
    let pointer = file.get("pointer").and_then(|p| p.as_str()).map(str::to_string);
    if let (Some(ink), Some(pointer)) = (ink, pointer)
        && let Some(inks) = file.entry("inks").or_insert_with(|| serde_json::json!({})).as_object_mut()
    {
        inks.insert(pointer, ink.2.into());
    }
    // A toolbar the user never changed gets the one of now: the pencil and three gloves.
    let old = [serde_json::json!(["lavender", "glove", "coral", "plush", "robot", "laser"]), serde_json::json!(["pencil", "lavender", "glove", "coral", "plush", "robot", "laser"])];
    if file.get("pinned").is_none_or(|p| old.contains(p)) {
        file.remove("pinned");
        file.remove("copies");
        if let Some(inks) = file.entry("inks").or_insert_with(|| serde_json::json!({})).as_object_mut() {
            for (id, ink) in hands::DEFAULT_INKS {
                inks.entry(*id).or_insert((*ink).into());
            }
        }
    } else if version < 2 {
        // A toolbar of the user's own: no copies they didn't make, and the glove stays white.
        file.insert("copies".into(), serde_json::json!([]));
        file.entry("inks").or_insert_with(|| serde_json::json!({}));
    }
    file.insert("version".into(), VERSION.into());
}

pub fn autostart_file() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("autostart/de.felitendo.waypointer.desktop")
}

pub fn launch_at_login() -> bool {
    autostart_file().exists()
}

pub fn set_launch_at_login(on: bool) {
    let path = autostart_file();
    if !on {
        let _ = std::fs::remove_file(path);
        return;
    }
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "waypointer".into());
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(
        path,
        format!(
            "[Desktop Entry]\nType=Application\nName=Waypointer\nComment=A tiny hand on a stick that points at things on your screen\n\
             Exec={exe} --autostart\nIcon=de.felitendo.waypointer\nTerminal=false\nNoDisplay=true\n\
             X-GNOME-Autostart-enabled=true\nX-KDE-autostart-phase=2\n"
        ),
    );
}

/// Points the tests that save settings at a file of their own, never the user's.
#[cfg(test)]
pub fn test_config() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("waypointer-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: set once, before any test reads it; nothing else sets WP_CONFIG.
        unsafe { std::env::set_var("WP_CONFIG", dir.join("settings.json")) };
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_their_defaults() {
        let s: Settings = serde_json::from_str(r#"{"pointer": "robot", "size": 5.0}"#).unwrap();
        assert_eq!(s.pointer, "robot");
        assert!(s.shadow);
        assert_eq!(s.volume, 0.5, "half volume until the user picks one");
        assert_eq!(s.pinned.len(), hands::DEFAULT_PINNED.len());
    }

    #[test]
    fn reset_keeps_the_one_time_flags() {
        let mut s = Settings { pointer: "robot".into(), welcome_shown: true, ..Settings::default() };
        s.reset();
        assert_eq!(s.pointer, "pencil");
        assert!(s.welcome_shown);
    }

    #[test]
    fn a_file_from_0_1_keeps_its_ink_and_gets_the_pencil() {
        let old = r#"{"pointer": "glove", "ink": "red", "inks": {"lavender": 1, "glove": 2}, "pinned": ["lavender", "glove", "coral", "plush", "robot", "laser"]}"#;
        let s = Settings::parse(old.as_bytes()).unwrap();
        assert_eq!(s.pointer, "glove", "the pointer in use stays");
        assert_eq!(s.inks.get("glove"), Some(&hands::RED), "it drew red and still does");
        assert_eq!(s.inks.get("lavender"), Some(&1), "the others have their own");
        assert_eq!(s.pinned, hands::DEFAULT_PINNED);

        let mut s = Settings { pointer: "glove".into(), ..Settings::default() };
        s.pinned.remove(0);
        let again = Settings::parse(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(again, s, "a pencil taken out of the toolbar stays out");
        let own = Settings::parse(br#"{"pinned": ["robot"], "ink": "match"}"#).unwrap();
        assert_eq!(own.pinned, ["robot"], "a toolbar of the user's own stays");
        assert!(own.inks.is_empty());
        assert!(own.copies.is_empty());
    }

    #[test]
    fn a_file_from_0_1_1_gets_three_gloves() {
        let old = r#"{"version": 1, "pointer": "laser", "inks": {"lavender": 1}, "pinned": ["pencil", "lavender", "glove", "coral", "plush", "robot", "laser"]}"#;
        let s = Settings::parse(old.as_bytes()).unwrap();
        assert_eq!(s.pinned, hands::DEFAULT_PINNED, "a toolbar the user never changed");
        assert_eq!(s.copies, hands::DEFAULT_COPIES);
        assert_eq!(s.inks.get("glove~2"), Some(&hands::GREEN));
        assert_eq!(s.inks.get("lavender"), Some(&1), "picked colours stay");
        let own = Settings::parse(br#"{"version": 1, "pinned": ["robot", "laser"]}"#).unwrap();
        assert_eq!(own.pinned, ["robot", "laser"]);
        assert!(own.copies.is_empty() && own.inks.is_empty(), "nothing the user didn't make");
    }
}
