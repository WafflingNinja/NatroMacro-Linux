//! User configuration (~/.config/natro-linux/config.toml) and persistent state.

use crate::platform::WindowMatch;
use crate::vision::FIELD_DEFAULTS;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const FIELDS: &[&str] = &[
    "Sunflower", "Dandelion", "Mushroom", "Blue Flower", "Clover", "Strawberry", "Spider", "Bamboo", "Pineapple",
    "Stump", "Cactus", "Pumpkin", "Pine Tree", "Rose", "Mountain Top", "Pepper", "Coconut",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub settings: Settings,
    pub reconnect: Reconnect,
    /// Up to 3 gather fields, rotated like upstream's Field 1/2/3.
    pub gather: Vec<GatherSlot>,
    pub keys: Keys,
    pub platform: PlatformCfg,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            settings: Settings::default(),
            reconnect: Reconnect::default(),
            gather: vec![GatherSlot { field: "Sunflower".into(), ..Default::default() }],
            keys: Keys::default(),
            platform: PlatformCfg::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 1-6, counted from the hive closest to the cannon/ramp (same as upstream)
    pub hive_slot: u32,
    /// "ToSlot" (claim configured slot) or "Detect" (pick any free slot)
    pub claim_method: String,
    pub hive_bees: u32,
    /// exact in-game movespeed WITHOUT temporary buffs (Natro "Movespeed")
    pub move_speed: f64,
    /// movespeed correction: reads haste/bear/oil buffs from the screen while walking
    pub movespeed_correction: bool,
    /// "Cannon" or "Walk"
    pub move_method: String,
    /// None, Basic, Silver, Golden, Diamond, Supreme
    pub sprinkler: String,
    /// "Always", "Never", "Every" (convert_mins) or "Gather"
    pub convert_balloon: String,
    pub convert_mins: u64,
    pub disable_tool_use: bool,
    /// ms added to every key delay (upstream KeyDelay)
    pub key_delay: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hive_slot: 6,
            claim_method: "ToSlot".into(),
            hive_bees: 50,
            move_speed: 28.0,
            movespeed_correction: true,
            move_method: "Cannon".into(),
            sprinkler: "Supreme".into(),
            convert_balloon: "Gather".into(),
            convert_mins: 30,
            disable_tool_use: false,
            key_delay: 20,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Reconnect {
    /// private server link (privateServerLinkCode=... or share?code=... links)
    pub private_server: String,
    pub fallback_servers: Vec<String>,
    /// join a public server when every private link fails
    pub public_fallback: bool,
    /// launch Roblox automatically when it is not running
    pub auto_launch: bool,
    /// "auto" (Sober flatpak if installed, else xdg-open) or a command with {url}
    pub launcher: String,
    /// seconds to wait before reconnecting after a disconnect
    pub delay_secs: u64,
}

impl Default for Reconnect {
    fn default() -> Self {
        Reconnect {
            private_server: String::new(),
            fallback_servers: Vec::new(),
            public_fallback: true,
            auto_launch: true,
            launcher: "auto".into(),
            delay_secs: 0,
        }
    }
}

/// One gather field. Every `None` is taken from the field's upstream defaults.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GatherSlot {
    pub field: String,
    pub pattern: Option<String>,
    /// XS, S, M, L, XL
    pub size: Option<String>,
    /// pattern width / repetitions 1-9
    pub reps: Option<u32>,
    pub invert_fb: Option<bool>,
    pub invert_lr: Option<bool>,
    pub minutes: Option<f64>,
    /// stop when backpack reaches this percent
    pub bag_percent: Option<u32>,
    /// "Walk" or "Reset"
    pub return_to_hive: Option<String>,
    /// Center, Upper Left, Upper, Upper Right, Right, Lower Right, Lower, Lower Left, Left
    pub sprinkler_location: Option<String>,
    pub sprinkler_distance: Option<u32>,
    /// None, Left, Right
    pub rotate_camera: Option<String>,
    pub rotate_times: Option<u32>,
    pub drift_compensation: Option<bool>,
    pub shift_lock: Option<bool>,
}

