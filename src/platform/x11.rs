//! X11 / XWayland backend (pure Rust via x11rb, no libX11 needed).

use super::{cmdline, Button, Display, Input, Rect, Window};
use crate::vision::Image;
use anyhow::{anyhow, bail, Context, Result};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    self, AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, ImageFormat,
    StackMode,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        _NET_CLIENT_LIST,
        _NET_ACTIVE_WINDOW,
        _NET_CLOSE_WINDOW,
        _NET_WM_NAME,
        _NET_WM_PID,
        UTF8_STRING,
        WM_STATE,
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
    }
}

pub struct X11 {
    conn: RustConnection,
    root: u32,
    atoms: Atoms,
    lsb_first: bool,
}

impl X11 {
    pub fn connect() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None).context("connecting to X server (is DISPLAY set?)")?;
        let root = conn.setup().roots[screen].root;
        let atoms = Atoms::new(&conn)?.reply()?;
        let lsb_first = conn.setup().image_byte_order == xproto::ImageOrder::LSB_FIRST;
        Ok(X11 { conn, root, atoms, lsb_first })
    }

    fn prop_string(&self, w: u32, prop: u32, ty: u32) -> Option<String> {
        let r = self.conn.get_property(false, w, prop, ty, 0, 1024).ok()?.reply().ok()?;
        if r.value.is_empty() {
            return None;
        }
        Some(String::from_utf8_lossy(&r.value).trim_end_matches('\0').to_string())
    }

    fn title(&self, w: u32) -> String {
        self.prop_string(w, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING)
            .or_else(|| self.prop_string(w, AtomEnum::WM_NAME.into(), AtomEnum::ANY.into()))
            .unwrap_or_default()
    }

    fn class(&self, w: u32) -> String {
        self.prop_string(w, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into())
            .map(|s| s.replace('\0', " "))
            .unwrap_or_default()
    }

    fn pid(&self, w: u32) -> Option<u32> {
        let r = self.conn.get_property(false, w, self.atoms._NET_WM_PID, AtomEnum::CARDINAL, 0, 1).ok()?.reply().ok()?;
        let v = r.value32()?.next();
        v
    }

    fn top_levels(&self) -> Result<Vec<u32>> {
        let r = self
            .conn
            .get_property(false, self.root, self.atoms._NET_CLIENT_LIST, AtomEnum::WINDOW, 0, 4096)?
            .reply()?;
        if let Some(v) = r.value32() {
            let v: Vec<u32> = v.collect();
            if !v.is_empty() {
                return Ok(v);
            }
        }
        // No EWMH window manager: walk the tree for windows with WM_STATE.
        let mut out = Vec::new();
        let mut stack = vec![self.root];
        while let Some(w) = stack.pop() {
            let tree = self.conn.query_tree(w)?.reply()?;
            for c in tree.children {
                let st = self.conn.get_property(false, c, self.atoms.WM_STATE, AtomEnum::ANY, 0, 1)?.reply()?;
                if st.value_len > 0 {
                    out.push(c);
                } else {
                    stack.push(c);
                }
            }
        }
        if out.is_empty() {
            // bare X server without a window manager (e.g. Xvfb/gamescope): top-level
            // children of the root that carry a WM_CLASS
            for c in self.conn.query_tree(self.root)?.reply()?.children {
                let cls = self.conn.get_property(false, c, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1)?.reply()?;
                if cls.value_len > 0 {
                    out.push(c);
                }
            }
        }
        Ok(out)
    }

    fn bits_per_pixel(&self, depth: u8) -> u8 {
        self.conn
            .setup()
            .pixmap_formats
            .iter()
            .find(|f| f.depth == depth)
            .map(|f| f.bits_per_pixel)
            .unwrap_or(32)
    }

    fn geometry(&self, w: u32) -> Result<(Rect, u8)> {
        let g = self.conn.get_geometry(w)?.reply()?;
        let t = self.conn.translate_coordinates(w, self.root, 0, 0)?.reply()?;
        Ok((Rect::new(t.dst_x as i32, t.dst_y as i32, g.width as i32, g.height as i32), g.depth))
    }

    fn get_image(&self, drawable: u32, r: Rect, depth: u8) -> Result<Image> {
        let reply = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, drawable, r.x as i16, r.y as i16, r.w as u16, r.h as u16, !0)?
            .reply()
            .map_err(|e| anyhow!("GetImage failed: {e:?}"))?;
        let bpp = self.bits_per_pixel(reply.depth.max(depth));
        if bpp != 32 {
            bail!("unsupported X11 pixel format: {bpp} bpp (need 24/32-bit TrueColor)");
        }
        let data = &reply.data;
        let stride = data.len() / r.h.max(1) as usize;
        let mut img = Image::new(r.w as u32, r.h as u32);
        for y in 0..r.h as usize {
            for x in 0..r.w as usize {
                let o = y * stride + x * 4;
                let px = if self.lsb_first {
                    u32::from_le_bytes([data[o], data[o + 1], data[o + 2], 0])
                } else {
                    u32::from_be_bytes([0, data[o + 1], data[o + 2], data[o + 3]])
                };
                img.px[y * r.w as usize + x] = 0xFF00_0000 | px;
            }
        }
        Ok(img)
    }
}

