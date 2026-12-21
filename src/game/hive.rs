//! Hive logic: UI offset, reset, hive confirmation/claiming, converting,
//! backpack and honey detection (ports of nm_Reset, nm_convert, background.ahk).

use super::{Abort, Macro};
use crate::vision::{self, bm, bm_group, Search};
use anyhow::Result;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Backpack bar colour at (w/2+62, offset+6) -> percent (nm_backpackPercent).
pub fn backpack_percent(c: u32) -> u32 {
    let r = c & 0xFF0000;
    let gb = c & 0x00FFFF;
    let between = |hi: u32, lo: u32| gb <= hi && gb > lo;
    if r <= 0x690000 {
        if r <= 0x4B0000 {
            if r <= 0x420000 {
                if r <= 0x410000 && gb <= 0x00FF80 && gb > 0x00FF86 {
                    0
                } else if r > 0x410000 && between(0x00FF80, 0x00FC85) {
                    5
                } else {
                    0
                }
            } else if r <= 0x470000 {
                if r <= 0x440000 && between(0x00FE85, 0x00F984) {
                    10
                } else if r > 0x440000 && between(0x00FB84, 0x00F582) {
                    15
                } else {
                    0
                }
            } else if between(0x00F782, 0x00F080) {
                20
            } else {
                0
            }
        } else if r <= 0x5B0000 {
            if r <= 0x4F0000 && between(0x00F280, 0x00EA7D) {
                25
            } else if r <= 0x550000 && between(0x00EC7D, 0x00E37A) {
                30
            } else if r > 0x550000 && between(0x00E57A, 0x00DA76) {
                35
            } else {
                0
            }
        } else if r <= 0x620000 && between(0x00DC76, 0x00D072) {
            40
        } else if r > 0x620000 && between(0x00D272, 0x00C66D) {
            45
        } else {
            0
        }
    } else if r <= 0x9C0000 {
        if r <= 0x850000 {
            if r <= 0x7B0000 {
                if r <= 0x720000 && between(0x00C86D, 0x00BA68) {
                    50
                } else if r > 0x720000 && between(0x00BC68, 0x00AD62) {
                    55
                } else {
                    0
                }
            } else if between(0x00AF62, 0x009E5C) {
                60
            } else {
                0
            }
        } else if r <= 0x900000 && between(0x00A05C, 0x008F55) {
            65
        } else if r > 0x900000 && between(0x009155, 0x007E4E) {
            70
        } else {
            0
        }
    } else if r <= 0xC40000 {
        if r <= 0xA90000 && between(0x00804E, 0x006C46) {
            75
        } else if r <= 0xB60000 && between(0x006E46, 0x005A3F) {
            80
        } else if r > 0xB60000 && between(0x005D3F, 0x004637) {
            85
        } else {
            0
        }
    } else if r <= 0xD30000 && between(0x004A37, 0x00322E) {
        90
    } else if c == 0xF70017 || (r >= 0xE00000 && between(0x002427, 0x001000)) {
        100
    } else if gb <= 0x00342E {
        95
    } else {
        0
    }
}

