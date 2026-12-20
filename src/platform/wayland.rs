//! Native Wayland backends for wlroots-family compositors.
//! Window geometry comes from the compositor's IPC (Hyprland, Sway/i3-ipc),
//! pixels come from the wlr-screencopy-unstable-v1 protocol.

use super::{cmdline, Display, Rect, Window};
use crate::vision::Image;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::io::{Read, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::{zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1};

#[derive(Clone, Debug)]
pub struct Monitor {
    pub name: String,
    /// logical layout rect
    pub rect: Rect,
    pub scale: f64,
}

// ---------------------------------------------------------------- screencopy

#[derive(Default)]
struct Frame {
    format: Option<(WEnum<wl_shm::Format>, u32, u32, u32)>,
    buffer_done: bool,
    ready: bool,
    failed: bool,
    y_invert: bool,
}

struct ScState {
    outputs: Vec<(wl_output::WlOutput, String)>,
    frame: Frame,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for ScState {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_output::WlOutput, usize> for ScState {
    fn event(s: &mut Self, _: &wl_output::WlOutput, ev: wl_output::Event, idx: &usize, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = ev {
            if let Some(o) = s.outputs.get_mut(*idx) {
                o.1 = name;
            }
        }
    }
}

impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ()> for ScState {
    fn event(s: &mut Self, _: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ev: zwlr_screencopy_frame_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwlr_screencopy_frame_v1::Event as E;
        match ev {
            E::Buffer { format, width, height, stride } => {
                if s.frame.format.is_none() {
                    s.frame.format = Some((format, width, height, stride));
                }
            }
            E::BufferDone => s.frame.buffer_done = true,
            E::Flags { flags } => {
                if let WEnum::Value(f) = flags {
                    s.frame.y_invert = f.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
                }
            }
            E::Ready { .. } => s.frame.ready = true,
            E::Failed => s.frame.failed = true,
            _ => {}
        }
    }
}

delegate_noop!(ScState: ignore wl_shm::WlShm);
delegate_noop!(ScState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(ScState: ignore wl_buffer::WlBuffer);
delegate_noop!(ScState: ignore zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1);

pub struct ScreenCopy {
    queue: EventQueue<ScState>,
    state: ScState,
    shm: wl_shm::WlShm,
    manager: zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    manager_version: u32,
}

impl ScreenCopy {
    pub fn connect() -> Result<Self> {
        let conn = Connection::connect_to_env().context("connecting to Wayland display")?;
        let (globals, mut queue) = registry_queue_init::<ScState>(&conn)?;
        let qh = queue.handle();
        let mut state = ScState { outputs: Vec::new(), frame: Frame::default() };
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).context("wl_shm missing")?;
        let manager: zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1 = globals
            .bind(&qh, 1..=3, ())
            .context("compositor lacks wlr-screencopy (supported: Hyprland, Sway, river, Wayfire, labwc, niri...)")?;
        let manager_version = manager.version();
        let outs: Vec<(u32, u32)> = globals.contents().with_list(|l| {
            l.iter().filter(|g| g.interface == "wl_output").map(|g| (g.name, g.version)).collect()
        });
        for (i, (name, ver)) in outs.into_iter().enumerate() {
            let o = globals.registry().bind::<wl_output::WlOutput, _, _>(name, ver.min(4), &qh, i);
            state.outputs.push((o, String::new()));
        }
        queue.roundtrip(&mut state)?;
        Ok(ScreenCopy { queue, state, shm, manager, manager_version })
    }

    /// Capture `region` (logical coords relative to the output) of output `name`.
    pub fn capture(&mut self, output: &str, region: Rect) -> Result<Image> {
        let qh = self.queue.handle();
        let out = self
            .state
            .outputs
            .iter()
            .find(|(_, n)| n == output)
            .or_else(|| (self.state.outputs.len() == 1).then(|| &self.state.outputs[0]))
            .map(|(o, _)| o.clone())
            .ok_or_else(|| anyhow!("wayland output '{output}' not found"))?;
        self.state.frame = Frame::default();
        let frame = self.manager.capture_output_region(0, &out, region.x, region.y, region.w, region.h, &qh, ());
        // wait for the buffer description
        while self.state.frame.format.is_none() || (self.manager_version >= 3 && !self.state.frame.buffer_done) {
            if self.state.frame.failed {
                frame.destroy();
                bail!("screencopy failed");
            }
            self.queue.blocking_dispatch(&mut self.state)?;
        }
        let (format, w, h, stride) = self.state.frame.format.unwrap();
        let size = (stride * h) as usize;
        let fd = unsafe {
            let fd = libc::memfd_create(c"natro-screencopy".as_ptr(), libc::MFD_CLOEXEC);
            if fd < 0 {
                bail!("memfd_create failed");
            }
            if libc::ftruncate(fd, size as libc::off_t) != 0 {
                libc::close(fd);
                bail!("ftruncate failed");
            }
            OwnedFd::from_raw_fd(fd)
        };
        let file = std::fs::File::from(fd);
        let map = unsafe { memmap2::MmapMut::map_mut(&file)? };
        let pool = self.shm.create_pool(file.as_fd(), size as i32, &qh, ());
        let fmt = match format {
            WEnum::Value(f) => f,
            WEnum::Unknown(u) => bail!("unknown shm format {u}"),
        };
        let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, fmt, &qh, ());
        frame.copy(&buffer);
        while !self.state.frame.ready && !self.state.frame.failed {
            self.queue.blocking_dispatch(&mut self.state)?;
        }
        let failed = self.state.frame.failed;
        frame.destroy();
        buffer.destroy();
        pool.destroy();
        if failed {
            bail!("screencopy copy failed");
        }
        let bgr = match fmt {
            wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888 => true,
            wl_shm::Format::Abgr8888 | wl_shm::Format::Xbgr8888 => false,
            f => bail!("unsupported screencopy format {f:?}"),
        };
        let mut img = Image::new(w, h);
        for y in 0..h {
            let sy = if self.state.frame.y_invert { h - 1 - y } else { y };
            for x in 0..w {
                let o = (sy * stride + x * 4) as usize;
                let (r, g, b) = if bgr { (map[o + 2], map[o + 1], map[o]) } else { (map[o], map[o + 1], map[o + 2]) };
                img.px[(y * w + x) as usize] = u32::from_be_bytes([255, r, g, b]);
            }
        }
        Ok(img)
    }
}

/// Capture a client-pixel rect of a window placed at logical `win` on `mon`.
fn capture_window(sc: &mut ScreenCopy, mon: &Monitor, win: Rect, r: Rect) -> Result<Image> {
    let s = mon.scale.max(0.1);
    let lx = win.x - mon.rect.x + (r.x as f64 / s).floor() as i32;
    let ly = win.y - mon.rect.y + (r.y as f64 / s).floor() as i32;
    let lw = ((r.w as f64) / s).ceil() as i32;
    let lh = ((r.h as f64) / s).ceil() as i32;
    let img = sc.capture(&mon.name, Rect::new(lx, ly, lw.max(1), lh.max(1)))?;
    if img.w as i32 == r.w && img.h as i32 == r.h {
        return Ok(img);
    }
    // compositor rounding: normalise to the requested size
    let mut out = Image::solid(r.w.max(1) as u32, r.h.max(1) as u32, 0xFF000000);
    for y in 0..out.h.min(img.h) {
        for x in 0..out.w.min(img.w) {
            out.px[(y * out.w + x) as usize] = img.get(x, y);
        }
    }
    Ok(out)
}

fn monitor_for(mons: &[Monitor], r: Rect) -> Option<&Monitor> {
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
    mons.iter()
        .find(|m| cx >= m.rect.x && cx < m.rect.x + m.rect.w && cy >= m.rect.y && cy < m.rect.y + m.rect.h)
        .or_else(|| mons.first())
}

fn bounds(mons: &[Monitor]) -> Rect {
    let x1 = mons.iter().map(|m| m.rect.x).min().unwrap_or(0);
    let y1 = mons.iter().map(|m| m.rect.y).min().unwrap_or(0);
    let x2 = mons.iter().map(|m| m.rect.x + m.rect.w).max().unwrap_or(1920);
    let y2 = mons.iter().map(|m| m.rect.y + m.rect.h).max().unwrap_or(1080);
    Rect::new(x1, y1, x2 - x1, y2 - y1)
}

// ---------------------------------------------------------------- Hyprland

pub struct Hyprland {
    sock: std::path::PathBuf,
    sc: Option<ScreenCopy>,
}

impl Hyprland {
    pub fn connect() -> Result<Self> {
        let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").context("HYPRLAND_INSTANCE_SIGNATURE not set")?;
        let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
        let candidates = [format!("{rt}/hypr/{sig}/.socket.sock"), format!("/tmp/hypr/{sig}/.socket.sock")];
        let sock = candidates
            .iter()
            .map(std::path::PathBuf::from)
            .find(|p| p.exists())
            .ok_or_else(|| anyhow!("hyprland socket not found"))?;
        let mut h = Hyprland { sock, sc: None };
        h.request("j/version")?;
        Ok(h)
    }

    fn request(&self, cmd: &str) -> Result<String> {
        let mut s = UnixStream::connect(&self.sock)?;
        s.write_all(cmd.as_bytes())?;
        let mut out = String::new();
        s.read_to_string(&mut out)?;
        Ok(out)
    }

    fn json(&self, cmd: &str) -> Result<Value> {
        Ok(serde_json::from_str(&self.request(cmd)?)?)
    }

    fn monitors(&self) -> Result<Vec<Monitor>> {
        let v = self.json("j/monitors")?;
        let mut out = Vec::new();
        for m in v.as_array().into_iter().flatten() {
            let scale = m["scale"].as_f64().unwrap_or(1.0);
            let transform = m["transform"].as_i64().unwrap_or(0);
            let (mut pw, mut ph) = (m["width"].as_f64().unwrap_or(0.0), m["height"].as_f64().unwrap_or(0.0));
            if transform % 2 == 1 {
                std::mem::swap(&mut pw, &mut ph);
            }
            out.push(Monitor {
                name: m["name"].as_str().unwrap_or("").to_string(),
                rect: Rect::new(
                    m["x"].as_i64().unwrap_or(0) as i32,
                    m["y"].as_i64().unwrap_or(0) as i32,
                    (pw / scale).round() as i32,
                    (ph / scale).round() as i32,
                ),
                scale,
            });
        }
        Ok(out)
    }

    fn client(&self, w: &Window) -> Result<Option<Value>> {
        let v = self.json("j/clients")?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .find(|c| parse_addr(c["address"].as_str().unwrap_or("")) == w.id)
            .cloned())
    }
}

fn parse_addr(s: &str) -> u64 {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or(0)
}

fn hypr_rect(c: &Value) -> Rect {
    Rect::new(
        c["at"][0].as_i64().unwrap_or(0) as i32,
        c["at"][1].as_i64().unwrap_or(0) as i32,
        c["size"][0].as_i64().unwrap_or(0) as i32,
        c["size"][1].as_i64().unwrap_or(0) as i32,
    )
}

impl Display for Hyprland {
    fn name(&self) -> String {
        "hyprland".into()
    }

    fn list_windows(&mut self) -> Result<Vec<Window>> {
        let v = self.json("j/clients")?;
        let mut out = Vec::new();
        for c in v.as_array().into_iter().flatten() {
            if !c["mapped"].as_bool().unwrap_or(true) || c["hidden"].as_bool().unwrap_or(false) {
                continue;
            }
            let pid = c["pid"].as_i64().filter(|p| *p > 0).map(|p| p as u32);
            out.push(Window {
                id: parse_addr(c["address"].as_str().unwrap_or("")),
                title: c["title"].as_str().unwrap_or("").to_string(),
                class: c["class"].as_str().unwrap_or("").to_string(),
                cmdline: pid.map(cmdline).unwrap_or_default(),
                pid,
                backend: "hyprland",
            });
        }
        Ok(out)
    }

    fn client_rect(&mut self, w: &Window) -> Result<Option<Rect>> {
        Ok(self.client(w)?.map(|c| hypr_rect(&c)))
    }

    fn scale(&mut self, w: &Window) -> f64 {
        let Ok(Some(r)) = self.client_rect(w) else { return 1.0 };
        self.monitors().ok().and_then(|m| monitor_for(&m, r).map(|m| m.scale)).unwrap_or(1.0)
    }

    fn capture(&mut self, w: &Window, r: Rect) -> Result<Image> {
        let win = self.client_rect(w)?.ok_or_else(|| anyhow!("window gone"))?;
        let mons = self.monitors()?;
        let mon = monitor_for(&mons, win).ok_or_else(|| anyhow!("no monitor"))?.clone();
        if self.sc.is_none() {
            self.sc = Some(ScreenCopy::connect()?);
        }
        capture_window(self.sc.as_mut().unwrap(), &mon, win, r)
    }

    fn activate(&mut self, w: &Window) -> Result<()> {
        self.request(&format!("dispatch focuswindow address:0x{:x}", w.id))?;
        Ok(())
    }

    fn close(&mut self, w: &Window) -> Result<()> {
        self.request(&format!("dispatch closewindow address:0x{:x}", w.id))?;
        Ok(())
    }

    fn desktop_bounds(&mut self) -> Result<Rect> {
        Ok(bounds(&self.monitors()?))
    }
}

// ---------------------------------------------------------------- Sway / i3-ipc

pub struct Sway {
    sock: String,
    sc: Option<ScreenCopy>,
}

impl Sway {
    pub fn connect() -> Result<Self> {
        let sock = std::env::var("SWAYSOCK").context("SWAYSOCK not set")?;
        let s = Sway { sock, sc: None };
        s.ipc(7, "")?; // GET_VERSION
        Ok(s)
    }

    fn ipc(&self, ty: u32, payload: &str) -> Result<Value> {
        let mut s = UnixStream::connect(&self.sock)?;
        let mut msg = b"i3-ipc".to_vec();
        msg.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
        msg.extend_from_slice(&ty.to_ne_bytes());
        msg.extend_from_slice(payload.as_bytes());
        s.write_all(&msg)?;
        let mut hdr = [0u8; 14];
        s.read_exact(&mut hdr)?;
        let len = u32::from_ne_bytes(hdr[6..10].try_into().unwrap()) as usize;
        let mut body = vec![0u8; len];
        s.read_exact(&mut body)?;
        Ok(serde_json::from_slice(&body)?)
    }

    fn leaves(&self) -> Result<Vec<Value>> {
        fn walk(n: &Value, out: &mut Vec<Value>) {
            if n["pid"].as_i64().is_some() && (n["app_id"].is_string() || n["window_properties"].is_object()) {
                out.push(n.clone());
            }
            for k in ["nodes", "floating_nodes"] {
                for c in n[k].as_array().into_iter().flatten() {
                    walk(c, out);
                }
            }
        }
        let tree = self.ipc(4, "")?;
        let mut out = Vec::new();
        walk(&tree, &mut out);
        Ok(out)
    }

    fn monitors(&self) -> Result<Vec<Monitor>> {
        let v = self.ipc(3, "")?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter(|o| o["active"].as_bool().unwrap_or(true))
            .map(|o| Monitor {
                name: o["name"].as_str().unwrap_or("").to_string(),
                rect: rect_of(&o["rect"]),
                scale: o["scale"].as_f64().unwrap_or(1.0),
            })
            .collect())
    }
}

