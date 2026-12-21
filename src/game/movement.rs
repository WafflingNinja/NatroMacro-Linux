//! Walking with movespeed correction (port of lib/Walk.ahk) and the shared
//! travel helpers paths call (nm_gotoRamp, nm_gotoCannon).

use super::{bail_abort, Abort, Macro};
use crate::vision::{self, bm, Search};
use anyhow::Result;
use std::time::Instant;

/// Hive-slot walk distances from the spawn pad (upstream `slotMove`).
pub const SLOT_MOVE: [&[(&[&str], f64)]; 6] = [
    &[(&["Right"], 4.0), (&["Right", "Fwd"], 20.0)],
    &[(&["Fwd", "Right"], 13.0), (&["Fwd"], 6.0)],
    &[(&["Fwd"], 20.0), (&["Back"], 4.0)],
    &[(&["Left", "Fwd"], 13.0), (&["Fwd"], 6.0)],
    &[(&["Left"], 4.0), (&["Left", "Fwd"], 20.0)],
    &[(&["Left", "Fwd"], 12.0), (&["Left"], 13.0), (&["Left", "Fwd"], 10.0)],
];

impl Macro {
    pub fn dir_key(&self, dir: &str) -> String {
        let k = &self.cfg.keys;
        match dir {
            "Fwd" => k.forward.clone(),
            "Back" => k.back.clone(),
            "Left" => k.left.clone(),
            _ => k.right.clone(),
        }
    }

    /// Base movespeed without the hasty-guard / gifted-hasty multipliers.
    fn base_movespeed(&self) -> (f64, bool, bool) {
        let ms = self.cfg.settings.move_speed;
        let both = (ms * 1000.0) % 1265.0 == 0.0 || ((ms + 0.005) * 1000.0).round() % 1265.0 == 0.0;
        let hasty_guard = both || (ms * 1000.0) % 1100.0 < 0.00001;
        let gifted_hasty = both || (ms * 1000.0) % 1150.0 < 0.00001;
        let div = if both { 1.265 } else if hasty_guard { 1.1 } else if gifted_hasty { 1.15 } else { 1.0 };
        ((ms / div).round(), hasty_guard, gifted_hasty)
    }

    /// Current movespeed from the buff bar (DetectMovespeed in Walk.ahk).
    pub fn detect_movespeed(&mut self, haste_cap: f64) -> Result<f64> {
        let (base, hasty_guard, gifted_hasty) = self.base_movespeed();
        if self.refresh().is_err() {
            return Ok(1.0e7); // window gone: end the walk immediately
        }
        let oy = self.offset_y();
        let w = self.w();
        let area = self.capture(0, oy + 48, w, 30)?;

        // haste / coconut haste (melody uses the same frame, excluded below)
        let mut x = 0;
        let mut haste = 0;
        let (mut x1, mut y1) = (0, 0);
        for _ in 0..3 {
            let Some((fx, fy)) = vision::find(&area, bm("pBMHaste"), &Search::default().area(x, 14, 0, 0).dir(6)) else {
                break;
            };
            let melody = vision::find(
                &area,
                bm("pBMMelody"),
                &Search::var(12).area(fx + 2, 0, fx + 16.max(2 * fy - 24), fy),
            );
            if melody.is_none() {
                haste += 1;
                if haste == 1 {
                    x1 = fx;
                    y1 = fy;
                }
            }
            x = fx + 2 * fy - 14;
        }
        let coconut_haste = haste == 2;
        if haste > 0 {
            let mut stacks = 1;
            for i in 1..=9 {
                let digit = 10 - i;
                let s = Search::default().area(x1 + 2 * y1 - 44, (y1 - 18).max(0), x1 + 2 * y1 - 14, y1 - 1);
                if vision::find(&area, bm(&format!("buff_characters.{digit}")), &s).is_some() {
                    stacks = if i == 9 { 10 } else { digit };
                    break;
                }
            }
            haste = stacks;
        }
        let row = |v: u8| Search::var(v).area(0, 25, 0, 27).dir(2);
        let haste_plus = vision::find(&area, bm("pBMHastePlus"), &row(0)).is_some();
        let oil = vision::find(&area, bm("pBMOil"), &row(4)).is_some();
        let smoothie = vision::find(&area, bm("pBMSmoothie"), &row(4)).is_some();
        let bear = ["Brown", "Black", "Panda", "Polar", "Gummy", "Science", "Mother"]
            .iter()
            .any(|b| vision::find(&area, bm(&format!("pBMBear{b}")), &row(8)).is_some());
        let haste_mult = 1.0 + (haste as f64 - haste_cap).max(0.0) * 0.1;
        Ok((base + if coconut_haste { 10.0 } else { 0.0 } + if bear { 4.0 } else { 0.0 })
            * if hasty_guard { 1.1 } else { 1.0 }
            * if gifted_hasty { 1.15 } else { 1.0 }
            * haste_mult
            * if haste_plus { 2.0 } else { 1.0 }
            * if oil { 1.2 } else { 1.0 }
            * if smoothie { 1.25 } else { 1.0 })
    }