impl Macro {
    /// Y offset of the BSS top UI inside the client area (GetYOffset).
    pub fn offset_y(&mut self) -> i32 {
        let id = self.win.as_ref().map(|w| w.id).unwrap_or(0);
        if let Some((wid, o)) = self.offset {
            if wid == id {
                return o;
            }
        }
        let w = self.w();
        for _ in 0..20 {
            let Ok(img) = self.capture(w / 2, 0, 60, 100) else { break };
            if let Some((x, y)) = vision::find(&img, bm("toppollen"), &Search::var(20)) {
                let filled = vision::find(&img, bm("toppollenfill"), &Search::var(20).area(x, y, x + 41, y + 10));
                if filled.is_none() {
                    let o = y - 14;
                    self.offset = Some((id, o));
                    log::debug!("UI offset y = {o}");
                    return o;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        0
    }

    pub fn forget_offset(&mut self) {
        self.offset = None;
    }

    /// Sample the backpack bar (1 Hz) and keep a 6-sample rolling mean.
    pub fn sample_backpack(&mut self) -> Result<u32> {
        let (w, oy) = (self.w(), self.offset_y());
        let img = self.capture(w / 2 + 62, oy + 6, 1, 1)?;
        let p = backpack_percent(img.rgb(0, 0));
        if self.bag_samples.len() == 6 {
            self.bag_samples.pop_back();
        }
        self.bag_samples.push_front(p);
        self.bag = (self.bag_samples.iter().sum::<u32>() as f64 / self.bag_samples.len() as f64).round() as u32;
        Ok(self.bag)
    }

    /// Honey is being produced: the honey counter flashes yellow (nm_activeHoney).
    pub fn active_honey(&mut self) -> Result<bool> {
        let (w, oy) = (self.w(), self.offset_y());
        let img = self.capture(w / 2 - 90, oy, 70, 34)?;
        if vision::pixel_search(&img, 0xFFE280, 20).is_some() {
            self.frozen_counter = 0;
            return Ok(true);
        }
        if self.cfg.settings.hive_bees < 25 {
            let img = self.capture(w / 2 + 210, oy, 70, 34)?;
            return Ok(vision::pixel_search(&img, 0xFFFFFF, 20).is_some());
        }
        Ok(false)
    }

    /// Health bar shows the "dead" grey (nm_HealthBar).
    fn health_bar_dead(&mut self) -> Result<bool> {
        let w = self.w();
        let img = self.capture(w - 100, 24, 50, 20)?;
        let c = img.rgb(25, 12);
        let ch = |s: u32| (c >> s) & 0xFF;
        Ok([16, 8, 0].iter().all(|&s| (0x4D..=0x83).contains(&ch(s))))
    }

    fn at_hive(&mut self) -> Result<bool> {
        self.activate()?;
        let (w, oy) = (self.w(), self.offset_y());
        if self.find(w / 2 - 150, oy + 40, 350, 60, "colhey", Search::var(5))?.is_some() {
            return Ok(true);
        }
        // with pollen in the bag BSS shows "E Make Honey" instead of the colhey banner
        self.confirm_at_hive()
    }

    /// "Make Honey" / "Collect Pollen" prompt visible (nm_ConfirmAtHive).
    pub fn confirm_at_hive(&mut self) -> Result<bool> {
        let (w, oy) = (self.w(), self.offset_y());
        let img = self.capture(w / 2 - 200, oy, 400, 125)?;
        let s = Search::var(2).dir(2);
        Ok(vision::find(&img, bm("makehoney"), &s).is_some() || vision::find(&img, bm("collectpollen"), &s).is_some())
    }

    fn press_e(&mut self) -> Result<()> {
        let e = self.cfg.keys.e.clone();
        self.send(&format!("{{{e} down}}"))?;
        self.sleep(100.0)?;
        self.send(&format!("{{{e} up}}"))
    }

    /// Count matches of any bitmap in `group`; true when one reaches `need`.
    fn group_hits(&mut self, x: i32, y: i32, w: i32, h: i32, group: &str, var: u8, need: usize) -> Result<bool> {
        let img = self.capture(x, y, w, h)?;
        let mut best = 0;
        for k in bm_group(group) {
            let n = vision::image_search(&img, k, &Search::var(var).instances(need)).len();
            if n >= need {
                log::debug!("{group}: {n}/{need} hits");
                return Ok(true);
            }
            best = best.max(n);
        }
        log::debug!("{group}: best {best}/{need} hits");
        if let Some(dir) = std::env::var_os("NATRO_DUMP") {
            // debugging aid: keep what the detector saw when it failed
            let p = std::path::Path::new(&dir).join(format!("{group}-{}.png", now_unix()));
            let _ = img.to_png().map(|b| std::fs::write(p, b));
        }
        Ok(false)
    }

    fn detect_spawn(&mut self) -> Result<bool> {
        let k = self.cfg.keys.clone();
        self.activate()?;
        self.tap(&k.rot_down, 11)?;
        self.tap(&k.rot_up, 5)?;
        for _ in 0..5 {
            self.tap(&k.zoom_in, 1)?;
            self.sleep(50.0)?;
        }
        let (w, h) = (self.w(), self.h());
        let need = (w as usize * w as usize / 3200).max(1);
        let mut found = false;
        for _ in 0..4 {
            self.sleep(250.0)?;
            if self.group_hits(0, 0, w, h / 4, "spawn", 5, need)? {
                found = true;
                break;
            }
            self.tap(&k.rot_right, 4)?;
        }
        self.tap(&k.rot_up, 2)?;
        for _ in 0..5 {
            self.tap(&k.zoom_out, 1)?;
            self.sleep(50.0)?;
        }
        Ok(found)
    }

    /// Which way the camera looks at our hive, as the number of RotRight taps that turn it to
    /// face the hive (the pose every path starts from). The upstream bitmaps match the shadowed
    /// floor seen when facing away (turn 4). On a hive whose floor is covered by stickers they
    /// rarely match, but the lit floor in front of the hive does show when the camera already
    /// faces the hive (turn 0); facing away shows grass and paths, which never pass that test.
    fn hive_view(&mut self, need: usize) -> Result<Option<u32>> {
        let (w, h) = (self.w(), self.h());
        if self.group_hits(0, 3 * h / 4, w, h / 4, "hive", 4, need)? {
            return Ok(Some(4));
        }
        let f = hive_floor_fraction(&self.capture(0, 3 * h / 4, w, h / 4)?);
        log::debug!("hive: floor colour {:.2}", f);
        if let Some(dir) = std::env::var_os("NATRO_DUMP") {
            let p = std::path::Path::new(&dir).join(format!("view-{}-{:.2}.png", now_unix(), f));
            let _ = self.capture(0, 0, w, h).and_then(|i| i.to_png()).map(|b| std::fs::write(p, b));
        }
        Ok((f >= HIVE_FLOOR_MIN).then_some(0))
    }

    /// Rotate until the hive is in view behind the player (nm_SetHiveCameraDirection).
    fn set_hive_camera_direction(&mut self, rotations: u32) -> Result<bool> {
        let k = self.cfg.keys.clone();
        let w = self.w();
        let need = (w as usize * w as usize / 3200).max(1);
        let max = 8 / rotations * 2;
        let mut hivedown = false;
        for i in 1..=max {
            self.sleep(250.0 + self.cfg.settings.key_delay as f64)?;
            if let Some(turn) = self.hive_view(need)? {
                self.hive_confirmed = true;
                if turn > 0 {
                    self.tap(&k.rot_right, turn)?;
                }
                if hivedown {
                    self.tap(&k.rot_up, 1)?;
                }
                self.tap(&k.zoom_out, 5)?;
                return Ok(true);
            }
            self.tap(&k.rot_right, rotations)?;
            if max / 2 == i {
                hivedown = !hivedown;
                self.tap(if hivedown { &k.rot_down } else { &k.rot_up }, 1)?;
            }
        }
        Ok(false)
    }

    /// Clear dialogs / prompts that block a reset (subset of nm_Reset's checks).
    fn clear_screen(&mut self) -> Result<()> {
        let (w, h, oy) = (self.w(), self.h(), self.offset_y());
        // performance stats overlay on -> toggle off (Ctrl+F7)
        let img = self.capture(0, oy + 36, w, 24)?;
        if let Some((x, y)) = vision::find(&img, bm("perfmem"), &Search::var(2).dir(5)) {
            let white = |img: &vision::Image, x: i32, y: i32| {
                vision::find(img, bm("perfwhitefill"), &Search::var(2).area(x, y, x + 17, y + 7)).is_some()
            };
            if !white(&img, x, y) {
                if let Some((x, y)) = vision::find(&img, bm("perfcpu"), &Search::var(2).area(x + 17, y, 0, y + 7)) {
                    if !white(&img, x, y) {
                        if let Some((x, y)) = vision::find(&img, bm("perfgpu"), &Search::var(2).area(x + 17, y, 0, y + 7)) {
                            if !white(&img, x, y) {
                                self.send("^{F7}")?;
                            }
                        }
                    }
                }
            }
        }
        // NPC dialog: click through
        for _ in 0..500 {
            let img = self.capture(w / 2 - 50, 2 * h / 3, 100, h / 3)?;
            let Some((_, y)) = vision::find(&img, bm("dialog"), &Search::var(10).dir(3)) else { break };
            self.click_at(w / 2, 2 * h / 3 + y - 15)?;
            self.sleep(150.0)?;
        }
        self.park_mouse()?;
        // yes/no prompt -> No
        let img = self.capture(w / 2 - 250, h / 2 - 52, 500, 150)?;
        if let Some((x, y)) = vision::find(&img, bm("no"), &Search::var(2).dir(3)) {
            self.click_at(w / 2 - 250 + x, h / 2 - 52 + y)?;
            self.park_mouse()?;
        }
        Ok(())
    }

    /// Reset the character and make sure we stand at our hive (nm_Reset).
    pub fn reset(&mut self, convert: bool, min_wait_ms: f64, force: bool) -> Result<()> {
        if self.frozen_counter >= 3 {
            self.status("Detected", "Roblox game frozen, restarting");
            self.frozen_counter = 0;
            return Err(anyhow::Error::new(Abort::Frozen));
        }
        self.disconnect_check()?;
        if force {
            self.hive_confirmed = false;
        }
        let reset_start = Instant::now();
        let mut attempt = 0u32;
        while !self.hive_confirmed {
            attempt += 1;
            if attempt % 10 == 0 {
                self.status("Closing", "and re-opening Roblox (reset keeps failing)");
                return Err(anyhow::Error::new(Abort::Frozen));
            }
            self.disconnect_check()?;
            self.activate()?;
            self.forget_offset();
            self.clear_screen()?;
            self.status("Resetting", &format!("Character {attempt}"));
            self.park_mouse()?;
            let k = self.cfg.keys.clone();
            let delay = 250 + self.cfg.settings.key_delay;
            self.send_with_delay(&format!("{{{}}}{{{}}}{{{}}}", k.esc, k.r, k.enter), delay)?;
            // wait for death then respawn
            let w = self.w();
            let mut n = 0;
            for _ in 0..80 {
                if n >= 2 {
                    break;
                }
                self.sleep(100.0)?;
                let img = self.capture(0, 0, w, 50)?;
                let empty = vision::find(&img, bm("emptyhealth"), &Search::var(10)).is_some() || self.health_bar_dead()?;
                if empty == (n == 0) {
                    n += 1;
                }
            }
            self.sleep(2000.0 + 1000.0 * attempt as f64)?;
            // the hive prompt can appear a moment after the respawn
            let mut home = false;
            for _ in 0..15 {
                if self.at_hive()? {
                    home = true;
                    break;
                }
                self.sleep(200.0)?;
            }
            log::debug!("reset: hive prompt {}", if home { "seen" } else { "not seen" });
            if !home && self.detect_spawn()? {
                self.sleep(500.0)?;
                self.park_mouse()?;
                let zo = self.cfg.keys.zoom_out.clone();
                self.tap(&zo, 8)?;
                let slot = self.cfg.settings.hive_slot;
                self.spawn_move_to(slot)?;
                self.sleep(500.0)?;
                if self.at_hive()? {
                    self.hive_confirmed = true;
                }
            } else {
                self.set_hive_camera_direction(4)?;
            }
        }
        if convert {
            self.convert()?;
        }
        let waited = reset_start.elapsed().as_secs_f64() * 1000.0;
        if waited < min_wait_ms {
            self.sleep(min_wait_ms - waited)?;
        }
        Ok(())
    }

    /// After walking back from a field: slide left onto the hive pad (nm_findHiveSlot).
    pub fn find_hive_slot(&mut self) -> Result<bool> {
        self.park_mouse()?;
        if self.confirm_at_hive()? {
            self.hive_confirmed = true;
        } else {
            let left = self.cfg.keys.left.clone();
            self.send(&format!("{{{left} down}}"))?;
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(15) {
                if self.confirm_at_hive()? {
                    self.hive_confirmed = true;
                    break;
                }
                if let Err(e) = self.check() {
                    self.send(&format!("{{{left} up}}"))?;
                    return Err(e);
                }
            }
            self.send(&format!("{{{left} up}}"))?;
        }
        if self.hive_confirmed {
            let right = self.cfg.keys.right.clone();
            for i in 0..10 {
                if i == 9 {
                    self.hive_confirmed = false;
                    break;
                }
                self.sleep(500.0)?;
                if self.confirm_at_hive()? {
                    self.convert()?;
                    break;
                }
                self.walk_keys(1.5, &right, None)?;
            }
        }
        Ok(self.hive_confirmed)
    }

    /// Convert pollen at the hive, then the balloon if due (nm_convert).
    pub fn convert(&mut self) -> Result<()> {
        if !self.hive_confirmed {
            return Ok(());
        }
        let (w, h, oy) = (self.w(), self.h(), self.offset_y());
        let img = self.capture(w / 2 - 200, oy + 36, 400, 120)?;
        if vision::find(&img, bm("e_button"), &Search::var(2).dir(6)).is_none() {
            return Ok(());
        }
        if vision::find(&img, bm("makehoney"), &Search::var(2).dir(2)).is_some() {
            self.press_e()?;
        }
        let start = Instant::now();
        let mut inactive = 0;
        let mut balloon_done = false;
        self.sample_backpack()?;
        if self.bag > 0 {
            self.status("Converting", "Backpack");
            while start.elapsed() < Duration::from_secs(300) && self.bag > 0 {
                self.sleep(1000.0)?;
                self.sample_backpack()?;
                if self.disconnect_check()? {
                    return Ok(());
                }
                inactive = if self.active_honey()? { 0 } else { inactive + 1 };
                if start.elapsed() > Duration::from_secs(60) && inactive > 30 {
                    self.status("Interrupted", "Inactive honey");
                    self.frozen_counter += 1;
                    return Ok(());
                }
                let full = self.capture(w / 2 - 200, oy + 36, w / 2 + 200, h - oy - 36)?;
                if vision::find(&full, bm("makehoney"), &Search::var(2).area(0, 0, 400, 120).dir(2)).is_some() {
                    self.press_e()?;
                }
                let e = vision::find(&full, bm("e_button"), &Search::var(2).area(0, 0, 400, 120).dir(6)).is_some();
                let balloon = vision::find(
                    &full,
                    bm("hiveballoon"),
                    &Search::var(40).area(w / 2, (h - oy - 36 - 400).max(0), 0, 0).dir(3),
                )
                .is_some();
                if balloon {
                    balloon_done = true;
                }
                if !e || balloon {
                    break;
                }
            }
            self.status("Converting", &format!("Backpack emptied in {}s", start.elapsed().as_secs()));
        }
        let now = now_unix();
        let s = &self.cfg.settings;
        let due = match s.convert_balloon.to_ascii_lowercase().as_str() {
            "always" => true,
            "every" => now.saturating_sub(self.state.last_convert_balloon) > s.convert_mins * 60,
            "gather" => now.saturating_sub(self.state.last_convert_balloon) > 2700 || self.convert_gather_flag(),
            _ => false,
        };
        if !due {
            return Ok(());
        }
        if balloon_done {
            self.balloon_refreshed();
            return Ok(());
        }
        let bstart = Instant::now();
        let mut inactive = 0;
        self.status("Converting", "Balloon");
        let mut i = 0;
        while bstart.elapsed() < Duration::from_secs(600) {
            i += 1;
            inactive = if self.active_honey()? { 0 } else { inactive + 1 };
            if bstart.elapsed() > Duration::from_secs(60) && inactive > 30 {
                self.status("Interrupted", "Inactive honey");
                self.frozen_counter += 1;
                return Ok(());
            }
            if self.disconnect_check()? {
                return Ok(());
            }
            if i % 30 == 0 {
                self.click_at(w - 30, oy + 16)?;
            }
            let full = self.capture(w / 2 - 200, oy + 36, w / 2 + 200, h - oy - 36)?;
            if vision::find(&full, bm("makehoney"), &Search::var(2).area(0, 0, 400, 120).dir(2)).is_some() {
                self.press_e()?;
            }
            let e = vision::find(&full, bm("e_button"), &Search::var(2).area(0, 0, 400, 120).dir(6)).is_some();
            let balloon = vision::find(
                &full,
                bm("hiveballoon"),
                &Search::var(40).area(w / 2, (h - oy - 36 - 400).max(0), 0, 0).dir(3),
            )
            .is_some();
            if !e || balloon {
                self.balloon_refreshed();
                break;
            }
            self.sleep(1000.0)?;
        }
        Ok(())
    }

    fn convert_gather_flag(&mut self) -> bool {
        std::mem::take(&mut self.convert_after_gather)
    }

    fn balloon_refreshed(&mut self) {
        self.status("Converting", "Balloon refreshed");
        self.state.last_convert_balloon = now_unix();
        self.state.save();
    }

    /// Detect which of the 6 hive slots are free (nm_detectHiveSlots).
    fn detect_free_slots(&mut self) -> Result<Vec<bool>> {
        let k = self.cfg.keys.clone();
        self.activate()?;
        let (w, h) = (self.w() as f64, self.h() as f64);
        let xs = [0.9013, 0.7007, 0.4954, 0.3046, 0.1021, 0.0561];
        let ys = [0.0, 0.0, 0.0, 0.0, 0.0, 0.6985];
        let (rw, rh) = (h * 0.8, h * 0.1);
        for _ in 0..5 {
            self.send(&format!("{{{}}}{{{}}}", k.rot_up, k.zoom_in))?;
        }
        let mut free = vec![false; 6];
        for _ in 0..4 {
            self.sleep(100.0)?;
            let img = self.capture((w / 2.0 - h * 0.4) as i32, (h / 2.0 - h * 0.25) as i32, rw as i32, rh as i32)?;
            let mut any = false;
            for i in 0..6 {
                let c = img.rgb((rw * xs[i]) as i32, (rh * ys[i]) as i32);
                let (r, g, b) = ((c >> 16) & 255, (c >> 8) & 255, c & 255);
                free[i] = r > g + 7 && r > b + 7;
                any |= free[i];
            }
            if any {
                break;
            }
            self.tap(&k.rot_right, 4)?;
        }
        self.tap(&k.rot_down, 4)?;
        self.tap(&k.zoom_out, 5)?;
        Ok(free)
    }

    fn claim_prompt(&mut self) -> Result<bool> {
        let (w, oy) = (self.w(), self.offset_y());
        Ok(self.find(w / 2 - 200, oy, 400, 125, "claimhive", Search::var(2).dir(6))?.is_some())
    }

    /// After joining a server: walk to a free hive and claim it (nm_claimHiveSlot).
    pub fn claim_hive(&mut self) -> Result<bool> {
        let k = self.cfg.keys.clone();
        let mut detect = true;
        for attempt in 1..=5 {
            self.activate()?;
            self.forget_offset();
            self.park_mouse()?;
            if attempt > 1 {
                let delay = 250 + self.cfg.settings.key_delay;
                self.send_with_delay(&format!("{{{}}}{{{}}}{{{}}}", k.esc, k.r, k.enter), delay)?;
                let w = self.w();
                let mut n = 0;
                for _ in 0..80 {
                    if n >= 2 {
                        break;
                    }
                    self.sleep(100.0)?;
                    let img = self.capture(0, 0, w, 50)?;
                    if vision::find(&img, bm("emptyhealth"), &Search::var(10)).is_some() == (n == 0) {
                        n += 1;
                    }
                }
                self.sleep(1000.0)?;
            }
            if detect {
                detect = false;
                let mut preferred = self.cfg.settings.hive_slot;
                if self.cfg.settings.claim_method.eq_ignore_ascii_case("detect") {
                    let free = self.detect_free_slots()?;
                    if !free[(preferred - 1) as usize] {
                        preferred = free.iter().position(|&f| f).map(|p| p as u32 + 1).unwrap_or(0);
                    }
                }
                if preferred > 0 {
                    self.spawn_move_to(preferred)?;
                    self.sleep(500.0)?;
                    if self.claim_prompt()? {
                        self.press_e()?;
                        return self.claimed(preferred);
                    }
                }
                continue;
            }
            // walk along the hive row checking each slot
            self.sleep(500.0)?;
            self.park_mouse()?;
            self.tap(&k.zoom_out, 8)?;
            self.send(&format!("{{{} down}}", k.right))?;
            self.walk(4.0, 0.0)?;
            self.send(&format!("{{{} down}}", k.forward))?;
            self.walk(20.0, 0.0)?;
            self.send(&format!("{{{} up}}{{{} up}}", k.right, k.forward))?;
            let target = self.cfg.settings.hive_slot;
            let mut free = Vec::new();
            for slot in 1..=target {
                if slot > 1 {
                    self.walk_keys(9.2, &k.left, None)?;
                }
                self.sleep(500.0)?;
                if self.claim_prompt()? {
                    free.push(slot);
                }
            }
            if free.contains(&target) {
                self.press_e()?;
                return self.claimed(target);
            }
            if let Some(&slot) = free.first() {
                self.walk_keys((target - slot) as f64 * 9.2, &k.right, None)?;
                self.sleep(500.0)?;
                if self.claim_prompt()? {
                    self.press_e()?;
                    return self.claimed(slot);
                }
            } else {
                for extra in 1..=(6 - target) {
                    self.walk_keys(9.2, &k.left, None)?;
                    self.sleep(500.0)?;
                    if self.claim_prompt()? {
                        self.press_e()?;
                        return self.claimed(target + extra);
                    }
                }
            }
            self.status("Failed", &format!("Claim hive slot (attempt {attempt})"));
        }
        Ok(false)
    }

    fn claimed(&mut self, slot: u32) -> Result<bool> {
        self.hive_confirmed = true;
        if slot != self.cfg.settings.hive_slot {
            log::warn!("claimed hive slot {slot} instead of configured {}", self.cfg.settings.hive_slot);
            self.cfg.settings.hive_slot = slot;
        }
        self.status("Claimed", &format!("Hive slot {slot}"));
        self.park_mouse()?;
        Ok(true)
    }
}

/// Measured on live captures: decorated hive floor 0.11-0.24, camera facing away 0.00.
const HIVE_FLOOR_MIN: f64 = 0.08;

/// Share of pixels with the hive floor's colour (every upstream day/night/gifted floor
/// bitmap is honey brown-yellow with g ~ 0.7 r and little blue; grass and paths are not).
fn hive_floor_fraction(img: &vision::Image) -> f64 {
    if img.px.is_empty() {
        return 0.0;
    }
    let floor = img
        .px
        .iter()
        .filter(|&&p| {
            let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
            r >= 100 && b * 3 <= r && g * 10 >= r * 6 && g * 100 <= r * 92
        })
        .count();
    floor as f64 / img.px.len() as f64
}

#[cfg(test)]
mod tests {
    use super::{backpack_percent, hive_floor_fraction, HIVE_FLOOR_MIN};
    use crate::vision::{bm, Image};

    fn fixture(name: &str) -> Image {
        let p = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        Image::from_png(&std::fs::read(p).unwrap()).unwrap()
    }

    #[test]
    fn hive_floor_seen_through_stickers_but_not_when_facing_away() {
        // bottom quarter of real captures right after a reset, hive floor covered by stickers
        assert!(hive_floor_fraction(&fixture("hive-floor-stickers-bottom-quarter.png")) >= HIVE_FLOOR_MIN);
        assert!(hive_floor_fraction(&fixture("hive-facing-away-bottom-quarter.png")) < 0.01);
    }

    #[test]
    fn every_upstream_hive_floor_bitmap_counts_as_floor() {
        for n in ["day", "day-gifted", "day-altUI", "night", "night-gifted", "night-altUI", "noshadow-day", "noshadow-gifted", "noshadow-night"] {
            assert!(hive_floor_fraction(bm(&format!("hive.{n}"))) > 0.9, "hive.{n}");
        }
    }
    #[test]
    fn backpack_colours() {
        assert_eq!(backpack_percent(0xF70017), 100);
        assert_eq!(backpack_percent(0x41FF86), 0);
        assert_eq!(backpack_percent(0x42FD00), 5);
        assert_eq!(backpack_percent(0xCF4000), 90);
        assert_eq!(backpack_percent(0xCF0040), 95);
    }
}
