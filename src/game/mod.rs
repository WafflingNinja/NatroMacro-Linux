//! Bee Swarm Simulator automation: the Rust port of natro_macro.ahk's core loop.

pub mod gather;
pub mod hive;
pub mod movement;
pub mod roblox;

use crate::ahk::{self, send::SendOp, Program, Value};
use crate::config::{Config, State};
use crate::platform::{self, keys::key_code, Button, Display, Input, Rect, Window};
use crate::vision::{self, Image, Search};
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Why the current action was abandoned.
#[derive(Debug, Clone, PartialEq)]
pub enum Abort {
    /// user pressed stop
    Stopped,
    /// Roblox window disappeared
    WindowLost,
    /// disconnected screen / game frozen: needs reconnect
    Disconnected,
    Frozen,
    /// gather loop ended early (bag full, time up, ...)
    GatherStop(String),
}

impl fmt::Display for Abort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Abort::Stopped => write!(f, "stopped"),
            Abort::WindowLost => write!(f, "Roblox window lost"),
            Abort::Disconnected => write!(f, "disconnected"),
            Abort::Frozen => write!(f, "game frozen"),
            Abort::GatherStop(r) => write!(f, "gather stopped: {r}"),
        }
    }
}
impl std::error::Error for Abort {}

pub fn abort_of(e: &anyhow::Error) -> Option<Abort> {
    e.chain().find_map(|c| c.downcast_ref::<Abort>()).cloned()
}

fn bail_abort<T>(a: Abort) -> Result<T> {
    Err(anyhow::Error::new(a))
}

#[derive(Default)]
pub struct Control {
    pub stop: AtomicBool,
    pub paused: AtomicBool,
}

/// What the gather monitor watches while a pattern runs.
pub struct GatherMon {
    pub start: Instant,
    pub limit: Duration,
    pub bag_percent: u32,
    pub last_slow: Instant,
    pub last_fast: Instant,
    pub inactive_honey: u32,
    pub last_micro: Option<Instant>,
}

pub struct Macro {
    pub cfg: Config,
    pub state: State,
    pub ctl: Arc<Control>,
    displays: Vec<Box<dyn Display>>,
    disp: usize,
    pub win: Option<Window>,
    pub rect: Rect,
    scale: f64,
    input: Option<Box<dyn Input>>,
    held: Vec<u16>,
    offset: Option<(u64, i32)>,
    pub hive_confirmed: bool,
    pub frozen_counter: u32,
    programs: HashMap<String, Rc<Program>>,
    pub gather_mon: Option<GatherMon>,
    bag_samples: std::collections::VecDeque<u32>,
    pub bag: u32,
    camera_lr: i32,
    camera_ud: i32,
    pub dry_run: bool,
    pub convert_after_gather: bool,
}

impl Macro {
    pub fn new(cfg: Config, ctl: Arc<Control>) -> Self {
        Macro {
            cfg,
            state: State::load(),
            ctl,
            displays: platform::displays(),
            disp: 0,
            win: None,
            rect: Rect::default(),
            scale: 1.0,
            input: None,
            held: Vec::new(),
            offset: None,
            hive_confirmed: false,
            frozen_counter: 0,
            programs: HashMap::new(),
            gather_mon: None,
            bag_samples: Default::default(),
            bag: 0,
            camera_lr: 0,
            camera_ud: 0,
            dry_run: false,
            convert_after_gather: false,
        }
    }

    pub fn status(&self, state: &str, detail: &str) {
        log::info!("[{state}] {detail}");
    }

    // ------------------------------------------------------------ window

    pub fn display_names(&self) -> Vec<String> {
        self.displays.iter().map(|d| d.name()).collect()
    }

    /// Every window on every backend, with its Roblox score.
    pub fn all_windows(&mut self) -> Vec<(String, Window, u32)> {
        let m = self.cfg.platform.window.clone();
        let mut out = Vec::new();
        for d in self.displays.iter_mut() {
            let name = d.name();
            if let Ok(ws) = d.list_windows() {
                for w in ws {
                    let s = m.score(&w);
                    out.push((name.clone(), w, s));
                }
            }
        }
        out
    }

