//! The OS abstraction the app state machine drives. No OS code lives in this crate.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::config::Hotkey;
use crate::types::{Image, Rect};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformError {
    PermissionDenied,
    HotkeyTaken,
    Other(String),
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlatformError::PermissionDenied => f.write_str("Permission denied"),
            PlatformError::HotkeyTaken => f.write_str("Hotkey is already taken"),
            PlatformError::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for PlatformError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorAction {
    Copy,
    QuickSave,
    SaveAs,
    Cancel,
}

/// All methods take `&self`; implementations use interior mutability.
///
/// # Re-entrancy contract
///
/// `App` calls these methods while it is itself mutably borrowed (from inside
/// `on_hotkey`, `on_selection`, `on_action`, `start` and `reload_config`). In particular
/// `begin_selection`, `open_editor`, `close_all_windows`, `notify`, `set_clipboard_png` and
/// `save_dialog` (and also `register_hotkey`, `capture_screen` and
/// `open_permission_settings`) run under that borrow.
///
/// Implementations must therefore NEVER call back into `App` synchronously from any of
/// these methods. Results that feed the state machine (a selection region, an editor
/// action) are delivered later, from a fresh main-loop turn, once the borrow has ended.
/// `save_dialog` may run a modal loop; events arriving during it must be dropped or
/// retried, not delivered into the borrowed `App`.
///
/// `close_all_windows` must be idempotent: calling it with nothing open (or twice in a
/// row) is a harmless no-op.
pub trait Platform {
    fn register_hotkey(&self, h: Hotkey) -> Result<(), PlatformError>;
    /// Returns the captured display and its scale (image pixel width / display width in points).
    fn capture_screen(&self) -> Result<(Image, f32), PlatformError>;
    fn begin_selection(&self, frozen: &Image);
    /// `region_on_screen` is in display-local points.
    fn open_editor(&self, region_on_screen: Rect);
    fn close_all_windows(&self);
    fn set_clipboard_png(&self, png: &[u8]) -> Result<(), PlatformError>;
    fn save_dialog(&self, suggested_name: &str) -> Option<PathBuf>;
    fn notify(&self, msg: &str);
    /// A screenshot was written to `path`. Same re-entrancy rules as the other methods.
    fn file_saved(&self, _path: &Path) {}
    fn open_permission_settings(&self);
}
