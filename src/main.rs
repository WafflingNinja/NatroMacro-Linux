//! natro-linux: native Linux port of Natro Macro.

mod ahk;
mod config;
mod game;
mod platform;
mod vision;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use config::Config;
use game::{Control, Macro};
use platform::hotkeys::{self, Hotkey};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};

#[derive(Parser)]
#[command(name = "natro", version, about = "Natro Macro for Bee Swarm Simulator, native on Linux")]
struct Cli {
    /// config file (default: ~/.config/natro-linux/config.toml)
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,
    /// more logging (-v debug, -vv trace)
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Attach to (or launch) Roblox and start macroing. F1 start, F2 pause, F3 stop.
    Run {
        /// wait for F1 instead of starting immediately
        #[arg(long)]
        wait: bool,
    },
    /// Write a commented default config file.
    Init {
        #[arg(long)]
        force: bool,
    },
    /// Check this machine: display server, Roblox window, capture, input permissions.
    Doctor,
    /// Save a screenshot of the Roblox client area (debugging image detection).
    Screenshot { out: Option<PathBuf> },
    /// Run one path or pattern, e.g. `natro test-path gtf-sunflower` or a .ahk file.
    TestPath {
        name: String,
        /// interpret only, send no input
        #[arg(long)]
        dry: bool,
    },
    /// List fields, patterns and paths.
    List,
    /// Grant uinput access (prints / runs the udev rule commands).
    Setup {
        /// apply with sudo instead of only printing the commands
        #[arg(long)]
        apply: bool,
    },
    /// Install a systemd user service that starts the macro on login.
    Service {
        #[arg(long)]
        uninstall: bool,
    },
    /// Toggle pause of the running macro.
    Pause,
    /// Stop the running macro.
    Stop,
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

fn pidfile() -> PathBuf {
    runtime_dir().join("natro-linux.pid")
}

/// Log of the current `natro run`, read by tools/overlay.qml.
static RUN_LOG: std::sync::OnceLock<std::sync::Mutex<std::fs::File>> = std::sync::OnceLock::new();

/// env_logger target: stderr, plus the run log once `run` has opened it.
struct LogTee;

impl std::io::Write for LogTee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        std::io::stderr().write_all(buf)?;
        if let Some(f) = RUN_LOG.get() {
            if let Ok(mut f) = f.lock() {
                let _ = f.write_all(buf);
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stderr().flush()
    }
}

fn signal_running(sig: i32) -> Result<()> {
    let pid: i32 = std::fs::read_to_string(pidfile())
        .context("natro is not running (no pid file)")?
        .trim()
        .parse()?;
    if unsafe { libc::kill(pid, sig) } != 0 {
        bail!("could not signal pid {pid} (not running?)");
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let level = match cli.verbose {
        0 => "info",
        1 => "debug",
        _ => "trace",
    };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(level))
        .format_target(false)
        .target(env_logger::Target::Pipe(Box::new(LogTee)))
        .init();

    match cli.cmd.unwrap_or(Cmd::Run { wait: false }) {
        Cmd::Run { wait } => run(cli.config, wait),
        Cmd::Init { force } => {
            let p = cli.config.unwrap_or_else(config::default_path);
            if p.exists() && !force {
                bail!("{} exists (use --force to overwrite)", p.display());
            }
            Config::write_default(&p)?;
            println!("wrote {}", p.display());
            Ok(())
        }
        Cmd::Doctor => doctor(cli.config),
        Cmd::Screenshot { out } => {
            let cfg = Config::load(cli.config.as_ref())?;
            let mut m = Macro::new(cfg, Arc::new(Control::default()));
            if !m.find_roblox() {
                bail!("no Roblox window found (try `natro doctor`)");
            }
            let (w, h) = (m.w(), m.h());
            let img = m.capture(0, 0, w, h)?;
            let out = out.unwrap_or_else(|| PathBuf::from("natro-screenshot.png"));
            std::fs::write(&out, img.to_png()?)?;
            println!("saved {}x{} client area to {} (UI offset y = {})", w, h, out.display(), m.offset_y());
            Ok(())
        }
        Cmd::TestPath { name, dry } => {
            let cfg = Config::load(cli.config.as_ref())?;
            let ctl = Arc::new(Control::default());
            let c2 = ctl.clone();
            let _ = ctrlc::set_handler(move || c2.stop.store(true, Ordering::Relaxed));
            let mut m = Macro::new(cfg, ctl);
            m.dry_run = dry;
            let p = PathBuf::from(&name);
            let prog = if p.exists() {
                ahk::compile_named(&name, &std::fs::read_to_string(&p)?)?
            } else if vision::PATTERNS.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                m.program("patterns", &name)?
            } else {
                m.program("paths", &name)?
            };
            if !dry {
                if !m.find_roblox() {
                    bail!("no Roblox window found");
                }
                m.activate()?;
            }
            let vars = [("size", ahk::Value::Int(1)), ("reps", ahk::Value::Int(3)), ("facingcorner", ahk::Value::Int(0))];
            m.run_program(&prog, &vars)?;
            println!("done");
            Ok(())
        }
        Cmd::List => {
            println!("fields:   {}", config::FIELDS.join(", "));
            let names = |t: &[(&str, &str)]| t.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ");
            println!("patterns: {}", names(vision::PATTERNS));
            println!("paths:    {}", names(vision::PATHS));
            let user = config::config_dir();
            println!("custom patterns/paths: {}/patterns/*.ahk, {}/paths/*.ahk", user.display(), user.display());
            Ok(())
        }
        Cmd::Setup { apply } => setup(apply),
        Cmd::Service { uninstall } => service(uninstall),
        Cmd::Pause => signal_running(libc::SIGUSR1),
        Cmd::Stop => signal_running(libc::SIGTERM),
    }
}