    /// Find the Roblox client window on any backend. Returns true if found.
    pub fn find_roblox(&mut self) -> bool {
        let m = self.cfg.platform.window.clone();
        let mut best: Option<(u32, usize, Window)> = None;
        for (i, d) in self.displays.iter_mut().enumerate() {
            if let Ok(ws) = d.list_windows() {
                for w in ws {
                    let s = m.score(&w);
                    if s > 0 && best.as_ref().map_or(true, |b| s > b.0) {
                        best = Some((s, i, w));
                    }
                }
            }
        }
        let Some((_, i, w)) = best else {
            self.win = None;
            return false;
        };
        let changed = self.win.as_ref().map_or(true, |o| o.id != w.id);
        self.disp = i;
        self.win = Some(w);
        if changed {
            let w = self.win.clone().unwrap();
            log::info!(
                "attached to Roblox window '{}' (class '{}', pid {:?}) via {}",
                w.title,
                w.class,
                w.pid,
                self.displays[i].name()
            );
            self.offset = None;
            self.input = None;
            self.scale = self.displays[i].scale(&w);
        }
        self.refresh().is_ok()
    }

    /// Update the client rectangle; WindowLost if gone.
    pub fn refresh(&mut self) -> Result<()> {
        let Some(w) = self.win.clone() else { return bail_abort(Abort::WindowLost) };
        match self.displays[self.disp].client_rect(&w) {
            Ok(Some(r)) if r.w > 0 && r.h > 0 => {
                self.rect = r;
                Ok(())
            }
            _ => {
                self.win = None;
                bail_abort(Abort::WindowLost)
            }
        }
    }

    /// Client size in captured pixels.
    pub fn w(&self) -> i32 {
        (self.rect.w as f64 * self.scale).round() as i32
    }
    pub fn h(&self) -> i32 {
        (self.rect.h as f64 * self.scale).round() as i32
    }

    pub fn activate(&mut self) -> Result<()> {
        if let Some(w) = self.win.clone() {
            let _ = self.displays[self.disp].activate(&w);
        }
        Ok(())
    }

    pub fn capture(&mut self, x: i32, y: i32, w: i32, h: i32) -> Result<Image> {
        let Some(win) = self.win.clone() else { return bail_abort(Abort::WindowLost) };
        let r = Rect::new(x, y, w.max(1), h.max(1));
        match self.displays[self.disp].capture(&win, r) {
            Ok(i) => Ok(i),
            Err(e) => {
                if self.refresh().is_err() {
                    return bail_abort(Abort::WindowLost);
                }
                Err(e)
            }
        }
    }

    /// Capture + search for a named bitmap; position is relative to (x, y).
    pub fn find(&mut self, x: i32, y: i32, w: i32, h: i32, bitmap: &str, s: Search) -> Result<Option<(i32, i32)>> {
        let img = self.capture(x, y, w, h)?;
        Ok(vision::find(&img, vision::bm(bitmap), &s))
    }

    // ------------------------------------------------------------ input

    fn input(&mut self) -> Result<&mut Box<dyn Input>> {
        if self.input.is_none() {
            self.input = Some(self.make_input()?);
        }
        Ok(self.input.as_mut().unwrap())
    }

