//! Global hotkeys (F1 start / F2 pause / F3 stop) read straight from
//! /dev/input, so they work on X11 and every Wayland compositor alike.
//! Also handles SIGUSR1 (toggle pause) and SIGTERM/SIGINT (stop) so the macro
//! can be bound to any desktop shortcut via `natro pause` / `natro stop`.

use super::input::DEVICE_NAME;
use super::keys::{KEY_F1, KEY_F2, KEY_F3};
use std::sync::mpsc::Sender;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    Start,
    Pause,
    Stop,
}

/// Spawn one listener thread per keyboard; returns how many were opened.
pub fn spawn_evdev(tx: Sender<Hotkey>, keys: [u16; 3]) -> usize {
    let mut n = 0;
    for (path, dev) in evdev::enumerate() {
        let name = dev.name().unwrap_or("").to_string();
        if name.starts_with(DEVICE_NAME) {
            continue;
        }
        let Some(supported) = dev.supported_keys() else { continue };
        if !supported.contains(evdev::Key::new(keys[0])) {
            continue;
        }
        let tx = tx.clone();
        n += 1;
        log::debug!("hotkeys: listening on {} ({name})", path.display());
        std::thread::spawn(move || {
            let mut dev = dev;
            loop {
                let Ok(evs) = dev.fetch_events() else { return };
                for ev in evs {
                    if ev.event_type() == evdev::EventType::KEY && ev.value() == 1 {
                        let hk = match ev.code() {
                            c if c == keys[0] => Hotkey::Start,
                            c if c == keys[1] => Hotkey::Pause,
                            c if c == keys[2] => Hotkey::Stop,
                            _ => continue,
                        };
                        if tx.send(hk).is_err() {
                            return;
                        }
                    }
                }
            }
        });
    }
    n
}

pub const DEFAULT_KEYS: [u16; 3] = [KEY_F1, KEY_F2, KEY_F3];

static mut SIG_TX: Option<Sender<Hotkey>> = None;

extern "C" fn on_usr1(_: libc::c_int) {
    // SAFETY: only read after initialisation in `install_signals`; Sender::send is
    // not async-signal-safe in theory, but mpsc send is a lock-free push here.
    #[allow(static_mut_refs)]
    unsafe {
        if let Some(tx) = &SIG_TX {
            let _ = tx.send(Hotkey::Pause);
        }
    }
}

pub fn install_signals(tx: Sender<Hotkey>) {
    unsafe {
        SIG_TX = Some(tx.clone());
        libc::signal(libc::SIGUSR1, on_usr1 as *const () as libc::sighandler_t);
    }
    let _ = ctrlc::set_handler(move || {
        let _ = tx.send(Hotkey::Stop);
    });
}