impl Display for X11 {
    fn name(&self) -> String {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            "xwayland".into()
        } else {
            "x11".into()
        }
    }

    fn list_windows(&mut self) -> Result<Vec<Window>> {
        let mut out = Vec::new();
        for w in self.top_levels()? {
            let attrs = match self.conn.get_window_attributes(w)?.reply() {
                Ok(a) => a,
                Err(_) => continue,
            };
            if attrs.map_state != xproto::MapState::VIEWABLE {
                continue;
            }
            let pid = self.pid(w);
            out.push(Window {
                id: w as u64,
                title: self.title(w),
                class: self.class(w),
                cmdline: pid.map(cmdline).unwrap_or_default(),
                pid,
                backend: "x11",
            });
        }
        Ok(out)
    }

    fn client_rect(&mut self, w: &Window) -> Result<Option<Rect>> {
        match self.geometry(w.id as u32) {
            Ok((r, _)) => Ok(Some(r)),
            Err(_) => Ok(None),
        }
    }

    fn capture(&mut self, w: &Window, r: Rect) -> Result<Image> {
        let (geo, depth) = self.geometry(w.id as u32)?;
        let c = r.clamp_to(geo.w, geo.h).ok_or_else(|| anyhow!("capture rect {r:?} outside window {geo:?}"))?;
        let img = match self.get_image(w.id as u32, c, depth) {
            Ok(i) => i,
            // some compositing setups refuse GetImage on the window; fall back to the root
            Err(_) => self.get_image(self.root, Rect::new(geo.x + c.x, geo.y + c.y, c.w, c.h), 24)?,
        };
        if c == r {
            return Ok(img);
        }
        // pad to requested size so callers' coordinates stay valid
        let mut full = Image::solid(r.w.max(1) as u32, r.h.max(1) as u32, 0xFF000000);
        for y in 0..img.h {
            for x in 0..img.w {
                let fx = (c.x - r.x) as u32 + x;
                let fy = (c.y - r.y) as u32 + y;
                if fx < full.w && fy < full.h {
                    full.px[(fy * full.w + fx) as usize] = img.get(x, y);
                }
            }
        }
        Ok(full)
    }

    fn activate(&mut self, w: &Window) -> Result<()> {
        let id = w.id as u32;
        let ev = ClientMessageEvent::new(32, id, self.atoms._NET_ACTIVE_WINDOW, [2, x11rb::CURRENT_TIME, 0, 0, 0]);
        self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            ev,
        )?;
        let _ = self.conn.configure_window(id, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
        let _ = self.conn.set_input_focus(xproto::InputFocus::PARENT, id, x11rb::CURRENT_TIME);
        self.conn.flush()?;
        Ok(())
    }

    fn close(&mut self, w: &Window) -> Result<()> {
        let id = w.id as u32;
        let ev = ClientMessageEvent::new(32, id, self.atoms._NET_CLOSE_WINDOW, [x11rb::CURRENT_TIME, 2, 0, 0, 0]);
        self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            ev,
        )?;
        let ev = ClientMessageEvent::new(
            32,
            id,
            self.atoms.WM_PROTOCOLS,
            [self.atoms.WM_DELETE_WINDOW, x11rb::CURRENT_TIME, 0, 0, 0],
        );
        self.conn.send_event(false, id, EventMask::NO_EVENT, ev)?;
        self.conn.flush()?;
        Ok(())
    }

    fn desktop_bounds(&mut self) -> Result<Rect> {
        let g = self.conn.get_geometry(self.root)?.reply()?;
        Ok(Rect::new(0, 0, g.width as i32, g.height as i32))
    }
}

/// XTest input: needs no permissions, reaches X11 and XWayland clients.
pub struct XTest {
    conn: RustConnection,
    root: u32,
}

impl XTest {
    pub fn connect() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None).context("connecting to X server for XTest")?;
        let root = conn.setup().roots[screen].root;
        conn.xtest_get_version(2, 2)?.reply().context("XTEST extension missing")?;
        Ok(XTest { conn, root })
    }

    fn fake(&mut self, ty: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        self.conn.xtest_fake_input(ty, detail, x11rb::CURRENT_TIME, self.root, x, y, 0)?;
        self.conn.flush()?;
        Ok(())
    }
}

impl Input for XTest {
    fn name(&self) -> String {
        "xtest".into()
    }
    fn key(&mut self, code: u16, down: bool) -> Result<()> {
        self.fake(if down { 2 } else { 3 }, (code + 8) as u8, 0, 0)
    }
    fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        self.fake(6, 0, x as i16, y as i16)
    }
    fn button(&mut self, b: Button, down: bool) -> Result<()> {
        let d = match b {
            Button::Left => 1,
            Button::Middle => 2,
            Button::Right => 3,
        };
        self.fake(if down { 4 } else { 5 }, d, 0, 0)
    }
    fn wheel(&mut self, clicks: i32) -> Result<()> {
        let d = if clicks > 0 { 4 } else { 5 };
        for _ in 0..clicks.abs() {
            self.fake(4, d, 0, 0)?;
            self.fake(5, d, 0, 0)?;
        }
        Ok(())
    }
}