    fn make_input(&mut self) -> Result<Box<dyn Input>> {
        if self.dry_run {
            return Ok(Box::new(platform::input::NullInput));
        }
        let backend = self.displays.get(self.disp).map(|d| d.name()).unwrap_or_default();
        let want = self.cfg.platform.input.to_ascii_lowercase();
        let x_capable = backend == "x11" || backend == "xwayland";
        let try_xtest = want == "xtest" || (want == "auto" && x_capable);
        if try_xtest {
            match platform::x11::XTest::connect() {
                Ok(x) => {
                    log::info!("input: {}", x.name());
                    return Ok(Box::new(x));
                }
                Err(e) if want == "xtest" => return Err(e),
                Err(e) => log::warn!("XTest unavailable ({e:#}), trying uinput"),
            }
        }
        let bounds = self.displays[self.disp].desktop_bounds().unwrap_or(Rect::new(0, 0, 1920, 1080));
        match platform::input::Uinput::new(bounds) {
            Ok(u) => {
                log::info!("input: uinput ({}x{} pointer space)", bounds.w, bounds.h);
                Ok(Box::new(u))
            }
            Err(e) => {
                if want == "auto" && std::env::var_os("DISPLAY").is_some() {
                    log::warn!("uinput unavailable ({e:#}); falling back to XTest");
                    return Ok(Box::new(platform::x11::XTest::connect()?));
                }
                Err(e)
            }
        }
    }

    pub fn key(&mut self, code: u16, down: bool) -> Result<()> {
        if down {
            if !self.held.contains(&code) {
                self.held.push(code);
            }
        } else {
            self.held.retain(|&k| k != code);
        }
        self.input()?.key(code, down)
    }

    /// AHK Send syntax.
    pub fn send(&mut self, s: &str) -> Result<()> {
        self.send_with_delay(s, 0)
    }

    /// Send with a delay after every event (AHK SetKeyDelay + SendEvent).
    pub fn send_with_delay(&mut self, s: &str, delay: u64) -> Result<()> {
        let tap = self.cfg.platform.tap_ms;
        for op in ahk::send::parse_send(s)? {
            match op {
                SendOp::Down(k) => self.key(k, true)?,
                SendOp::Up(k) => self.key(k, false)?,
                SendOp::Tap(k, n) => {
                    for _ in 0..n {
                        self.key(k, true)?;
                        std::thread::sleep(Duration::from_millis(tap.max(delay)));
                        self.key(k, false)?;
                        std::thread::sleep(Duration::from_millis(tap.max(delay)));
                    }
                }
                SendOp::Click(args) => self.click_args(&args)?,
            }
            if delay > 0 {
                self.sleep(delay as f64)?;
            }
        }
        Ok(())
    }

    /// Key name from config (e.g. cfg.keys.forward) -> evdev code.
    pub fn code(name: &str) -> Result<u16> {
        key_code(name).ok_or_else(|| anyhow!("unknown key name '{name}'"))
    }

    pub fn tap(&mut self, name: &str, n: u32) -> Result<()> {
        self.send(&format!("{{{name} {n}}}"))
    }

    pub fn release_movement(&mut self) {
        let k = self.cfg.keys.clone();
        for name in [&k.forward, &k.back, &k.left, &k.right, &k.space, &k.e, &k.lshift] {
            if let Ok(c) = Self::code(name) {
                let _ = self.key(c, false);
            }
        }
        for c in std::mem::take(&mut self.held) {
            let _ = self.input().map(|i| i.key(c, false));
        }
        let _ = self.mouse_button(Button::Left, false);
    }

    /// Move the pointer to client-pixel coordinates.
    pub fn mouse_move(&mut self, cx: i32, cy: i32) -> Result<()> {
        let x = self.rect.x + (cx as f64 / self.scale).round() as i32;
        let y = self.rect.y + (cy as f64 / self.scale).round() as i32;
        self.input()?.move_to(x, y)
    }

    pub fn mouse_button(&mut self, b: Button, down: bool) -> Result<()> {
        if self.input.is_none() && !down {
            return Ok(());
        }
        self.input()?.button(b, down)
    }

    pub fn click(&mut self) -> Result<()> {
        self.mouse_button(Button::Left, true)?;
        std::thread::sleep(Duration::from_millis(30));
        self.mouse_button(Button::Left, false)
    }

    pub fn click_at(&mut self, cx: i32, cy: i32) -> Result<()> {
        self.mouse_move(cx, cy)?;
        std::thread::sleep(Duration::from_millis(30));
        self.click()
    }

