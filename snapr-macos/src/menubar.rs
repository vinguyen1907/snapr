//! Status item and its menu.

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSWorkspace};
use objc2_foundation::{ns_string, NSObject, NSString, NSURL};
#[cfg(test)]
use snapr_core::Config;

const TITLE_OK: &str = "◉";
const TITLE_WARN: &str = "⚠︎";

const DEFAULT_CONFIG: &str = "\
# snapr configuration. Run \"Reload Config\" from the menu bar after editing.

# Capture hotkey: modifiers (cmd, shift, ctrl, alt) joined with '+', then one key (a-z, 0-9).
# At least one of cmd, ctrl or alt is required.
hotkey = \"cmd+shift+s\"

# Where quick-saved screenshots go.
save_dir = \"~/Desktop\"

# Default annotation colour (hex) and stroke width.
default_color = \"#FF3B30\"
default_stroke = 3.0

launch_at_login = false

# Drop box, Clipboard, Timer and Monitor on the notch.
notch = true
# Remember recent copies (in memory only) for the Clipboard miniapp.
clipboard_history = true
# Opens the Clipboard miniapp. Arrows choose, Return pastes, Esc closes.
clipboard_hotkey = \"ctrl+cmd+v\"
";

thread_local! {
    static STATUS_ITEM: RefCell<Option<Retained<NSStatusItem>>> = const { RefCell::new(None) };
    // NSMenuItem targets are weak; keep the target alive here.
    static TARGET: RefCell<Option<Retained<MenuTarget>>> = const { RefCell::new(None) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SnaprMenuTarget"]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(capture:))]
        fn capture(&self, _sender: Option<&AnyObject>) {
            crate::trigger_capture();
        }

        #[unsafe(method(openConfig:))]
        fn open_config(&self, _sender: Option<&AnyObject>) {
            open_config();
        }

        #[unsafe(method(reloadConfig:))]
        fn reload_config(&self, _sender: Option<&AnyObject>) {
            crate::reload_config();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                NSApplication::sharedApplication(mtm).terminate(None);
            }
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn add_item(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    target: &MenuTarget,
    title: &NSString,
    action: objc2::runtime::Sel,
) {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            title,
            Some(action),
            ns_string!(""),
        )
    };
    unsafe { item.setTarget(Some(target)) };
    menu.addItem(&item);
}

/// Creates the status item and menu. Main thread only.
pub fn install(mtm: MainThreadMarker) {
    let target = MenuTarget::new(mtm);
    let menu = NSMenu::new(mtm);
    add_item(mtm, &menu, &target, ns_string!("Capture"), sel!(capture:));
    add_item(mtm, &menu, &target, ns_string!("Open Config"), sel!(openConfig:));
    add_item(mtm, &menu, &target, ns_string!("Reload Config"), sel!(reloadConfig:));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &menu, &target, ns_string!("Quit"), sel!(quit:));

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0);
    if let Some(button) = item.button(mtm) {
        button.setTitle(&NSString::from_str(TITLE_OK));
    }
    item.setMenu(Some(&menu));
    STATUS_ITEM.with(|s| *s.borrow_mut() = Some(item));
    TARGET.with(|t| *t.borrow_mut() = Some(target));
}

/// Shows or clears the warning glyph on the status item (no-op off the main thread).
pub fn set_warning(on: bool) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    STATUS_ITEM.with(|s| {
        if let Some(item) = s.borrow().as_ref() {
            if let Some(button) = item.button(mtm) {
                button.setTitle(&NSString::from_str(if on { TITLE_WARN } else { TITLE_OK }));
            }
        }
    });
}

pub fn open_url(url: &str) {
    if let Some(u) = NSURL::URLWithString(&NSString::from_str(url)) {
        NSWorkspace::sharedWorkspace().openURL(&u);
    }
}

/// Arguments for the `open -t <path>` fallback used when `NSWorkspace` cannot open the
/// config file. The path is ONE argv item (no shell).
/// `open` documents no `--` terminator, so a relative path is prefixed with `./` and can
/// never be read as an option (an absolute path starts with `/`).
pub fn open_fallback_args(path: &Path) -> Vec<OsString> {
    let path = if path.is_absolute() { path.to_path_buf() } else { Path::new(".").join(path) };
    vec![OsString::from("-t"), path.into_os_string()]
}

fn open_config() {
    let path = crate::config_path();
    if !path.exists() {
        if let Some(dir) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                crate::notify::notify(&format!("Could not create {}: {e}", dir.display()));
                return;
            }
        }
        if let Err(e) = std::fs::write(&path, DEFAULT_CONFIG) {
            crate::notify::notify(&format!("Could not write {}: {e}", path.display()));
            return;
        }
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    if NSWorkspace::sharedWorkspace().openURL(&url) {
        return;
    }
    // No app registered for .toml (or the URL failed): try the default text editor.
    if let Err(e) = open_in_text_editor(&path) {
        crate::notify::notify(&format!(
            "Could not open the config file ({e}). Edit it at {}",
            path.display()
        ));
    }
}

/// Spawns `open -t <path>` (no shell); the child is reaped on a detached thread, which
/// shows the path in a notification if `open` itself fails.
fn open_in_text_editor(path: &Path) -> std::io::Result<()> {
    let mut child = Command::new("open")
        .args(open_fallback_args(path))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let shown = path.display().to_string();
    std::thread::spawn(move || match child.wait() {
        Ok(status) if status.success() => {}
        _ => crate::notify::notify(&format!("Could not open the config file. Edit it at {shown}")),
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_args_keep_an_absolute_path_with_spaces_as_one_item() {
        let p = Path::new("/Users/me/My Config/-snapr config.toml");
        let args = open_fallback_args(p);
        assert_eq!(args, vec![OsString::from("-t"), OsString::from("/Users/me/My Config/-snapr config.toml")]);
    }

    #[test]
    fn fallback_args_never_let_a_relative_path_start_with_a_dash() {
        let args = open_fallback_args(Path::new("-n config.toml"));
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], OsString::from("-t"));
        assert!(!args[1].to_string_lossy().starts_with('-'), "{args:?}");
        assert!(Path::new(&args[1]).ends_with("-n config.toml"), "{args:?}");
    }

    #[test]
    fn default_config_text_parses_to_defaults() {
        let p = std::env::temp_dir().join(format!("snapr-defcfg-{}.toml", std::process::id()));
        std::fs::write(&p, DEFAULT_CONFIG).unwrap();
        let (cfg, warnings) = Config::load(&p);
        let _ = std::fs::remove_file(&p);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(cfg, Config::default());
    }
}
