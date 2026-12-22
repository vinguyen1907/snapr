//! Recording `Platform` double for tests.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use crate::config::Hotkey;
use crate::platform::{Platform, PlatformError};
use crate::types::{Image, Rect};

pub struct FakePlatform {
    pub capture_result: RefCell<Result<(Image, f32), PlatformError>>,
    pub clipboard_result: RefCell<Result<(), PlatformError>>,
    pub save_dialog_result: RefCell<Option<PathBuf>>,
    pub hotkey_result: RefCell<Result<(), PlatformError>>,

    pub capture_count: Cell<usize>,
    pub begin_selection_count: Cell<usize>,
    pub opened_editors: RefCell<Vec<Rect>>,
    pub closed_count: Cell<usize>,
    pub clipboard: RefCell<Vec<Vec<u8>>>,
    pub notifications: RefCell<Vec<String>>,
    pub permission_opens: Cell<usize>,
    pub hotkeys: RefCell<Vec<Hotkey>>,
    pub dialog_names: RefCell<Vec<String>>,
    pub saved_files: RefCell<Vec<PathBuf>>,
}

impl FakePlatform {
    /// Capture succeeds with a `w_px` x `h_px` image at `scale`.
    pub fn new(w_px: u32, h_px: u32, scale: f32) -> FakePlatform {
        let mut rgba = Vec::with_capacity((w_px * h_px * 4) as usize);
        for y in 0..h_px {
            for x in 0..w_px {
                rgba.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, 128, 255]);
            }
        }
        FakePlatform {
            capture_result: RefCell::new(Ok((Image { width: w_px, height: h_px, rgba }, scale))),
            clipboard_result: RefCell::new(Ok(())),
            save_dialog_result: RefCell::new(None),
            hotkey_result: RefCell::new(Ok(())),
            capture_count: Cell::new(0),
            begin_selection_count: Cell::new(0),
            opened_editors: RefCell::new(Vec::new()),
            closed_count: Cell::new(0),
            clipboard: RefCell::new(Vec::new()),
            notifications: RefCell::new(Vec::new()),
            permission_opens: Cell::new(0),
            hotkeys: RefCell::new(Vec::new()),
            dialog_names: RefCell::new(Vec::new()),
            saved_files: RefCell::new(Vec::new()),
        }
    }
}

impl Platform for FakePlatform {
    fn register_hotkey(&self, h: Hotkey) -> Result<(), PlatformError> {
        self.hotkeys.borrow_mut().push(h);
        self.hotkey_result.borrow().clone()
    }
    fn capture_screen(&self) -> Result<(Image, f32), PlatformError> {
        self.capture_count.set(self.capture_count.get() + 1);
        self.capture_result.borrow().clone()
    }
    fn begin_selection(&self, _frozen: &Image) {
        self.begin_selection_count.set(self.begin_selection_count.get() + 1);
    }
    fn open_editor(&self, region_on_screen: Rect) {
        self.opened_editors.borrow_mut().push(region_on_screen);
    }
    fn close_all_windows(&self) {
        self.closed_count.set(self.closed_count.get() + 1);
    }
    fn set_clipboard_png(&self, png: &[u8]) -> Result<(), PlatformError> {
        let r = self.clipboard_result.borrow().clone();
        if r.is_ok() {
            self.clipboard.borrow_mut().push(png.to_vec());
        }
        r
    }
    fn save_dialog(&self, suggested_name: &str) -> Option<PathBuf> {
        self.dialog_names.borrow_mut().push(suggested_name.to_string());
        self.save_dialog_result.borrow().clone()
    }
    fn notify(&self, msg: &str) {
        self.notifications.borrow_mut().push(msg.to_string());
    }
    fn file_saved(&self, path: &Path) {
        self.saved_files.borrow_mut().push(path.to_path_buf());
    }
    fn open_permission_settings(&self) {
        self.permission_opens.set(self.permission_opens.get() + 1);
    }
}
