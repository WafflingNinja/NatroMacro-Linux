//! Gathering: travel to field, place sprinklers, run the pattern while
//! watching bag/honey/disconnects, drift compensation, return (nm_GoGather).

use super::{abort_of, bail_abort, Abort, GatherMon, Macro};
use crate::ahk::Value;
use crate::config::FieldPlan;
use crate::platform::Button;
use crate::vision::{self, bm, Search};
use anyhow::Result;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static JUMP_DELAY: AtomicU64 = AtomicU64::new(200);

/// Field length/width in sprinkler-walk milliseconds at distance 10 (nm_setSprinkler).
fn field_dims(field: &str) -> (f64, f64) {
    match field.to_ascii_lowercase().as_str() {
        "sunflower" => (1250.0, 2000.0),
        "dandelion" => (2500.0, 1000.0),
        "mushroom" => (1250.0, 1750.0),
        "blue flower" => (2750.0, 750.0),
        "clover" => (2000.0, 1500.0),
        "spider" => (2000.0, 2000.0),
        "strawberry" => (1500.0, 2000.0),
        "bamboo" => (3000.0, 1250.0),
        "pineapple" => (1750.0, 3000.0),
        "stump" => (1500.0, 1500.0),
        "cactus" | "pumpkin" => (1500.0, 2500.0),
        "pine tree" => (2500.0, 1750.0),
        "rose" => (2500.0, 1500.0),
        "mountain top" => (2250.0, 1500.0),
        _ => (1500.0, 2250.0), // pepper, coconut
    }
}

pub fn path_key(field: &str) -> String {
    field.replace(' ', "").to_ascii_lowercase()
}

impl Macro {
    /// Gather-time watchdog, run from `check()` while a pattern is running.
    pub fn poll(&mut self) -> Result<()> {
        let Some(mut mon) = self.gather_mon.take() else { return Ok(()) };
        let r = self.poll_inner(&mut mon);
        self.gather_mon = Some(mon);
        r
    }

    fn poll_inner(&mut self, mon: &mut GatherMon) -> Result<()> {
        let now = Instant::now();
        if now - mon.last_fast >= Duration::from_millis(250) {
            mon.last_fast = now;
            if self.refresh().is_err() {
                return bail_abort(Abort::WindowLost);
            }
            if self.disconnected_screen()? {
                return bail_abort(Abort::Disconnected);
            }
        }
        if now - mon.last_slow >= Duration::from_secs(1) {
            mon.last_slow = now;
            let bag = self.sample_backpack()?;
            let pack = mon.bag_percent;
            if bag + 2 >= pack {
                let micro = self.cfg.keys.micro_converter.clone();
                let threshold = if pack < 90 { 98 } else { pack.saturating_sub(2) };
                let since_micro = mon.last_micro.map(|t| now - t);
                if bag >= threshold && micro != "none" && since_micro.map_or(true, |d| d > Duration::from_secs(30)) {
                    self.send(&format!("{{{micro}}}"))?;
                    mon.last_micro = Some(now);
                } else if since_micro.map_or(true, |d| d > Duration::from_secs(10)) {
                    return bail_abort(Abort::GatherStop("Bag Limit".into()));
                }
            } else {
                mon.inactive_honey = if self.active_honey()? { 0 } else { mon.inactive_honey + 1 };
                if mon.inactive_honey > 30 {
                    self.frozen_counter += 1;
                    return bail_abort(Abort::GatherStop("Inactive Honey".into()));
                }
            }
        }
        Ok(())
    }

    fn disconnected_screen(&mut self) -> Result<bool> {
        let (w, h) = (self.w(), self.h());
        Ok(self.find(w / 2, h / 2, 200, 80, "disconnected", Search::var(2))?.is_some())
    }