/// Fully resolved gather settings for one trip.
#[derive(Clone, Debug)]
pub struct FieldPlan {
    pub field: String,
    pub pattern: String,
    pub size: String,
    pub reps: u32,
    pub invert_fb: bool,
    pub invert_lr: bool,
    pub minutes: f64,
    pub bag_percent: u32,
    pub return_to_hive: String,
    pub sprinkler_location: String,
    pub sprinkler_distance: u32,
    pub rotate_camera: String,
    pub rotate_times: u32,
    pub drift_compensation: bool,
    pub shift_lock: bool,
}

#[derive(Debug, Deserialize)]
struct FieldDefault {
    pattern: String,
    size: String,
    width: u32,
    camera: String,
    turns: u32,
    sprinkler: String,
    distance: u32,
    percent: u32,
    gathertime: f64,
    convert: String,
    drift: u8,
    shiftlock: u8,
    #[serde(rename = "invertFB")]
    invert_fb: u8,
    #[serde(rename = "invertLR")]
    invert_lr: u8,
}

pub fn canonical_field(name: &str) -> Option<&'static str> {
    let n = name.replace(['_', '-'], " ");
    FIELDS.iter().copied().find(|f| f.eq_ignore_ascii_case(n.trim()) || f.replace(' ', "").eq_ignore_ascii_case(&n.replace(' ', "")))
}

impl GatherSlot {
    pub fn resolve(&self) -> Result<FieldPlan> {
        let field = canonical_field(&self.field).with_context(|| format!("unknown field '{}'", self.field))?;
        let all: BTreeMap<String, FieldDefault> = toml::from_str(FIELD_DEFAULTS)?;
        let d = all.get(field).with_context(|| format!("no defaults for {field}"))?;
        Ok(FieldPlan {
            field: field.to_string(),
            pattern: self.pattern.clone().unwrap_or_else(|| d.pattern.clone()),
            size: self.size.clone().unwrap_or_else(|| d.size.clone()),
            reps: self.reps.unwrap_or(d.width).clamp(1, 9),
            invert_fb: self.invert_fb.unwrap_or(d.invert_fb != 0),
            invert_lr: self.invert_lr.unwrap_or(d.invert_lr != 0),
            minutes: self.minutes.unwrap_or(d.gathertime),
            bag_percent: self.bag_percent.unwrap_or(d.percent).clamp(1, 100),
            return_to_hive: self.return_to_hive.clone().unwrap_or_else(|| d.convert.clone()),
            sprinkler_location: self.sprinkler_location.clone().unwrap_or_else(|| d.sprinkler.clone()),
            sprinkler_distance: self.sprinkler_distance.unwrap_or(d.distance).clamp(1, 10),
            rotate_camera: self.rotate_camera.clone().unwrap_or_else(|| d.camera.clone()),
            rotate_times: self.rotate_times.unwrap_or(d.turns).clamp(1, 4),
            drift_compensation: self.drift_compensation.unwrap_or(d.drift != 0),
            shift_lock: self.shift_lock.unwrap_or(d.shiftlock != 0),
        })
    }
}

/// Key bindings as AHK key names / scancodes (defaults = upstream, US layout positions).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Keys {
    pub forward: String,
    pub left: String,
    pub back: String,
    pub right: String,
    pub rot_left: String,
    pub rot_right: String,
    pub rot_up: String,
    pub rot_down: String,
    pub zoom_in: String,
    pub zoom_out: String,
    pub e: String,
    pub r: String,
    pub l: String,
    pub esc: String,
    pub enter: String,
    pub lshift: String,
    pub space: String,
    pub slot1: String,
    /// hotbar key for a micro-converter, "none" to disable
    pub micro_converter: String,
}

