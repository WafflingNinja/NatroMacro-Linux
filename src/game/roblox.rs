//! Roblox lifecycle on Linux: auto-attach to a running client, launch Bee
//! Swarm Simulator through Sober / Wine / any roblox:// handler, detect
//! disconnects and reconnect (port of DisconnectCheck / CloseRoblox).

use super::{abort_of, Abort, Macro};
use crate::platform;
use crate::vision::{self, bm, Search};
use anyhow::{Context, Result};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const BSS_PLACE_ID: &str = "1537690962";
const SOBER_APP: &str = "org.vinegarhq.Sober";

#[derive(Debug, Clone, PartialEq)]
pub enum ServerLink {
    Public,
    LinkCode(String),
    ShareCode(String),
}

/// Parse a private-server link the way upstream does.
pub fn parse_server(link: &str) -> Option<ServerLink> {
    let l = link.trim();
    if l.is_empty() {
        return None;
    }
    let grab = |key: &str| -> Option<String> {
        let lower = l.to_ascii_lowercase();
        let p = lower.find(&key.to_ascii_lowercase())? + key.len();
        let code: String = l[p..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        (code.len() == 32).then_some(code)
    };
    if let Some(c) = grab("privateServerLinkCode=") {
        return Some(ServerLink::LinkCode(c));
    }
    if let Some(c) = grab("share?code=") {
        if l.to_ascii_lowercase().contains("type=server") {
            return Some(ServerLink::ShareCode(c));
        }
    }
    None
}

pub fn deeplink(s: &ServerLink) -> String {
    match s {
        ServerLink::Public => format!("roblox://experiences/start?placeId={BSS_PLACE_ID}"),
        ServerLink::LinkCode(c) => format!("roblox://experiences/start?placeId={BSS_PLACE_ID}&linkCode={c}"),
        ServerLink::ShareCode(c) => format!("roblox://navigation/share_links?code={c}&type=Server"),
    }
}

fn sober_installed() -> bool {
    Command::new("flatpak")
        .args(["info", SOBER_APP])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Roblox client processes (Sober or Wine's RobloxPlayerBeta.exe).
pub fn roblox_processes() -> Vec<(u32, String)> {
    let needles = vec!["robloxplayerbeta.exe".to_string(), SOBER_APP.to_ascii_lowercase(), "/sober".to_string()];
    platform::find_processes(&needles)
        .into_iter()
        .filter(|(_, cmd)| {
            let l = cmd.to_ascii_lowercase();
            let argv0 = l.split_whitespace().next().unwrap_or("");
            l.contains("robloxplayerbeta.exe")
                || argv0.ends_with("/sober")
                || argv0 == "sober"
                || (l.contains(&SOBER_APP.to_ascii_lowercase()) && !l.contains("flatpak info"))
        })
        .collect()
}

impl Macro {
    pub fn launch(&mut self, link: &ServerLink) -> Result<()> {
        let url = deeplink(link);
        let launcher = self.cfg.reconnect.launcher.trim().to_string();
        if self.dry_run {
            log::info!("dry run: would open {url}");
            return Ok(());
        }
        let (cmd, args): (String, Vec<String>) = if launcher.is_empty() || launcher.eq_ignore_ascii_case("auto") {
            if sober_installed() {
                ("flatpak".into(), vec!["run".into(), SOBER_APP.into(), url.clone()])
            } else {
                ("xdg-open".into(), vec![url.clone()])
            }
        } else if launcher.eq_ignore_ascii_case("sober") {
            ("flatpak".into(), vec!["run".into(), SOBER_APP.into(), url.clone()])
        } else {
            let full = if launcher.contains("{url}") { launcher.replace("{url}", &url) } else { format!("{launcher} {url}") };
            let mut it = full.split_whitespace().map(String::from);
            (it.next().unwrap_or_default(), it.collect())
        };
        log::info!("launching: {cmd} {}", args.join(" "));
        Command::new(&cmd)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("starting {cmd}"))?;
        Ok(())
    }

    /// Leave the game, close the window, kill leftover client processes.
    pub fn close_roblox(&mut self) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        if self.win.is_some() && self.refresh().is_ok() {
            if self.h() >= 500 {
                self.activate()?;
                let k = self.cfg.keys.clone();
                let delay = 250 + self.cfg.settings.key_delay;
                let _ = self.send_with_delay(&format!("{{{}}}{{{}}}{{{}}}", k.esc, k.l, k.enter), delay);
            }
            if let Some(w) = self.win.clone() {
                let _ = self.displays[self.disp].close(&w);
                std::thread::sleep(Duration::from_millis(500));
                let _ = self.displays[self.disp].close(&w);
            }
            std::thread::sleep(Duration::from_millis(4500)); // avoid Roblox error 264
        }
        for (pid, cmd) in roblox_processes() {
            log::info!("terminating {pid}: {cmd}");
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
        }
        std::thread::sleep(Duration::from_millis(1500));
        for (pid, _) in roblox_processes() {
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
        }
        if sober_installed() {
            let _ = Command::new("flatpak").args(["kill", SOBER_APP]).stderr(Stdio::null()).status();
        }
        self.win = None;
        self.hive_confirmed = false;
        self.forget_offset();
        Ok(())
    }

    /// Returns true if a reconnect happened (DisconnectCheck).
    pub fn disconnect_check(&mut self) -> Result<bool> {
        let present = self.win.is_some() && self.refresh().is_ok();
        if present {
            self.activate()?;
            let (w, h) = (self.w(), self.h());
            if self.find(w / 2, h / 2, 200, 80, "disconnected", Search::var(2))?.is_none() {
                return Ok(false);
            }
            self.status("Disconnected", "Reconnecting");
        } else if self.find_roblox() {
            return Ok(false);
        } else {
            self.status("Disconnected", "Roblox is not running");
        }
        self.reconnect()?;
        Ok(true)
    }

    fn servers(&self) -> Vec<(String, ServerLink)> {
        let r = &self.cfg.reconnect;
        let mut v = Vec::new();
        for (label, link) in std::iter::once(("Private Server".to_string(), &r.private_server))
            .chain(r.fallback_servers.iter().enumerate().map(|(i, l)| (format!("Fallback Server {}", i + 1), l)))
        {
            match parse_server(link) {
                Some(s) => v.push((label, s)),
                None if !link.trim().is_empty() => log::error!("{label} link is invalid: {link}"),
                None => {}
            }
        }
        v
    }

    /// Keep trying servers until BSS is loaded and a hive is claimed.
    pub fn reconnect(&mut self) -> Result<()> {
        let start = Instant::now();
        self.release_movement();
        self.gather_mon = None;
        if self.cfg.reconnect.delay_secs > 0 {
            self.status("Waiting", &format!("{}s before reconnect", self.cfg.reconnect.delay_secs));
            self.sleep(self.cfg.reconnect.delay_secs as f64 * 1000.0)?;
        }
        self.state.total_disconnects += 1;
        self.state.save();
        let servers = self.servers();
        for attempt in 1u32.. {
            self.check()?;
            // first 20 attempts: each configured server 5 times, then public (or private again)
            let idx = ((attempt - 1) / 5) as usize;
            let (label, link) = if attempt <= 20 && idx < servers.len() {
                servers[idx].clone()
            } else if !self.cfg.reconnect.public_fallback && !servers.is_empty() {
                servers[0].clone()
            } else {
                ("Public Server".to_string(), ServerLink::Public)
            };
            if attempt % 5 == 1 || attempt % 5 == 2 {
                self.close_roblox()?;
            }
            self.status("Attempting", &format!("{label} (attempt {attempt})"));
            self.launch(&link)?;
            match self.wait_for_game() {
                Ok(true) => {
                    self.status("Completed", &format!("Reconnect in {}s, attempts: {attempt}", start.elapsed().as_secs()));
                    self.sleep(500.0)?;
                    let (w, h) = (self.w(), self.h());
                    self.mouse_move(w / 2, h / 2)?;
                    if self.claim_hive()? {
                        return Ok(());
                    }
                }
                Ok(false) => {}
                Err(e) => match abort_of(&e) {
                    Some(Abort::Stopped) => return Err(e),
                    _ => log::warn!("reconnect attempt failed: {e:#}"),
                },
            }
        }
        unreachable!()
    }

    /// Wait for the window, then for BSS to finish loading.
    fn wait_for_game(&mut self) -> Result<bool> {
        let t = Instant::now();
        loop {
            if self.find_roblox() {
                self.activate()?;
                self.status("Detected", "Roblox open");
                break;
            }
            if t.elapsed() > Duration::from_secs(240) {
                self.status("Error", "No Roblox window found");
                return Ok(false);
            }
            self.sleep(1000.0)?;
        }
        let t = Instant::now();
        let mut seen_loading = false;
        loop {
            self.activate()?;
            if self.refresh().is_err() && !self.find_roblox() {
                self.status("Warning", "Window closed during reconnect");
                return Ok(false);
            }
            let (w, h) = (self.w(), self.h());
            let img = self.capture(0, 30, w, h - 30)?;
            let loading = vision::find(&img, bm("loading"), &Search::var(4).area(0, 0, 0, 150)).is_some();
            let science = vision::find(&img, bm("science"), &Search::var(2).area(0, 0, 0, 150)).is_some();
            if science || (seen_loading && !loading) {
                self.status("Detected", "Game loaded");
                self.forget_offset();
                return Ok(true);
            }
            if loading && !seen_loading {
                self.status("Detected", "Game open, loading");
                seen_loading = true;
            }
            if vision::find(&img, bm("disconnected"), &Search::var(2)).is_some() {
                self.status("Warning", "Disconnected during reconnect");
                return Ok(false);
            }
            if t.elapsed() > Duration::from_secs(360) {
                self.status("Error", "BSS load timeout");
                return Ok(false);
            }
            self.sleep(1000.0)?;
        }
    }

    /// Auto-pair: attach to a running client or start one. Returns when BSS is ready.
    pub fn attach_or_launch(&mut self) -> Result<()> {
        if self.find_roblox() {
            self.activate()?;
            return Ok(());
        }
        if !self.cfg.reconnect.auto_launch {
            self.status("Waiting", "for a Roblox window (auto_launch is off)");
            while !self.find_roblox() {
                self.sleep(1000.0)?;
            }
            self.activate()?;
            return Ok(());
        }
        self.status("Launching", "Bee Swarm Simulator");
        self.reconnect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn server_links() {
        let code = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            parse_server(&format!("https://www.roblox.com/games/1537690962/Bee-Swarm-Simulator?privateServerLinkCode={code}")),
            Some(ServerLink::LinkCode(code.into()))
        );
        assert_eq!(
            parse_server(&format!("https://www.roblox.com/share?code={code}&type=Server")),
            Some(ServerLink::ShareCode(code.into()))
        );
        assert_eq!(parse_server("https://example.com"), None);
        assert_eq!(deeplink(&ServerLink::Public), "roblox://experiences/start?placeId=1537690962");
        assert_eq!(
            deeplink(&ServerLink::LinkCode("abc".into())),
            "roblox://experiences/start?placeId=1537690962&linkCode=abc"
        );
    }
}