    /// Park the pointer where upstream parks it (out of the way of UI).
    pub fn park_mouse(&mut self) -> Result<()> {
        let oy = self.offset_y();
        self.mouse_move(350, oy + 100)
    }

    /// AHK `Click` arguments: "", "Down", "Up", "x y", "x y 0" (move only), "Right".
    fn click_args(&mut self, args: &str) -> Result<()> {
        let parts: Vec<&str> = args.split([' ', ',']).filter(|s| !s.is_empty()).collect();
        let mut btn = Button::Left;
        let mut action: Option<bool> = None;
        let mut count = 1;
        let mut nums = Vec::new();
        for p in &parts {
            match p.to_ascii_lowercase().as_str() {
                "down" | "d" => action = Some(true),
                "up" | "u" => action = Some(false),
                "right" | "r" => btn = Button::Right,
                "middle" | "m" => btn = Button::Middle,
                "left" | "l" => btn = Button::Left,
                n => {
                    if let Ok(v) = n.parse::<f64>() {
                        nums.push(v)
                    }
                }
            }
        }
        if nums.len() >= 2 {
            // AHK scripts use screen coordinates
            let (x, y) = (nums[0] as i32, nums[1] as i32);
            self.input()?.move_to(x, y)?;
            if nums.len() >= 3 {
                count = nums[2] as i32;
            }
        } else if nums.len() == 1 {
            count = nums[0] as i32;
        }
        match action {
            Some(d) => self.mouse_button(btn, d)?,
            None => {
                for _ in 0..count {
                    self.mouse_button(btn, true)?;
                    std::thread::sleep(Duration::from_millis(30));
                    self.mouse_button(btn, false)?;
                }
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ timing

    /// Stop / pause handling. Pausing releases held keys and restores them after.
    pub fn check(&mut self) -> Result<()> {
        if self.ctl.stop.load(Ordering::Relaxed) {
            self.release_movement();
            return bail_abort(Abort::Stopped);
        }
        if self.ctl.paused.load(Ordering::Relaxed) {
            let held = self.held.clone();
            for &k in &held {
                let _ = self.input().map(|i| i.key(k, false));
            }
            self.status("Paused", "press F2 / `natro pause` to resume");
            while self.ctl.paused.load(Ordering::Relaxed) {
                if self.ctl.stop.load(Ordering::Relaxed) {
                    return bail_abort(Abort::Stopped);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            self.status("Resumed", "");
            self.activate()?;
            for &k in &held {
                self.input()?.key(k, true)?;
            }
            if let Some(m) = self.gather_mon.as_mut() {
                // paused time does not count towards the gather limit
                m.start = Instant::now() - (m.last_slow - m.start);
            }
        }
        self.poll()
    }

    /// Interruptible sleep.
    pub fn sleep(&mut self, ms: f64) -> Result<()> {
        let end = Instant::now() + Duration::from_secs_f64(ms.max(0.0) / 1000.0);
        loop {
            self.check()?;
            let now = Instant::now();
            if now >= end {
                return Ok(());
            }
            std::thread::sleep((end - now).min(Duration::from_millis(25)));
        }
    }

    // ------------------------------------------------------------ scripts

    pub fn program(&mut self, kind: &str, name: &str) -> Result<Rc<Program>> {
        let key = format!("{kind}/{}", name.to_ascii_lowercase());
        if let Some(p) = self.programs.get(&key) {
            return Ok(p.clone());
        }
        // user overrides first: ~/.config/natro-linux/{paths,patterns}/<name>.ahk
        let user = crate::config::config_dir().join(kind).join(format!("{name}.ahk"));
        let src = if user.exists() {
            std::fs::read_to_string(&user)?
        } else {
            let table = if kind == "patterns" { vision::PATTERNS } else { vision::PATHS };
            table
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, s)| s.to_string())
                .or_else(|| {
                    // case-insensitive user file lookup
                    std::fs::read_dir(crate::config::config_dir().join(kind)).ok()?.flatten().find_map(|e| {
                        let p = e.path();
                        let stem = p.file_stem()?.to_string_lossy().to_string();
                        stem.eq_ignore_ascii_case(name).then(|| std::fs::read_to_string(&p).ok()).flatten()
                    })
                })
                .ok_or_else(|| anyhow!("{kind} '{name}' not found"))?
        };
        let p = ahk::compile_named(name, &src)?;
        let unknown = ahk::unknown_calls(&p, &|n| HOST_FUNCS.contains(&n));
        if !unknown.is_empty() {
            anyhow::bail!("{kind} '{name}' calls unsupported function(s): {}", unknown.join(", "));
        }
        self.programs.insert(key, p.clone());
        Ok(p)
    }

    pub fn script_vars(&self) -> Vec<(&'static str, Value)> {
        let k = &self.cfg.keys;
        let s = |v: &str| Value::Str(v.to_string());
        vec![
            ("FwdKey", s(&k.forward)),
            ("LeftKey", s(&k.left)),
            ("BackKey", s(&k.back)),
            ("RightKey", s(&k.right)),
            ("RotLeft", s(&k.rot_left)),
            ("RotRight", s(&k.rot_right)),
            ("RotUp", s(&k.rot_up)),
            ("RotDown", s(&k.rot_down)),
            ("ZoomIn", s(&k.zoom_in)),
            ("ZoomOut", s(&k.zoom_out)),
            ("SC_E", s(&k.e)),
            ("SC_R", s(&k.r)),
            ("SC_L", s(&k.l)),
            ("SC_Esc", s(&k.esc)),
            ("SC_Enter", s(&k.enter)),
            ("SC_LShift", s(&k.lshift)),
            ("SC_Space", s(&k.space)),
            ("SC_1", s(&k.slot1)),
            ("TCFBKey", s(&k.forward)),
            ("AFCFBKey", s(&k.back)),
            ("TCLRKey", s(&k.left)),
            ("AFCLRKey", s(&k.right)),
            ("HiveSlot", Value::Int(self.cfg.settings.hive_slot as i64)),
            ("HiveBees", Value::Int(self.cfg.settings.hive_bees as i64)),
            ("MoveMethod", s(&self.cfg.settings.move_method)),
            ("KeyDelay", Value::Int(self.cfg.settings.key_delay as i64)),
            ("offsetY", Value::Int(self.offset.map(|o| o.1).unwrap_or(0) as i64)),
        ]
    }

    /// Run a path or pattern. Keys are always released afterwards and any
    /// camera rotation done through nm_CameraRotation is undone.
    pub fn run_program(&mut self, prog: &Program, extra: &[(&str, Value)]) -> Result<()> {
        let vars = self.script_vars();
        self.camera_lr = 0;
        self.camera_ud = 0;
        let r = {
            let mut host = ScriptHost { m: self };
            let mut it = ahk::Interp::new(&mut host);
            for (k, v) in vars.iter() {
                it.set(k, v.clone());
            }
            for (k, v) in extra {
                it.set(k, v.clone());
            }
            it.run(prog)
        };
        self.release_movement();
        if self.camera_lr != 0 || self.camera_ud != 0 {
            let (lr, ud) = (self.camera_lr, self.camera_ud);
            let k = self.cfg.keys.clone();
            let _ = self.tap(if lr > 0 { &k.rot_left } else { &k.rot_right }, (lr.abs() % 8) as u32);
            let _ = self.tap(if ud > 0 { &k.rot_up } else { &k.rot_down }, ud.unsigned_abs());
        }
        r
    }

    pub fn run_path(&mut self, name: &str) -> Result<()> {
        let p = self.program("paths", name)?;
        self.run_program(&p, &[])
    }
}

/// Functions the macro provides to scripts on top of the interpreter builtins.
pub const HOST_FUNCS: &[&str] = &["nm_gotoramp", "nm_gotocannon", "nm_reset", "click", "mousemove", "nm_camerarotation"];

/// Bridges the AHK interpreter to the macro.
struct ScriptHost<'a> {
    m: &'a mut Macro,
}

impl ahk::Host for ScriptHost<'_> {
    fn send(&mut self, keys: &str) -> Result<()> {
        self.m.send(keys)
    }
    fn walk(&mut self, tiles: f64, cap: f64) -> Result<()> {
        self.m.walk(tiles, cap)
    }
    fn sleep(&mut self, ms: f64) -> Result<()> {
        self.m.sleep(ms)
    }
    fn tick(&mut self) -> Result<()> {
        self.m.check()
    }
    fn call(&mut self, name: &str, args: &[Value]) -> Result<Option<Value>> {
        match name {
            "nm_gotoramp" => self.m.goto_ramp()?,
            "nm_gotocannon" => self.m.goto_cannon()?,
            "nm_reset" => self.m.reset(true, 2000.0, false)?,
            "click" => {
                let a: Vec<String> = args.iter().map(|v| v.s()).collect();
                self.m.click_args(&a.join(" "))?
            }
            "mousemove" => {
                let x = args.first().map(|v| v.f()).unwrap_or(0.0) as i32;
                let y = args.get(1).map(|v| v.f()).unwrap_or(0.0) as i32;
                self.m.input()?.move_to(x, y)?;
            }
            "nm_camerarotation" => {
                let dir = args.first().map(|v| v.s()).unwrap_or_default().to_ascii_lowercase();
                let n = args.get(1).map(|v| v.f()).unwrap_or(1.0) as i32;
                let k = self.m.cfg.keys.clone();
                let key = match dir.as_str() {
                    "left" => {
                        self.m.camera_lr -= n;
                        k.rot_left
                    }
                    "right" => {
                        self.m.camera_lr += n;
                        k.rot_right
                    }
                    "up" => {
                        self.m.camera_ud -= n;
                        k.rot_up
                    }
                    _ => {
                        self.m.camera_ud += n;
                        k.rot_down
                    }
                };
                self.m.tap(&key, n.max(0) as u32)?;
            }
            _ => return Ok(None),
        }
        Ok(Some(Value::default()))
    }
}

impl Macro {
    /// The macro main loop: auto-attach, then gather forever, recovering from
    /// disconnects, crashes and frozen games.
    pub fn run(&mut self) -> Result<()> {
        match self.run_inner() {
            Err(e) if abort_of(&e) == Some(Abort::Stopped) => {
                self.release_movement();
                self.status("Stopped", "");
                Ok(())
            }
            r => {
                self.release_movement();
                r
            }
        }
    }