impl Default for Keys {
    fn default() -> Self {
        let s = |x: &str| x.to_string();
        Keys {
            forward: s("sc011"),
            left: s("sc01e"),
            back: s("sc01f"),
            right: s("sc020"),
            rot_left: s("sc033"),
            rot_right: s("sc034"),
            rot_up: s("sc149"),
            rot_down: s("sc151"),
            zoom_in: s("sc017"),
            zoom_out: s("sc018"),
            e: s("sc012"),
            r: s("sc013"),
            l: s("sc026"),
            esc: s("sc001"),
            enter: s("sc01c"),
            lshift: s("sc02a"),
            space: s("sc039"),
            slot1: s("sc002"),
            micro_converter: s("none"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PlatformCfg {
    /// "auto", "xtest" or "uinput"
    pub input: String,
    /// global F1/F2/F3 hotkeys via /dev/input
    pub hotkeys: bool,
    /// ms between press and release of a tapped key
    pub tap_ms: u64,
    pub window: WindowMatch,
}

impl Default for PlatformCfg {
    fn default() -> Self {
        PlatformCfg { input: "auto".into(), hotkeys: true, tap_ms: 15, window: WindowMatch::default() }
    }
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("natro-linux")
}

pub fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("natro-linux")
}

pub fn default_path() -> PathBuf {
    config_dir().join("config.toml")
}

impl Config {
    pub fn load(path: Option<&PathBuf>) -> Result<Config> {
        let p = path.cloned().unwrap_or_else(default_path);
        if !p.exists() {
            if path.is_some() {
                bail!("config {} not found", p.display());
            }
            log::info!("no config at {} - using defaults (run `natro init` to create one)", p.display());
            return Ok(Config::default());
        }
        let s = std::fs::read_to_string(&p)?;
        let c: Config = toml::from_str(&s).with_context(|| format!("parsing {}", p.display()))?;
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> Result<()> {
        if !(1..=6).contains(&self.settings.hive_slot) {
            bail!("settings.hive_slot must be 1-6");
        }
        if self.settings.move_speed <= 0.0 {
            bail!("settings.move_speed must be positive");
        }
        if self.gather.is_empty() || self.gather.len() > 3 {
            bail!("configure 1 to 3 [[gather]] fields");
        }
        for g in &self.gather {
            g.resolve()?;
        }
        Ok(())
    }

    pub fn write_default(path: &PathBuf) -> Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut c = Config::default();
        c.gather = vec![GatherSlot {
            field: "Sunflower".into(),
            pattern: Some("Squares".into()),
            minutes: Some(20.0),
            ..Default::default()
        }];
        let body = toml::to_string_pretty(&c)?;
        let header = "# natro-linux configuration. Every [[gather]] key except `field` is optional:\n\
                      # missing values come from upstream Natro's per-field defaults.\n\
                      # Fields: Sunflower, Dandelion, Mushroom, Blue Flower, Clover, Strawberry, Spider,\n\
                      #   Bamboo, Pineapple, Stump, Cactus, Pumpkin, Pine Tree, Rose, Mountain Top, Pepper, Coconut\n\
                      # Patterns: run `natro list` (custom .ahk patterns go in ~/.config/natro-linux/patterns/)\n\n";
        std::fs::write(path, format!("{header}{body}"))?;
        Ok(())
    }
}

/// Small persistent state (timers that survive restarts).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub last_convert_balloon: u64,
    pub current_field: usize,
    pub total_disconnects: u64,
}

impl State {
    fn path() -> PathBuf {
        state_dir().join("state.toml")
    }
    pub fn load() -> State {
        std::fs::read_to_string(Self::path()).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn save(&self) {
        let p = Self::path();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(s) = toml::to_string(self) {
            let _ = std::fs::write(p, s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_resolve_for_every_field() {
        for f in FIELDS {
            let p = GatherSlot { field: f.to_string(), ..Default::default() }.resolve().unwrap();
            assert_eq!(p.field, *f);
            assert!(crate::vision::PATTERNS.iter().any(|(n, _)| n.eq_ignore_ascii_case(&p.pattern)), "{}", p.pattern);
        }
        assert_eq!(canonical_field("pine_tree"), Some("Pine Tree"));
        assert_eq!(canonical_field("PineTree"), Some("Pine Tree"));
        Config::default().validate().unwrap();
    }
    #[test]
    fn default_config_roundtrips() {
        let s = toml::to_string_pretty(&Config::default()).unwrap();
        let c: Config = toml::from_str(&s).unwrap();
        assert_eq!(c.settings.hive_slot, 6);
    }
}