fn run(config: Option<PathBuf>, wait: bool) -> Result<()> {
    let cfg = Config::load(config.as_ref())?;
    let _ = std::fs::write(pidfile(), std::process::id().to_string());
    match std::fs::File::create(runtime_dir().join("natro-linux.log")) {
        Ok(f) => {
            let _ = RUN_LOG.set(std::sync::Mutex::new(f));
        }
        Err(e) => log::warn!("cannot write run log: {e}"),
    }
    let (tx, rx) = mpsc::channel::<Hotkey>();
    hotkeys::install_signals(tx.clone());
    if cfg.platform.hotkeys {
        let n = hotkeys::spawn_evdev(tx.clone(), hotkeys::DEFAULT_KEYS);
        if n == 0 {
            log::warn!("global F1/F2/F3 hotkeys unavailable (no read access to /dev/input - see `natro setup`); use `natro pause` / `natro stop` or Ctrl+C");
        }
    }
    log::info!("natro-linux {} - F1 start, F2 pause, F3 stop", env!("CARGO_PKG_VERSION"));

    let mut worker: Option<(Arc<Control>, std::thread::JoinHandle<()>)> = None;
    let start = |cfg: Config| {
        let ctl = Arc::new(Control::default());
        let c2 = ctl.clone();
        let h = std::thread::spawn(move || {
            let mut m = Macro::new(cfg, c2);
            if let Err(e) = m.run() {
                log::error!("macro stopped: {e:#}");
            }
        });
        (ctl, h)
    };
    if !wait {
        worker = Some(start(cfg.clone()));
    } else {
        log::info!("waiting for F1");
    }
    loop {
        if let Some((_, h)) = &worker {
            if h.is_finished() {
                worker = None;
                if !wait {
                    break;
                }
            }
        }
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(Hotkey::Start) => {
                if worker.is_none() {
                    log::info!("starting");
                    worker = Some(start(Config::load(config.as_ref())?));
                } else if let Some((ctl, _)) = &worker {
                    ctl.paused.store(false, Ordering::Relaxed);
                }
            }
            Ok(Hotkey::Pause) => {
                if let Some((ctl, _)) = &worker {
                    let p = !ctl.paused.load(Ordering::Relaxed);
                    ctl.paused.store(p, Ordering::Relaxed);
                    log::info!("{}", if p { "pausing" } else { "resuming" });
                }
            }
            Ok(Hotkey::Stop) => {
                log::info!("stopping");
                if let Some((ctl, h)) = worker.take() {
                    ctl.stop.store(true, Ordering::Relaxed);
                    ctl.paused.store(false, Ordering::Relaxed);
                    let _ = h.join();
                }
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
    }
    let _ = std::fs::remove_file(pidfile());
    Ok(())
}

fn doctor(config: Option<PathBuf>) -> Result<()> {
    let cfg = Config::load(config.as_ref())?;
    println!("session:   {:?}", platform::session());
    for v in ["DISPLAY", "WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE"] {
        println!("  {v}={}", std::env::var(v).unwrap_or_default());
    }
    let mut m = Macro::new(cfg.clone(), Arc::new(Control::default()));
    let names = m.display_names();
    println!("backends:  {}", if names.is_empty() { "NONE".into() } else { names.join(", ") });
    let wins = m.all_windows();
    println!("windows:   {} visible", wins.len());
    for (b, w, s) in &wins {
        if s > &0 || w.title.to_ascii_lowercase().contains("roblox") || w.class.to_ascii_lowercase().contains("sober") {
            println!("  [{b}] score {s} title={:?} class={:?} pid={:?} cmd={:?}", w.title, w.class, w.pid, w.cmdline.chars().take(80).collect::<String>());
        }
    }
    let procs = game::roblox::roblox_processes();
    println!("roblox processes: {}", procs.len());
    for (pid, cmd) in procs.iter().take(5) {
        println!("  {pid}: {}", cmd.chars().take(100).collect::<String>());
    }
    if m.find_roblox() {
        let w = m.win.clone().unwrap();
        println!("roblox:    FOUND '{}' at {:?} ({}x{} px)", w.title, m.rect, m.w(), m.h());
        match m.capture(0, 0, m.w().min(200), m.h().min(200)) {
            Ok(img) => {
                let black = img.px.iter().all(|p| p & 0xFFFFFF == 0);
                println!("capture:   OK{}", if black { " - but image is all black (see README: Wayland/XWayland capture)" } else { "" });
                let o = m.offset_y();
                println!("bss ui:    offset y = {o} {}", if o == 0 { "(pollen bar not detected - is BSS loaded?)" } else { "" });
            }
            Err(e) => println!("capture:   FAILED: {e:#}"),
        }
    } else {
        println!("roblox:    not found");
        if let platform::Session::Wayland { compositor } = platform::session() {
            if !["hyprland", "sway"].contains(&compositor.as_str()) {
                println!("  hint: on {compositor} Wayland the macro needs Roblox under XWayland:");
                println!("        flatpak override --user --nosocket=wayland --socket=x11 org.vinegarhq.Sober");
            }
        }
    }
    let uinput = std::fs::OpenOptions::new().write(true).open("/dev/uinput").is_ok();
    println!("uinput:    {}", if uinput { "writable" } else { "NOT writable (run `natro setup`)" });
    let xtest = std::env::var_os("DISPLAY").is_some() && platform::x11::XTest::connect().is_ok();
    println!("xtest:     {}", if xtest { "available" } else { "unavailable" });
    let kb = evdev::enumerate().filter(|(_, d)| d.supported_keys().map_or(false, |k| k.contains(evdev::Key::KEY_F1))).count();
    println!("hotkeys:   {kb} keyboard(s) readable{}", if kb == 0 { " (add yourself to the 'input' group for F1-F3)" } else { "" });
    println!("assets:    {} bitmaps, {} paths, {} patterns", vision::bitmap_count(), vision::PATHS.len(), vision::PATTERNS.len());
    for g in &cfg.gather {
        match g.resolve() {
            Ok(p) => println!("gather:    {} - {} {} x{} {}m {}% return {}", p.field, p.pattern, p.size, p.reps, p.minutes, p.bag_percent, p.return_to_hive),
            Err(e) => println!("gather:    INVALID: {e:#}"),
        }
    }
    Ok(())
}

const UDEV_RULE: &str = r#"KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput", GROUP="input", MODE="0660""#;

fn setup(apply: bool) -> Result<()> {
    let user = std::env::var("USER").unwrap_or_else(|_| "$USER".into());
    let cmds = [
        format!("echo '{UDEV_RULE}' | sudo tee /etc/udev/rules.d/60-natro-uinput.rules"),
        "echo uinput | sudo tee /etc/modules-load.d/natro-uinput.conf".to_string(),
        "sudo modprobe uinput".to_string(),
        "sudo udevadm control --reload-rules && sudo udevadm trigger".to_string(),
        format!("sudo usermod -aG input {user}"),
    ];
    if !apply {
        println!("uinput (Wayland input) and /dev/input (global hotkeys) access. Run:\n");
        for c in &cmds {
            println!("  {c}");
        }
        println!("\nthen log out and back in. Or: natro setup --apply");
        return Ok(());
    }
    for c in &cmds {
        println!("+ {c}");
        let ok = std::process::Command::new("sh").arg("-c").arg(c).status()?.success();
        if !ok {
            bail!("command failed: {c}");
        }
    }
    println!("done - log out and back in for the group change");
    Ok(())
}

fn service(uninstall: bool) -> Result<()> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("no HOME")?
        .join("systemd/user");
    let unit = dir.join("natro-linux.service");
    if uninstall {
        let _ = std::process::Command::new("systemctl").args(["--user", "disable", "--now", "natro-linux.service"]).status();
        let _ = std::fs::remove_file(&unit);
        println!("removed {}", unit.display());
        return Ok(());
    }
    std::fs::create_dir_all(&dir)?;
    let exe = std::env::current_exe()?;
    std::fs::write(
        &unit,
        format!(
            "[Unit]\nDescription=Natro Macro (Linux)\nAfter=graphical-session.target\nPartOf=graphical-session.target\n\n\
             [Service]\nExecStart={} run\nRestart=on-failure\nRestartSec=10\n\n[Install]\nWantedBy=graphical-session.target\n",
            exe.display()
        ),
    )?;
    let _ = std::process::Command::new("systemctl").args(["--user", "daemon-reload"]).status();
    let _ = std::process::Command::new("systemctl").args(["--user", "enable", "natro-linux.service"]).status();
    println!("installed {} - starts with your graphical session (systemctl --user start natro-linux to start now)", unit.display());
    Ok(())
}
