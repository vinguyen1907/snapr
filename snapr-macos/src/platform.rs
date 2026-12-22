//! `Platform` implementation for macOS.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use snapr_core::app::App;
use snapr_core::platform::{EditorAction, Platform, PlatformError};
use snapr_core::{Hotkey, Image, Rect};

use crate::capture::{self, DisplayInfo};
use crate::editor::EditorWindow;
use crate::overlay::Overlay;

pub struct MacPlatform {
    /// The display of the last capture, used to place the overlay (and later the editor).
    display: RefCell<Option<DisplayInfo>>,
    overlay: RefCell<Option<Overlay>>,
    editor: RefCell<Option<EditorWindow>>,
    /// Configured save directory: the Save As panel opens here.
    save_dir: RefCell<PathBuf>,
}

impl MacPlatform {
    pub fn new(save_dir: PathBuf) -> Self {
        MacPlatform {
            save_dir: RefCell::new(save_dir),
            display: RefCell::new(None),
            overlay: RefCell::new(None),
            editor: RefCell::new(None),
        }
    }

    /// Called on config reload alongside `App::reload_config`.
    pub fn set_save_dir(&self, dir: PathBuf) {
        *self.save_dir.borrow_mut() = dir;
    }
}

/// Runs `f` on the `App`. Always called from a fresh main-queue turn (never from inside an
/// `App` method). If the `App` cell is unexpectedly busy, retry once on the next main-queue
/// turn, then give up with a log line naming `what`.
fn deliver<F>(f: F, what: &'static str, retry: bool)
where
    F: Fn(&mut App<MacPlatform>) + Send + 'static,
{
    if crate::try_with_app(&f) {
        return;
    }
    if retry {
        DispatchQueue::main().exec_async(move || deliver(f, what, false));
    } else {
        eprintln!("snapr: app busy, {what} dropped");
    }
}

/// Hands a selection result to `App::on_selection` (see [`deliver`]).
fn deliver_selection(region: Option<Rect>) {
    deliver(move |app| app.on_selection(region), "selection result", true);
}

/// Reports `region` later, from the main queue (callers may be inside an `App` method).
fn deliver_selection_later(region: Option<Rect>) {
    DispatchQueue::main().exec_async(move || deliver_selection(region));
}

/// Hands an editor action to `App::on_action` (see [`deliver`]).
fn deliver_action(action: EditorAction) {
    deliver(move |app| app.on_action(action), "editor action", true);
}

impl Platform for MacPlatform {
    fn register_hotkey(&self, h: Hotkey) -> Result<(), PlatformError> {
        let r = crate::hotkey::register(crate::hotkey::Slot::Capture, h);
        crate::menubar::set_warning(r.is_err());
        r
    }

    fn capture_screen(&self) -> Result<(Image, f32), PlatformError> {
        let (image, info) = capture::capture_display_under_cursor()?;
        *self.display.borrow_mut() = Some(info);
        Ok((image, info.scale))
    }

    fn begin_selection(&self, frozen: &Image) {
        // Called from inside `App::on_hotkey`: results must never be delivered synchronously.
        let Some(info) = *self.display.borrow() else {
            eprintln!("snapr: no captured display to select on");
            return deliver_selection_later(None);
        };
        let previous = self.overlay.borrow_mut().take();
        drop(previous); // closes any stale overlay without reporting
        match Overlay::show(frozen, info, Box::new(deliver_selection)) {
            Ok(overlay) => *self.overlay.borrow_mut() = Some(overlay),
            Err(e) => {
                eprintln!("snapr: could not show the selection overlay: {e}");
                deliver_selection_later(None);
            }
        }
    }

    fn open_editor(&self, region_on_screen: Rect) {
        // Called from inside `App::on_selection`: must not touch the `App`, and any result
        // must be delivered later. The overlay (already hidden) and its image go first.
        let overlay = self.overlay.borrow_mut().take();
        drop(overlay);
        let previous = self.editor.borrow_mut().take();
        drop(previous);
        let Some(info) = *self.display.borrow() else {
            eprintln!("snapr: no captured display to edit on");
            return DispatchQueue::main().exec_async(|| deliver_action(EditorAction::Cancel));
        };
        match EditorWindow::open(region_on_screen, info, Box::new(deliver_action)) {
            Ok(editor) => *self.editor.borrow_mut() = Some(editor),
            Err(e) => {
                eprintln!("snapr: could not open the editor: {e}");
                DispatchQueue::main().exec_async(|| deliver_action(EditorAction::Cancel));
            }
        }
    }

    fn close_all_windows(&self) {
        let overlay = self.overlay.borrow_mut().take();
        let editor = self.editor.borrow_mut().take();
        let closed_any = overlay.is_some() || editor.is_some();
        // Dropping closes the windows without reporting and frees their images.
        drop(editor);
        drop(overlay);
        *self.display.borrow_mut() = None;
        if closed_any {
            // Back to idle with no windows: hand focus back to the previously active app.
            if let Some(mtm) = MainThreadMarker::new() {
                NSApplication::sharedApplication(mtm).hide(None);
            }
        }
    }

    fn set_clipboard_png(&self, png: &[u8]) -> Result<(), PlatformError> {
        crate::clipboard::set_png(png)
    }

    fn save_dialog(&self, suggested_name: &str) -> Option<PathBuf> {
        let dir = self.save_dir.borrow().clone();
        crate::dialogs::save_as(suggested_name, &dir).map(crate::dialogs::ensure_extension)
    }

    fn notify(&self, msg: &str) {
        crate::notify::notify(msg);
    }

    fn file_saved(&self, path: &Path) {
        crate::notch::add_file(path);
    }

    fn open_permission_settings(&self) {
        crate::menubar::open_url(
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        );
    }
}