fn rect_of(v: &Value) -> Rect {
    Rect::new(
        v["x"].as_i64().unwrap_or(0) as i32,
        v["y"].as_i64().unwrap_or(0) as i32,
        v["width"].as_i64().unwrap_or(0) as i32,
        v["height"].as_i64().unwrap_or(0) as i32,
    )
}

impl Display for Sway {
    fn name(&self) -> String {
        "sway".into()
    }

    fn list_windows(&mut self) -> Result<Vec<Window>> {
        Ok(self
            .leaves()?
            .into_iter()
            .map(|n| {
                let pid = n["pid"].as_i64().filter(|p| *p > 0).map(|p| p as u32);
                let class = n["app_id"]
                    .as_str()
                    .or_else(|| n["window_properties"]["class"].as_str())
                    .unwrap_or("")
                    .to_string();
                Window {
                    id: n["id"].as_u64().unwrap_or(0),
                    title: n["name"].as_str().unwrap_or("").to_string(),
                    class,
                    cmdline: pid.map(cmdline).unwrap_or_default(),
                    pid,
                    backend: "sway",
                }
            })
            .collect())
    }

    fn client_rect(&mut self, w: &Window) -> Result<Option<Rect>> {
        Ok(self.leaves()?.into_iter().find(|n| n["id"].as_u64() == Some(w.id)).map(|n| {
            let r = rect_of(&n["rect"]);
            let wr = rect_of(&n["window_rect"]);
            if wr.w > 0 {
                Rect::new(r.x + wr.x, r.y + wr.y, wr.w, wr.h)
            } else {
                r
            }
        }))
    }

    fn scale(&mut self, w: &Window) -> f64 {
        let Ok(Some(r)) = self.client_rect(w) else { return 1.0 };
        self.monitors().ok().and_then(|m| monitor_for(&m, r).map(|m| m.scale)).unwrap_or(1.0)
    }

    fn capture(&mut self, w: &Window, r: Rect) -> Result<Image> {
        let win = self.client_rect(w)?.ok_or_else(|| anyhow!("window gone"))?;
        let mons = self.monitors()?;
        let mon = monitor_for(&mons, win).ok_or_else(|| anyhow!("no output"))?.clone();
        if self.sc.is_none() {
            self.sc = Some(ScreenCopy::connect()?);
        }
        capture_window(self.sc.as_mut().unwrap(), &mon, win, r)
    }

    fn activate(&mut self, w: &Window) -> Result<()> {
        self.ipc(0, &format!("[con_id={}] focus", w.id))?;
        Ok(())
    }

    fn close(&mut self, w: &Window) -> Result<()> {
        self.ipc(0, &format!("[con_id={}] kill", w.id))?;
        Ok(())
    }

    fn desktop_bounds(&mut self) -> Result<Rect> {
        Ok(bounds(&self.monitors()?))
    }
}
