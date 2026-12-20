//! Linux platform layer: finding the Roblox window, screen capture and input
//! injection across X11, XWayland and wlroots-style Wayland compositors.

pub mod hotkeys;
pub mod input;
pub mod keys;
pub mod wayland;
pub mod x11;

use crate::vision::Image;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }
    /// Intersection with (0,0,w,h).
    pub fn clamp_to(&self, w: i32, h: i32) -> Option<Rect> {
        let x1 = self.x.max(0);
        let y1 = self.y.max(0);
        let x2 = (self.x + self.w).min(w);
        let y2 = (self.y + self.h).min(h);
        (x2 > x1 && y2 > y1).then(|| Rect::new(x1, y1, x2 - x1, y2 - y1))
    }
}

#[derive(Clone, Debug)]
pub struct Window {
    /// backend-specific id (X11 window id, Sway con_id, Hyprland address)
    pub id: u64,
    pub title: String,
    pub class: String,
    pub pid: Option<u32>,
    pub cmdline: String,
    #[allow(dead_code)]
    pub backend: &'static str,
}

/// Rules that decide which window is the Roblox client.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowMatch {
    /// exact window titles (case-insensitive)
    pub titles: Vec<String>,
    /// substrings of WM_CLASS / app_id (case-insensitive)
    pub classes: Vec<String>,
    /// substrings of the owning process command line (case-insensitive)
    pub processes: Vec<String>,
}

impl Default for WindowMatch {
    fn default() -> Self {
        WindowMatch {
            titles: vec!["Roblox".into(), "Sober".into()],
            classes: vec!["sober".into(), "robloxplayerbeta".into(), "org.vinegarhq.sober".into()],
            processes: vec!["sober".into(), "robloxplayerbeta.exe".into()],
        }
    }
}

impl WindowMatch {
    /// Score a window; 0 = not Roblox. Titles alone are weak (a browser tab can
    /// be called "Roblox"), so a title needs class or process agreement unless
    /// it is the only signal available.
    pub fn score(&self, w: &Window) -> u32 {
        let lc = |s: &str| s.to_ascii_lowercase();
        let title = self.titles.iter().any(|t| lc(t) == lc(&w.title));
        let class = self.classes.iter().any(|c| lc(&w.class).contains(&lc(c)));
        let cmd = lc(&w.cmdline);
        let process = !cmd.is_empty() && self.processes.iter().any(|p| cmd.contains(&lc(p)));
        // reject known launchers / browsers
        let bad = ["firefox", "chrom", "brave", "vinegar ", "bootstrapper", "studio"];
        if bad.iter().any(|b| cmd.contains(b) || lc(&w.class).contains(b)) {
            return 0;
        }
        match (title, class, process) {
            (true, true, true) => 4,
            (true, true, false) | (true, false, true) => 3,
            (false, true, true) => 2,
            (true, false, false) if w.cmdline.is_empty() && w.class.is_empty() => 1,
            _ => 0,
        }
    }
}

/// Window management + capture for one display server.
pub trait Display: Send {
    fn name(&self) -> String;
    fn list_windows(&mut self) -> Result<Vec<Window>>;
    /// Client area of the window in global (input) coordinates.
    fn client_rect(&mut self, w: &Window) -> Result<Option<Rect>>;
    /// Capture a region given in client-area pixel coordinates.
    fn capture(&mut self, w: &Window, r: Rect) -> Result<Image>;
    fn activate(&mut self, w: &Window) -> Result<()>;
    fn close(&mut self, w: &Window) -> Result<()>;
    /// Ratio between captured pixels and global coordinates (HiDPI), usually 1.0.
    fn scale(&mut self, _w: &Window) -> f64 {
        1.0
    }
    /// Whole-desktop bounds in global coordinates (for absolute pointer devices).
    fn desktop_bounds(&mut self) -> Result<Rect>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// Synthetic input.
pub trait Input: Send {
    fn name(&self) -> String;
    fn key(&mut self, code: u16, down: bool) -> Result<()>;
    fn move_to(&mut self, x: i32, y: i32) -> Result<()>;
    fn button(&mut self, b: Button, down: bool) -> Result<()>;
    #[allow(dead_code)]
    fn wheel(&mut self, clicks: i32) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Session {
    X11,
    Wayland { compositor: String },
}

pub fn session() -> Session {
    let wl = std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE").map(|s| s == "wayland").unwrap_or(false);
    if !wl {
        return Session::X11;
    }
    let compositor = if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        "hyprland".to_string()
    } else if std::env::var_os("SWAYSOCK").is_some() {
        "sway".to_string()
    } else {
        std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".into()).to_ascii_lowercase()
    };
    Session::Wayland { compositor }
}

/// Read /proc/<pid>/cmdline as a space separated string.
pub fn cmdline(pid: u32) -> String {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|b| {
            b.split(|&c| c == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).to_string())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

/// All processes whose command line contains one of `needles` (case-insensitive).
pub fn find_processes(needles: &[String]) -> Vec<(u32, String)> {
    let me = std::process::id();
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
            if pid == me {
                continue;
            }
            let cmd = cmdline(pid);
            let lc = cmd.to_ascii_lowercase();
            if lc.contains("natro") {
                continue;
            }
            if needles.iter().any(|n| lc.contains(&n.to_ascii_lowercase())) {
                out.push((pid, cmd));
            }
        }
    }
    out
}

/// Open every display backend that is available in this session, best first.
pub fn displays() -> Vec<Box<dyn Display>> {
    let mut v: Vec<Box<dyn Display>> = Vec::new();
    match session() {
        Session::Wayland { compositor } => {
            match compositor.as_str() {
                "hyprland" => match wayland::Hyprland::connect() {
                    Ok(d) => v.push(Box::new(d)),
                    Err(e) => log::debug!("hyprland backend: {e:#}"),
                },
                "sway" => match wayland::Sway::connect() {
                    Ok(d) => v.push(Box::new(d)),
                    Err(e) => log::debug!("sway backend: {e:#}"),
                },
                _ => {}
            }
            // XWayland windows (Wine Roblox, Sober forced to X11) via X11
            if std::env::var_os("DISPLAY").is_some() {
                match x11::X11::connect() {
                    Ok(d) => v.insert(0, Box::new(d)),
                    Err(e) => log::debug!("xwayland backend: {e:#}"),
                }
            }
        }
        Session::X11 => match x11::X11::connect() {
            Ok(d) => v.push(Box::new(d)),
            Err(e) => log::warn!("x11 backend: {e:#}"),
        },
    }
    v
}