    /// Hold space, press the sprinkler key mid-jump (nm_JumpSprinkler).
    fn jump_sprinkler(&mut self, reset_delay: bool) -> Result<bool> {
        if reset_delay {
            JUMP_DELAY.store(200, Ordering::Relaxed);
        }
        let k = self.cfg.keys.clone();
        let mut success = false;
        for _ in 0..3 {
            let d = JUMP_DELAY.load(Ordering::Relaxed);
            self.send(&format!("{{{} down}}", k.space))?;
            self.sleep(d as f64)?;
            self.send(&format!("{{{}}}{{{} up}}", k.slot1, k.space))?;
            self.sleep(500.0)?;
            let img = self.sprinkler_message_area()?;
            if standing_message(&img) {
                JUMP_DELAY.store(d.saturating_sub(50).max(100), Ordering::Relaxed);
            } else if vision::find(&img, bm("thisclose"), &Search::var(20)).is_some() {
                JUMP_DELAY.store((d + 50).min(500), Ordering::Relaxed);
            } else {
                success = true;
            }
            self.sleep(600.0 - JUMP_DELAY.load(Ordering::Relaxed) as f64)?;
            if success {
                break;
            }
        }
        Ok(success)
    }

    /// Walk to the sprinkler spot and place sprinkler(s) (nm_setSprinkler).
    /// Bottom-right corner where BSS shows sprinkler messages, down to the client's bottom edge.
    fn sprinkler_message_area(&mut self) -> Result<vision::Image> {
        let (w, h) = (self.w(), self.h());
        self.capture(w - 356, h - 326, 340, 326)
    }

    pub fn set_sprinkler(&mut self, field: &str, loc: &str, dist: u32) -> Result<()> {
        let kind = self.cfg.settings.sprinkler.to_ascii_lowercase();
        if kind == "none" {
            return Ok(());
        }
        let k = self.cfg.keys.clone();
        let (len, wid) = field_dims(field);
        let (flen, fwid) = (len * dist as f64 / 10.0, wid * dist as f64 / 10.0);
        let f = (18.0 / self.cfg.settings.move_speed * 100.0).round() / 100.0;
        let loc = loc.to_ascii_lowercase();
        let upper = loc.contains("upper");
        let left = loc.contains("left");
        if upper {
            self.move_ms(flen * f, &k.forward, None)?;
        } else if loc.contains("lower") {
            self.move_ms(flen * f, &k.back, None)?;
        }
        if left {
            self.move_ms(fwid * f, &k.left, None)?;
        } else if loc.contains("right") {
            self.move_ms(fwid * f, &k.right, None)?;
        }
        if loc == "center" {
            self.sleep(1000.0)?;
        }
        if kind == "supreme" || kind == "basic" {
            self.tap(&k.slot1, 1)?;
            self.sleep(500.0)?;
            if standing_message(&self.sprinkler_message_area()?) {
                // travel missed the field (e.g. the cannon did not fire): don't gather in the air
                anyhow::bail!("not in {field} after travel - resetting and traveling again");
            }
            return Ok(());
        }
        self.jump_sprinkler(true)?;
        let vert_in = if upper { &k.back } else { &k.forward };
        let vert_out = if upper { &k.forward } else { &k.back };
        let horiz_in = if left { &k.right } else { &k.left };
        let horiz_out = if left { &k.left } else { &k.right };
        // silver, golden, diamond: second sprinkler one step inwards
        self.move_ms(1000.0 * f, vert_in, None)?;
        self.sleep(500.0)?;
        self.jump_sprinkler(false)?;
        if kind == "silver" {
            return self.move_ms(1000.0 * f, vert_out, None);
        }
        self.move_ms(1000.0 * f, horiz_in, None)?;
        self.sleep(500.0)?;
        self.jump_sprinkler(false)?;
        if kind == "golden" {
            return self.move_ms(1400.0 * f, vert_out, Some(horiz_out));
        }
        // diamond: fourth sprinkler
        self.move_ms(1000.0 * f, vert_out, None)?;
        self.sleep(500.0)?;
        self.jump_sprinkler(false)?;
        self.move_ms(1000.0 * f, horiz_out, None)
    }