    /// Hold whatever is held for `tiles` tiles (1 tile = 4 studs).
    pub fn walk(&mut self, tiles: f64, haste_cap: f64) -> Result<()> {
        if !self.cfg.settings.movespeed_correction || self.dry_run {
            return self.sleep(4000.0 / self.cfg.settings.move_speed * tiles);
        }
        let target = tiles * 4.0;
        let mut travelled = 0.125;
        let mut v = self.detect_movespeed(haste_cap)?;
        let mut last = Instant::now();
        while travelled < target {
            self.check()?;
            let nv = self.detect_movespeed(haste_cap)?;
            let now = Instant::now();
            travelled += (v + nv) / 2.0 * (now - last).as_secs_f64();
            v = nv;
            last = now;
        }
        Ok(())
    }

    /// nm_Walk: hold up to two keys for `tiles`.
    pub fn walk_keys(&mut self, tiles: f64, k1: &str, k2: Option<&str>) -> Result<()> {
        let mut down = format!("{{{k1} down}}");
        let mut up = format!("{{{k1} up}}");
        if let Some(k2) = k2 {
            down += &format!("{{{k2} down}}");
            up += &format!("{{{k2} up}}");
        }
        self.send(&down)?;
        let r = self.walk(tiles, 0.0);
        self.send(&up)?;
        r
    }

    /// nm_Move (legacy): hold keys for a fixed time in ms.
    pub fn move_ms(&mut self, ms: f64, k1: &str, k2: Option<&str>) -> Result<()> {
        let mut down = format!("{{{k1} down}}");
        let mut up = format!("{{{k1} up}}");
        if let Some(k2) = k2 {
            down += &format!("{{{k2} down}}");
            up += &format!("{{{k2} up}}");
        }
        self.send(&down)?;
        let r = self.sleep(ms);
        self.send(&up)?;
        r
    }

    pub fn goto_ramp(&mut self) -> Result<()> {
        self.hive_confirmed = false;
        let (f, r) = (self.cfg.keys.forward.clone(), self.cfg.keys.right.clone());
        self.walk_keys(5.0, &f, None)?;
        self.walk_keys(9.2 * self.cfg.settings.hive_slot as f64 - 4.0, &r, None)
    }

    /// Jump onto the red cannon from the ramp (nm_gotoCannon of the walk scripts).
    pub fn goto_cannon(&mut self) -> Result<()> {
        let k = self.cfg.keys.clone();
        self.park_mouse()?;
        for attempt in 1..=10 {
            log::debug!("cannon: attempt {attempt}");
            self.send(&format!("{{{} down}}{{{} down}}", k.space, k.right))?;
            self.sleep(100.0)?;
            self.send(&format!("{{{} up}}", k.space))?;
            self.walk_keys(2.0, &k.right, None)?;
            self.walk_keys(1.5, &k.forward, Some(&k.right))?;
            self.send(&format!("{{{} down}}", k.right))?;
            let start = Instant::now();
            let mut success = false;
            while start.elapsed().as_secs_f64() < 10.0 {
                if self.cannon_visible()? {
                    success = true;
                    break;
                }
                self.check()?;
            }
            self.send(&format!("{{{} up}}", k.right))?;
            log::debug!("cannon: prompt seen while walking right: {success} ({:.1}s)", start.elapsed().as_secs_f64());
            if success {
                // make sure we did not overrun the cannon
                for i in 0..10 {
                    if i == 9 {
                        success = false;
                        break;
                    }
                    self.sleep(500.0)?;
                    if self.cannon_visible()? {
                        log::debug!("cannon: confirmed after {i} step(s) back");
                        return Ok(());
                    }
                    self.walk_keys(1.5, &k.left, None)?;
                }
            }
            if !success {
                self.reset(true, 2000.0, false)?;
                self.goto_ramp()?;
            }
        }
        self.status("Detected", "cannon not reachable - game frozen?");
        bail_abort(Abort::Frozen)
    }

    fn cannon_visible(&mut self) -> Result<bool> {
        let (w, oy) = (self.w(), self.offset_y());
        Ok(self.find(w / 2 - 200, oy, 400, 125, "pathcannon", Search::var(2).dir(2))?.is_some())
    }

    /// Walk from the spawn pad to hive `slot` (1-6).
    pub fn spawn_move_to(&mut self, slot: u32) -> Result<()> {
        for (dirs, dist) in SLOT_MOVE[(slot.clamp(1, 6) - 1) as usize] {
            let keys: Vec<String> = dirs.iter().map(|d| self.dir_key(d)).collect();
            self.walk_keys(*dist, &keys[0], keys.get(1).map(|s| s.as_str()))?;
        }
        Ok(())
    }
}
