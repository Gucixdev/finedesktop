#![allow(irrefutable_let_patterns)]

mod engine_host;
mod handlers;

mod grabs;
mod input;
mod config;
mod i18n;
mod ipc;
mod keys;
mod components;
mod flows;
mod state;

use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
pub use state::Desktop;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // the login on a text console runs as root, so it goes before anything of the desktop (./install qlogin)
    if std::env::args().next().is_some_and(|a| a.ends_with("finedesktop-qlogin")) {
        std::process::exit(components::qlogin::console(&args));
    }
    if args.first().map(String::as_str) == Some("qlogin") {
        std::process::exit(components::qlogin::console(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("ctl") {
        std::process::exit(ipc::ctl(&args[1..]));
    }
    // the status bar, as its own program; the desktop starts it
    if args.first().map(String::as_str) == Some("bar") {
        std::process::exit(components::barproc::run());
    }
    // the launcher, as its own program; Super+W starts it
    if args.first().map(String::as_str) == Some("launcher") {
        std::process::exit(components::launchproc::run());
    }
    // the settings panel, as its own program; opening it starts it (settings_process = on)
    if args.first().map(String::as_str) == Some("settings") {
        std::process::exit(components::setproc::run());
    }
    // the desktop icons, as their own program; the desktop starts it when desktop_icons = on
    if args.first().map(String::as_str) == Some("desktop") {
        std::process::exit(components::deskproc::run());
    }
    // busybox style: `fd-notify hi` is `finedesktop ctl notify hi` (see the `links` script), so each thing is its own command
    let exe = std::env::args().next().map(|a| std::path::Path::new(&a).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).unwrap_or_default();
    if let Some(cmd) = exe.strip_prefix("fd-") {
        let mut a = vec![cmd.to_string()];
        a.extend(args.iter().cloned());
        std::process::exit(ipc::ctl(&a));
    }
    init_logging();
    components::crash::install();

    let mut event_loop: EventLoop<'static, Desktop> = EventLoop::try_new()?;
    let display: Display<Desktop> = Display::new()?;
    let mut state = Desktop::new(&mut event_loop, display);

    components::compositor::init(&mut event_loop, &mut state)?;

    components::xwayland::start(&mut state, &event_loop.handle());

    // Children (autostart, spawned apps) must talk to us, not to the host compositor
    unsafe { std::env::set_var("WAYLAND_DISPLAY", &state.socket_name) };
    let sock = ipc::init(&event_loop.handle(), &state.socket_name.to_string_lossy())?;
    unsafe { std::env::set_var("FD_SOCK", &sock) };
    // portals and other D-Bus activated programs start from the bus, not from us: tell the bus where we are. Only for the real
    // session; a nested desktop under test must not repoint the bus of the desktop it runs in.
    if state.drm.is_some() {
        keys::spawn("command -v dbus-update-activation-environment >/dev/null && dbus-update-activation-environment --systemd WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE DISPLAY FD_SOCK");
    }

    state.widgets.configure(&state.config);
    if config::engine_path(&state.config).is_some_and(|p| p.is_file())
        && let Err(e) = state.reload_engine() {
            tracing::warn!("engine: {e}");
        }
    state.add_component(Box::new(components::crash::Crash));
    state.add_component(Box::new(components::barproc::Bar));
    state.add_component(Box::new(components::deskproc::Icons));
    state.add_component(Box::new(components::setproc::Watch));
    state.add_component(Box::new(components::autostart::Autostart));
    state.add_component(Box::new(components::restore::Restore::default()));
    state.add_component(Box::new(components::power::Power::default()));
    state.life_clock();
    state.life_start();
    if let [flag, command, ..] = args.as_slice()
        && (flag == "-c" || flag == "--command") {
            keys::spawn(command);
        }

    event_loop.run(None, &mut state, components::compositor_drm::turn)?;
    state.life_destroy();
    let _ = std::fs::remove_file(sock);
    if components::restore::RESTART.load(std::sync::atomic::Ordering::Relaxed) {
        std::process::exit(components::restore::EXIT_RESTART);
    }
    Ok(())
}

fn init_logging() {
    if let Ok(env_filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        tracing_subscriber::fmt().with_env_filter(env_filter).with_writer(|| components::log::Tee).with_ansi(false).init();
    } else {
        tracing_subscriber::fmt().with_writer(|| components::log::Tee).with_ansi(false).init();
    }
}
