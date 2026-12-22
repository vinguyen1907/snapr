mod capture;
mod clipboard;
mod dialogs;
mod login_item;
mod cgimage;
mod editor;
mod geometry;
mod hotkey;
mod ipc;
mod keymap;
mod levels;
mod mainq;
mod menubar;
mod notch;
mod notify;
mod overlay;
mod permission;
mod platform;
mod toolbar;

use std::cell::RefCell;
use std::path::PathBuf;
use std::process::exit;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use snapr_core::app::App;
use snapr_core::platform::Platform;
use snapr_core::Config;

use platform::MacPlatform;

thread_local! {
    /// The one `App`, only ever touched from the main thread.
    static APP: RefCell<Option<App<MacPlatform>>> = const { RefCell::new(None) };
}

/// Runs `f` on the shared `App` as a short borrow. Every entry point (hotkey, menu, IPC
/// hop) arrives from the main run loop, never from inside an `App` method, so the borrow
/// is free; if it somehow is not, the event is dropped instead of panicking.
pub(crate) fn with_app(f: impl FnOnce(&mut App<MacPlatform>)) {
    if !try_with_app(f) {
        eprintln!("snapr: app busy, event dropped");
    }
}

/// Like [`with_app`], but reports a busy cell (returns false) instead of logging, so the
/// caller can retry later.
pub(crate) fn try_with_app(f: impl FnOnce(&mut App<MacPlatform>)) -> bool {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut guard) => {
            if let Some(app) = guard.as_mut() {
                f(app);
            }
            true
        }
        Err(_) => false,
    })
}

pub(crate) fn trigger_capture() {
    eprintln!("snapr: capture requested");
    with_app(|app| app.on_hotkey());
}

pub(crate) fn config_path() -> PathBuf {
    match std::env::var_os("SNAPR_CONFIG") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => Config::default_path(),
    }
}

pub(crate) fn reload_config() {
    let (cfg, warnings) = Config::load(&config_path());
    for w in &warnings {
        notify::notify(w);
    }
    if config_file_failed(&warnings) {
        notify::notify("launch at login left unchanged because the config file could not be read");
    } else {
        apply_launch_at_login(cfg.launch_at_login);
    }
    notch::configure(&cfg);
    let save_dir = cfg.save_dir.clone();
    with_app(|app| {
        app.platform().set_save_dir(save_dir);
        app.reload_config(cfg);
    });
}

/// True when `Config::load` fell back to defaults because the file was unreadable or
/// unparseable (its warnings start with these prefixes; pinned by a contract test).
fn config_file_failed(warnings: &[String]) -> bool {
    warnings
        .iter()
        .any(|w| w.starts_with("cannot read") || w.starts_with("cannot parse"))
}

/// Syncs the LaunchAgent with the config; failures are reported, never fatal.
fn apply_launch_at_login(enabled: bool) {
    if let Err(msg) = login_item::apply(enabled) {
        notify::notify(&msg);
    }
}

fn usage() -> ! {
    eprintln!("usage: snapr [capture]");
    exit(2);
}

fn run_capture_client() -> ! {
    match ipc::send_capture() {
        Ok(()) => exit(0),
        Err(_) => {
            eprintln!("snapr is not running");
            exit(1);
        }
    }
}

fn run_app() -> ! {
    let listener = match ipc::claim(&ipc::socket_path()) {
        Ok(ipc::Claim::Listener(i)) => i,
        Ok(ipc::Claim::AlreadyRunning) => {
            eprintln!("snapr is already running");
            exit(0);
        }
        Err(e) => {
            eprintln!("snapr: cannot create socket: {e}");
            exit(1);
        }
    };
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("snapr: must run on the main thread");
        exit(1);
    };
    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    menubar::install(mtm);

    let (cfg, warnings) = Config::load(&config_path());
    if config_file_failed(&warnings) {
        eprintln!("snapr: launch at login left unchanged because the config file could not be read");
    } else {
        apply_launch_at_login(cfg.launch_at_login);
    }
    notch::configure(&cfg);
    let platform = MacPlatform::new(cfg.save_dir.clone());
    APP.with(|a| *a.borrow_mut() = Some(App::new(platform, cfg)));
    with_app(|app| {
        app.start();
        for w in &warnings {
            app.platform().notify(w);
        }
    });

    ipc::listen(
        listener,
        ipc::READ_DEADLINE,
        Box::new(|| {
            dispatch2::DispatchQueue::main().exec_async(trigger_capture);
        }),
    );
    ns_app.run();
    exit(0);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => run_app(),
        [a] if a == "capture" => run_capture_client(),
        #[cfg(debug_assertions)]
        [a, dir] if a == "render-notch" => notch::debug::render_previews(std::path::Path::new(dir)),
        #[cfg(debug_assertions)]
        [a] if a == "notch-selftest" => notch::debug::selftest(),
        _ => usage(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_text(tag: &str, text: Option<&str>) -> Vec<String> {
        let dir = std::env::temp_dir().join(format!("snapr-cfgfail-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        if let Some(t) = text {
            std::fs::write(&path, t).unwrap();
        }
        let (_, warnings) = Config::load(&path);
        let _ = std::fs::remove_dir_all(&dir);
        warnings
    }

    #[test]
    fn unparseable_file_counts_as_failed() {
        let w = load_text("garbage", Some("this is = = not toml ["));
        assert!(!w.is_empty() && config_file_failed(&w), "{w:?}");
    }

    #[test]
    fn wrong_type_for_launch_at_login_counts_as_failed() {
        let w = load_text("type", Some("launch_at_login = \"yes\"\n"));
        assert!(!w.is_empty() && config_file_failed(&w), "{w:?}");
    }

    #[test]
    fn invalid_color_only_is_not_a_file_failure() {
        let w = load_text("color", Some("default_color = \"nope\"\n"));
        assert!(!w.is_empty() && !config_file_failed(&w), "{w:?}");
    }

    #[test]
    fn missing_file_is_not_a_file_failure() {
        let w = load_text("missing", None);
        assert!(!config_file_failed(&w), "{w:?}");
    }
}