    /// Client position of the saturator closest to the screen centre.
    fn locate_sprinkler(&mut self) -> Result<Option<(i32, i32)>> {
        let (w, h, oy) = (self.w(), self.h(), self.offset_y());
        let top = oy + 75;
        let img = self.capture(0, top, w, h - top)?;
        let (cx, cy) = (w / 2, (h - top) / 2);
        let mut best: Option<(i64, (i32, i32))> = None;
        for name in ["saturator", "saturatorWS"] {
            for (x, y) in vision::image_search(&img, bm(name), &Search::var(50).instances(64)) {
                let d = ((x - cx) as i64).pow(2) + ((y - cy) as i64).pow(2);
                if best.map_or(true, |b| d < b.0) {
                    best = Some((d, (x, y + top)));
                }
            }
        }
        Ok(best.map(|b| b.1))
    }

    /// Walk back towards the sprinkler when we drifted (nm_fieldDriftCompensation).
    pub fn drift_compensation(&mut self) -> Result<()> {
        let (w, h) = (self.w(), self.h());
        let (up, down) = ((h as f64 / 2.14) as i32, (h as f64 / 1.88) as i32);
        let (lft, rgt) = ((w as f64 / 2.14) as i32, (w as f64 / 1.88) as i32);
        let Some((mut x, mut y)) = self.locate_sprinkler()? else { return Ok(()) };
        if x >= lft && x <= rgt && y >= up && y <= down {
            return Ok(());
        }
        let k = self.cfg.keys.clone();
        if !self.cfg.settings.disable_tool_use {
            self.mouse_button(Button::Left, true)?;
        }
        let mut h_key: Option<String> = None;
        let mut v_key: Option<String> = None;
        if x < lft {
            h_key = Some(k.left.clone());
        } else if x > rgt {
            h_key = Some(k.right.clone());
        }
        if y < up {
            v_key = Some(k.forward.clone());
        } else if y > down {
            v_key = Some(k.back.clone());
        }
        for key in [&h_key, &v_key].into_iter().flatten() {
            self.send(&format!("{{{key} down}}"))?;
        }
        let mut i = 0;
        while h_key.is_some() || v_key.is_some() {
            if let Some(hk) = h_key.clone() {
                if (hk == k.left && x >= lft) || (hk == k.right && x <= rgt) {
                    self.send(&format!("{{{hk} up}}"))?;
                    h_key = None;
                }
            }
            if let Some(vk) = v_key.clone() {
                if (vk == k.forward && y >= up) || (vk == k.back && y <= down) {
                    self.send(&format!("{{{vk} up}}"))?;
                    v_key = None;
                }
            }
            self.sleep(20.0)?;
            i += 1;
            if i >= 300 {
                break;
            }
            match self.locate_sprinkler()? {
                Some(p) => (x, y) = p,
                None => {
                    // lost sight of it: stop, look again briefly
                    for key in [&k.left, &k.right, &k.forward, &k.back] {
                        self.send(&format!("{{{key} up}}"))?;
                    }
                    let mut again = None;
                    for _ in 0..25 {
                        self.sleep(20.0)?;
                        if let Some(p) = self.locate_sprinkler()? {
                            again = Some(p);
                            break;
                        }
                    }
                    let Some(p) = again else { break };
                    (x, y) = p;
                    for key in [&h_key, &v_key].into_iter().flatten() {
                        self.send(&format!("{{{key} down}}"))?;
                    }
                }
            }
        }
        for key in [&k.left, &k.right, &k.forward, &k.back] {
            self.send(&format!("{{{key} up}}"))?;
        }
        self.mouse_button(Button::Left, false)
    }