    fn run_inner(&mut self) -> Result<()> {
        self.attach_or_launch()?;
        self.status("Startup", &format!("{} gather field(s), hive slot {}", self.cfg.gather.len(), self.cfg.settings.hive_slot));
        let mut errors = 0u32;
        loop {
            self.check()?;
            let r = self.go_gather();
            let Err(e) = r else {
                errors = 0;
                continue;
            };
            self.release_movement();
            self.gather_mon = None;
            self.hive_confirmed = false;
            match abort_of(&e) {
                Some(Abort::Stopped) => return Err(e),
                Some(Abort::WindowLost) | Some(Abort::Disconnected) => {
                    self.status("Disconnected", &e.to_string());
                    if !self.find_roblox() || abort_of(&e) == Some(Abort::Disconnected) {
                        self.reconnect()?;
                    }
                }
                Some(Abort::Frozen) => {
                    self.status("Detected", "game frozen - restarting Roblox");
                    self.close_roblox()?;
                    self.reconnect()?;
                }
                _ => {
                    errors += 1;
                    log::error!("{e:#}");
                    if errors >= 5 {
                        self.status("Recovering", "5 errors in a row - restarting Roblox");
                        errors = 0;
                        self.close_roblox()?;
                        self.reconnect()?;
                    } else {
                        self.sleep(2000.0)?;
                    }
                }
            }
        }
    }
}