    /// The field to gather this trip.
    pub fn current_plan(&self) -> Result<FieldPlan> {
        let n = self.cfg.gather.len();
        let mut idx = self.state.current_field % n;
        let plan = self.cfg.gather[idx].resolve()?;
        // Mondo Chick spawns on Mountain Top at :00-:15 UTC - skip the field then
        let minute = (super::hive::now_unix() / 60) % 60;
        if plan.field == "Mountain Top" && minute < 15 && n > 1 {
            idx = (idx + 1) % n;
            return self.cfg.gather[idx].resolve();
        }
        Ok(plan)
    }

    /// One complete gather trip (nm_GoGather without boosts/quests/planters).
    pub fn go_gather(&mut self) -> Result<()> {
        let plan = self.current_plan()?;
        self.reset(true, 2000.0, false)?;
        self.status("Traveling", &plan.field);
        self.run_path(&format!("gtf-{}", path_key(&plan.field)))?;
        self.hive_confirmed = false;
        self.convert_after_gather = true;
        self.status(
            "Gathering",
            &format!(
                "{} - limit {}m / {}% - {} {} - sprinkler {} {}",
                plan.field, plan.minutes, plan.bag_percent, plan.pattern, plan.size, plan.sprinkler_location, plan.sprinkler_distance
            ),
        );
        self.set_sprinkler(&plan.field, &plan.sprinkler_location, plan.sprinkler_distance)?;
        let k = self.cfg.keys.clone();
        let rot = plan.rotate_camera.to_ascii_lowercase();
        if rot == "left" || rot == "right" {
            self.tap(if rot == "left" { &k.rot_left } else { &k.rot_right }, plan.rotate_times)?;
        }
        let loc = plan.sprinkler_location.to_ascii_lowercase();
        let one_left = rot == "left" && plan.rotate_times == 1;
        let facing_corner = one_left
            && ((plan.field == "Pine Tree" && (loc == "upper" || loc == "upper left"))
                || (plan.field == "Pineapple" && loc == "upper left")
                || (plan.field == "Spider" && (loc == "upper" || loc == "upper left")));
        let (tcfb, afcfb) = if plan.invert_fb { (&k.back, &k.forward) } else { (&k.forward, &k.back) };
        let (tclr, afclr) = if plan.invert_lr { (&k.right, &k.left) } else { (&k.left, &k.right) };
        let size = match plan.size.to_ascii_uppercase().as_str() {
            "XS" => 0.25,
            "S" => 0.5,
            "L" => 1.5,
            "XL" => 2.0,
            _ => 1.0,
        };
        if plan.shift_lock {
            log::warn!("shift-lock gathering is not supported yet; gathering without it");
        }
        let prog = match self.program("patterns", &plan.pattern) {
            Ok(p) => p,
            Err(e) => {
                let d = crate::config::GatherSlot { field: plan.field.clone(), ..Default::default() }.resolve()?;
                log::error!("{e:#}; using field default pattern {}", d.pattern);
                self.program("patterns", &d.pattern)?
            }
        };
        let s = |v: &str| Value::Str(v.to_string());
        let vars = vec![
            ("size", Value::Float(size)),
            ("reps", Value::Int(plan.reps as i64)),
            ("facingcorner", Value::Int(facing_corner as i64)),
            ("TCFBKey", s(tcfb)),
            ("AFCFBKey", s(afcfb)),
            ("TCLRKey", s(tclr)),
            ("AFCLRKey", s(afclr)),
            ("FieldName", s(&plan.field)),
            ("FieldPattern", s(&plan.pattern)),
            ("FieldPatternSize", s(&plan.size)),
            ("FieldPatternReps", Value::Int(plan.reps as i64)),
            ("FieldUntilMins", Value::Float(plan.minutes)),
            ("FieldUntilPack", Value::Int(plan.bag_percent as i64)),
            ("FieldSprinklerLoc", s(&plan.sprinkler_location)),
            ("FieldSprinklerDist", Value::Int(plan.sprinkler_distance as i64)),
            ("FieldRotateDirection", s(&plan.rotate_camera)),
            ("FieldRotateTimes", Value::Int(plan.rotate_times as i64)),
            ("FieldDriftCheck", Value::Int(plan.drift_compensation as i64)),
        ];
        let fdc = plan.drift_compensation && !plan.pattern.eq_ignore_ascii_case("stationary");
        self.park_mouse()?;
        let now = Instant::now();
        self.gather_mon = Some(GatherMon {
            start: now,
            limit: Duration::from_secs_f64(plan.minutes * 60.0),
            bag_percent: plan.bag_percent,
            last_slow: now,
            last_fast: now,
            inactive_honey: 0,
            last_micro: None,
        });
        let mut reason = String::from("Time Limit");
        let mut fatal: Option<anyhow::Error> = None;
        loop {
            let elapsed = self.gather_mon.as_ref().map(|m| m.start.elapsed()).unwrap_or_default();
            if elapsed >= self.gather_mon.as_ref().map(|m| m.limit).unwrap_or_default() {
                break;
            }
            self.park_mouse()?;
            if !self.cfg.settings.disable_tool_use {
                self.mouse_button(Button::Left, true)?;
            }
            let r = self.run_program(&prog, &vars);
            let _ = self.mouse_button(Button::Left, false);
            if let Err(e) = r {
                match abort_of(&e) {
                    Some(Abort::GatherStop(why)) => {
                        reason = why;
                        break;
                    }
                    _ => {
                        fatal = Some(e);
                        break;
                    }
                }
            }
            if fdc {
                let mon = self.gather_mon.take();
                let r = self.drift_compensation();
                self.gather_mon = mon;
                if let Err(e) = r {
                    fatal = Some(e);
                    break;
                }
            }
        }
        let took = self.gather_mon.take().map(|m| m.start.elapsed().as_secs()).unwrap_or(0);
        self.release_movement();
        if let Some(e) = fatal {
            return Err(e);
        }
        self.status(
            "Gathering",
            &format!("ended after {}m{:02}s - {reason} - return: {}", took / 60, took % 60, plan.return_to_hive),
        );
        if reason != "Inactive Honey" {
            if rot == "left" || rot == "right" {
                self.tap(if rot == "left" { &k.rot_right } else { &k.rot_left }, plan.rotate_times)?;
            }
            if plan.return_to_hive.eq_ignore_ascii_case("walk") {
                self.status("Traveling", "Hive");
                self.run_path(&format!("wf-{}", path_key(&plan.field)))?;
                self.find_hive_slot()?;
            }
        }
        self.state.current_field = (self.state.current_field + 1) % self.cfg.gather.len();
        self.state.save();
        Ok(())
    }
}

/// BSS's red "You must be standing in a field to build a Sprinkler" message is visible.
/// Only the text rows of the upstream bitmap are matched: the red box BSS draws is one row
/// shorter below the text in a windowed client than in upstream's capture.
fn standing_message(img: &vision::Image) -> bool {
    let b = bm("standing");
    vision::find(img, &b.crop(0, 0, b.w, b.h - 1), &Search::var(20)).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> vision::Image {
        let p = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        vision::Image::from_png(&std::fs::read(p).unwrap()).unwrap()
    }

    #[test]
    fn detects_not_in_field_message_from_a_live_capture() {
        // bottom-right of a 1880x1001 Sober client after the cannon misfired (real capture)
        assert!(standing_message(&fixture("not-in-field-1880x1001.png")));
        assert!(!standing_message(&fixture("in-field-1880x1001.png")));
    }

    #[test]
    fn every_field_has_paths() {
        for f in crate::config::FIELDS {
            for prefix in ["gtf", "wf"] {
                let name = format!("{prefix}-{}", path_key(f));
                assert!(crate::vision::PATHS.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)), "missing {name}");
            }
        }
    }
}
