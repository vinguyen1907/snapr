//! Pure state machine tying capture, selection, editing and export together.

use std::path::Path;

use chrono::NaiveDateTime;

use crate::config::Config;
use crate::editor::EditorController;
use crate::export::{encode_jpg, encode_png, quick_save_path, write_file};
use crate::history::Document;
use crate::platform::{EditorAction, Platform, PlatformError};
use crate::render::render;
use crate::types::{Image, Point, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Capturing,
    Selecting,
    Editing,
}

pub struct App<P: Platform> {
    platform: P,
    cfg: Config,
    clock: Box<dyn Fn() -> NaiveDateTime>,
    state: State,
    frozen: Option<(Image, f32)>,
    controller: Option<EditorController>,
}

impl<P: Platform> App<P> {
    pub fn new(platform: P, cfg: Config) -> Self {
        App {
            platform,
            cfg,
            clock: Box::new(|| chrono::Local::now().naive_local()),
            state: State::Idle,
            frozen: None,
            controller: None,
        }
    }

    pub fn with_clock(mut self, clock: Box<dyn Fn() -> NaiveDateTime>) -> Self {
        self.clock = clock;
        self
    }

    pub fn start(&mut self) {
        self.register_hotkey();
    }

    /// Replaces the config and re-registers the hotkey (notifying on failure like `start`).
    pub fn reload_config(&mut self, cfg: Config) {
        self.cfg = cfg;
        self.register_hotkey();
    }

    fn register_hotkey(&mut self) {
        match self.platform.register_hotkey(self.cfg.hotkey) {
            Ok(()) => {}
            Err(PlatformError::HotkeyTaken) => self.platform.notify(
                "The capture hotkey is already taken by another app. \
                 Change `hotkey` in config.toml and choose Reload Config from the menu.",
            ),
            Err(e) => self.platform.notify(&format!("Could not register the capture hotkey: {e}")),
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn platform(&self) -> &P {
        &self.platform
    }

    pub fn controller(&mut self) -> Option<&mut EditorController> {
        self.controller.as_mut()
    }

    #[cfg(test)]
    pub(crate) fn has_buffers(&self) -> bool {
        self.frozen.is_some() || self.controller.is_some()
    }

    pub fn on_hotkey(&mut self) {
        if self.state != State::Idle {
            return;
        }
        self.state = State::Capturing;
        match self.platform.capture_screen() {
            Ok((img, scale)) => {
                self.state = State::Selecting;
                self.platform.begin_selection(&img);
                self.frozen = Some((img, scale));
            }
            Err(PlatformError::PermissionDenied) => {
                self.state = State::Idle;
                self.platform.notify(
                    "snapr needs Screen Recording permission. Enable it in System Settings > \
                     Privacy & Security > Screen Recording, then restart snapr if it still \
                     does not work.",
                );
                self.platform.open_permission_settings();
            }
            Err(e) => {
                self.state = State::Idle;
                self.platform.notify(&e.to_string());
            }
        }
    }

    pub fn on_selection(&mut self, region: Option<Rect>) {
        if self.state != State::Selecting {
            return;
        }
        let Some(region) = region else {
            return self.reset();
        };
        let Some((frozen, scale)) = self.frozen.as_ref() else {
            return self.reset();
        };
        let scale = *scale;
        let normalised = Rect::from_points(
            Point { x: region.x, y: region.y },
            Point { x: region.x + region.w, y: region.y + region.h },
        );
        let bounds = Rect {
            x: 0.0,
            y: 0.0,
            w: frozen.width as f32 / scale,
            h: frozen.height as f32 / scale,
        };
        let region = normalised.clamp_to(bounds);
        if region.w * scale < 3.0 || region.h * scale < 3.0 {
            return self.reset();
        }
        let cropped = frozen.crop(region.scaled(scale));
        self.controller = Some(EditorController::new(Document::new(cropped, scale), &self.cfg));
        self.frozen = None;
        self.state = State::Editing;
        self.platform.open_editor(region);
    }

    pub fn on_action(&mut self, a: EditorAction) {
        if self.state != State::Editing {
            return;
        }
        let Some(controller) = self.controller.as_mut() else {
            return self.reset();
        };
        controller.commit_text();
        match a {
            EditorAction::Cancel => self.reset(),
            EditorAction::Copy => {
                let png = encode_png(&render_native(controller.document()));
                match self.platform.set_clipboard_png(&png) {
                    Ok(()) => self.reset(),
                    Err(e) => self.platform.notify(&format!("Could not copy to clipboard: {e}")),
                }
            }
            EditorAction::QuickSave => {
                let path = quick_save_path(&self.cfg.save_dir, (self.clock)());
                let png = encode_png(&render_native(controller.document()));
                self.finish_save(&path, &png);
            }
            EditorAction::SaveAs => {
                let name = quick_save_path(Path::new(""), (self.clock)());
                let name = name.to_string_lossy().into_owned();
                let Some(path) = self.platform.save_dialog(&name) else {
                    return;
                };
                let img = render_native(controller.document());
                let is_jpg = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
                let bytes = if is_jpg {
                    match encode_jpg(&img, 90) {
                        Ok(b) => b,
                        Err(e) => return self.platform.notify(&e.to_string()),
                    }
                } else {
                    encode_png(&img)
                };
                self.finish_save(&path, &bytes);
            }
        }
    }

    fn finish_save(&mut self, path: &Path, bytes: &[u8]) {
        match write_file(path, bytes) {
            Ok(()) => {
                self.platform.notify(&format!("Saved {}", path.display()));
                self.platform.file_saved(path);
                self.reset();
            }
            Err(e) => self.platform.notify(&e.to_string()),
        }
    }

    /// Closes every window, drops all buffers and returns to Idle.
    fn reset(&mut self) {
        self.platform.close_all_windows();
        self.frozen = None;
        self.controller = None;
        self.state = State::Idle;
    }
}

fn render_native(doc: &Document) -> Image {
    render(doc, doc.scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{Modifiers, Tool};
    use crate::fake_platform::FakePlatform;
    use chrono::NaiveDate;
    use std::path::PathBuf;

    fn fixed_now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, 22).unwrap().and_hms_opt(14, 3, 9).unwrap()
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    fn app_with(fp: FakePlatform, cfg: Config) -> App<FakePlatform> {
        App::new(fp, cfg).with_clock(Box::new(fixed_now))
    }

    /// 100x80 point display at scale 1.
    fn app() -> App<FakePlatform> {
        app_with(FakePlatform::new(100, 80, 1.0), Config::default())
    }

    #[test]
    fn saved_files_are_reported_once_and_failures_are_not() {
        let dir = unique_dir("saved");
        let mut a = app_with(
            FakePlatform::new(100, 80, 1.0),
            Config { save_dir: dir.clone(), ..Config::default() },
        );
        to_editing(&mut a, rect(10.0, 10.0, 40.0, 30.0));
        a.on_action(EditorAction::QuickSave);
        let saved = a.platform().saved_files.borrow().clone();
        assert_eq!(saved.len(), 1);
        assert!(saved[0].starts_with(&dir) && saved[0].exists());
        let _ = std::fs::remove_dir_all(&dir);

        let mut a = app_with(
            FakePlatform::new(100, 80, 1.0),
            Config { save_dir: "/dev/null/nope".into(), ..Config::default() },
        );
        to_editing(&mut a, rect(10.0, 10.0, 40.0, 30.0));
        a.on_action(EditorAction::QuickSave);
        assert!(a.platform().saved_files.borrow().is_empty());
    }

    fn to_editing(a: &mut App<FakePlatform>, r: Rect) {
        a.on_hotkey();
        a.on_selection(Some(r));
        assert_eq!(a.state(), State::Editing);
    }

    fn unique_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "snapr-app-test-{}-{}-{}",
            tag,
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ))
    }

    fn decode_png_dims(bytes: &[u8]) -> (u32, u32) {
        let dec = png::Decoder::new(bytes);
        let r = dec.read_info().expect("valid png");
        (r.info().width, r.info().height)
    }

    #[test]
    fn hotkey_in_idle_captures_and_starts_selection() {
        let mut a = app();
        assert_eq!(a.state(), State::Idle);
        a.on_hotkey();
        assert_eq!(a.state(), State::Selecting);
        assert_eq!(a.platform().capture_count.get(), 1);
        assert_eq!(a.platform().begin_selection_count.get(), 1);
    }

    #[test]
    fn hotkey_ignored_when_not_idle() {
        let mut a = app();
        a.on_hotkey();
        for _ in 0..10 {
            a.on_hotkey();
        }
        assert_eq!(a.state(), State::Selecting);
        assert_eq!(a.platform().capture_count.get(), 1);
        a.on_selection(Some(rect(10.0, 10.0, 40.0, 30.0)));
        for _ in 0..10 {
            a.on_hotkey();
        }
        assert_eq!(a.state(), State::Editing);
        assert_eq!(a.platform().capture_count.get(), 1);
        assert_eq!(a.platform().begin_selection_count.get(), 1);
    }

    #[test]
    fn permission_denied_notifies_and_opens_settings_and_stays_idle() {
        let fp = FakePlatform::new(100, 80, 1.0);
        *fp.capture_result.borrow_mut() = Err(PlatformError::PermissionDenied);
        let mut a = app_with(fp, Config::default());
        a.on_hotkey();
        assert_eq!(a.state(), State::Idle);
        assert_eq!(a.platform().permission_opens.get(), 1);
        let n = a.platform().notifications.borrow();
        assert_eq!(n.len(), 1);
        assert!(n[0].contains("Screen Recording"));
        assert!(n[0].contains("restart"));
        assert_eq!(a.platform().begin_selection_count.get(), 0);
        drop(n);
        assert!(!a.has_buffers());
    }

    #[test]
    fn other_capture_error_notifies_text_and_stays_idle() {
        let fp = FakePlatform::new(100, 80, 1.0);
        *fp.capture_result.borrow_mut() = Err(PlatformError::Other("boom".into()));
        let mut a = app_with(fp, Config::default());
        a.on_hotkey();
        assert_eq!(a.state(), State::Idle);
        assert_eq!(a.platform().permission_opens.get(), 0);
        assert!(a.platform().notifications.borrow()[0].contains("boom"));
    }

    #[test]
    fn selection_smaller_than_3x3_cancels_to_idle() {
        let mut a = app();
        a.on_hotkey();
        a.on_selection(Some(rect(10.0, 10.0, 2.0, 40.0)));
        assert_eq!(a.state(), State::Idle);
        assert_eq!(a.platform().closed_count.get(), 1);
        assert!(a.platform().opened_editors.borrow().is_empty());
        assert!(!a.has_buffers());
        assert!(a.controller().is_none());

        // 2x2 points at scale 2.0 is 4x4 pixels: allowed.
        let mut b = app_with(FakePlatform::new(200, 160, 2.0), Config::default());
        b.on_hotkey();
        b.on_selection(Some(rect(10.0, 10.0, 2.0, 2.0)));
        assert_eq!(b.state(), State::Editing);
        // 1 point at scale 2.0 is 2 pixels: too small.
        let mut c = app_with(FakePlatform::new(200, 160, 2.0), Config::default());
        c.on_hotkey();
        c.on_selection(Some(rect(10.0, 10.0, 1.0, 30.0)));
        assert_eq!(c.state(), State::Idle);
    }

    #[test]
    fn selection_none_cancels_to_idle() {
        let mut a = app();
        a.on_hotkey();
        a.on_selection(None);
        assert_eq!(a.state(), State::Idle);
        assert_eq!(a.platform().closed_count.get(), 1);
        assert!(!a.has_buffers());
    }

    #[test]
    fn reverse_and_out_of_bounds_selection_is_normalised_and_clamped() {
        // Reverse drag from (50,50) to (20,30) at scale 1.
        let mut a = app();
        a.on_hotkey();
        a.on_selection(Some(rect(50.0, 50.0, -30.0, -20.0)));
        assert_eq!(a.state(), State::Editing);
        assert_eq!(a.platform().opened_editors.borrow()[0], rect(20.0, 30.0, 30.0, 20.0));
        let base = &a.controller().unwrap().document().base;
        assert_eq!((base.width, base.height), (30, 20));

        // Past the display edges at scale 2.0 (display is 100x80 points).
        let mut b = app_with(FakePlatform::new(200, 160, 2.0), Config::default());
        b.on_hotkey();
        b.on_selection(Some(rect(-10.0, 70.0, 50.0, 30.0)));
        assert_eq!(b.state(), State::Editing);
        assert_eq!(b.platform().opened_editors.borrow()[0], rect(0.0, 70.0, 40.0, 10.0));
        let base = &b.controller().unwrap().document().base;
        assert_eq!((base.width, base.height), (80, 20));

        // Entirely off-display: empty after clamping, so cancel.
        let mut c = app();
        c.on_hotkey();
        c.on_selection(Some(rect(150.0, 10.0, 20.0, 20.0)));
        assert_eq!(c.state(), State::Idle);
    }

    #[test]
    fn valid_selection_moves_to_editing_and_opens_editor_at_region() {
        let mut a = app_with(FakePlatform::new(200, 160, 2.0), Config::default());
        a.on_hotkey();
        a.on_selection(Some(rect(10.0, 10.0, 40.0, 30.0)));
        assert_eq!(a.state(), State::Editing);
        assert_eq!(*a.platform().opened_editors.borrow(), vec![rect(10.0, 10.0, 40.0, 30.0)]);
        let doc = a.controller().unwrap().document();
        assert_eq!((doc.base.width, doc.base.height), (80, 60));
        assert_eq!(doc.scale, 2.0);
        // Frozen full-display image is dropped; only the controller remains.
        assert!(a.frozen.is_none());
        assert!(a.controller().is_some());
    }

    #[test]
    fn selection_ignored_when_not_selecting() {
        let mut a = app();
        a.on_selection(Some(rect(10.0, 10.0, 40.0, 30.0)));
        assert_eq!(a.state(), State::Idle);
        assert!(a.platform().opened_editors.borrow().is_empty());
        assert_eq!(a.platform().closed_count.get(), 0);
        to_editing(&mut a, rect(10.0, 10.0, 40.0, 30.0));
        a.on_selection(None);
        assert_eq!(a.state(), State::Editing);
        assert_eq!(a.platform().opened_editors.borrow().len(), 1);
    }

    #[test]
    fn copy_action_encodes_png_sets_clipboard_and_returns_to_idle_dropping_buffers() {
        let mut a = app_with(FakePlatform::new(200, 160, 2.0), Config::default());
        to_editing(&mut a, rect(10.0, 10.0, 40.0, 30.0));
        a.on_action(EditorAction::Copy);
        assert_eq!(a.state(), State::Idle);
        let clip = a.platform().clipboard.borrow();
        assert_eq!(clip.len(), 1);
        assert_eq!(decode_png_dims(&clip[0]), (80, 60));
        drop(clip);
        assert_eq!(a.platform().closed_count.get(), 1);
        assert!(a.controller().is_none());
        assert!(!a.has_buffers());
    }

    #[test]
    fn copy_failure_notifies_and_stays_in_editing() {
        let fp = FakePlatform::new(100, 80, 1.0);
        *fp.clipboard_result.borrow_mut() = Err(PlatformError::Other("pasteboard busy".into()));
        let mut a = app_with(fp, Config::default());
        to_editing(&mut a, rect(10.0, 10.0, 40.0, 30.0));
        a.on_action(EditorAction::Copy);
        assert_eq!(a.state(), State::Editing);
        assert!(a.platform().notifications.borrow()[0].contains("pasteboard busy"));
        assert_eq!(a.platform().closed_count.get(), 0);
        assert!(a.controller().is_some());
    }

    #[test]
    fn quick_save_writes_file_notifies_path_and_closes() {
        let dir = unique_dir("quick");
        let cfg = Config { save_dir: dir.clone(), ..Config::default() };
        let mut a = app_with(FakePlatform::new(100, 80, 1.0), cfg);
        to_editing(&mut a, rect(10.0, 10.0, 40.0, 30.0));
        a.on_action(EditorAction::QuickSave);
        assert_eq!(a.state(), State::Idle);
        let path = dir.join("snapr-2026-11-22-14.03.09.png");
        assert!(path.exists());
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(decode_png_dims(&bytes), (40, 30));
        let n = a.platform().notifications.borrow();
        assert_eq!(n.len(), 1);
        assert!(n[0].contains(&path.display().to_string()));
        drop(n);
        assert_eq!(a.platform().closed_count.get(), 1);
        assert!(!a.has_buffers());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_save_failure_notifies_and_stays_in_editing() {
        let dir = unique_dir("quickfail");
        std::fs::create_dir_all(&dir).unwrap();
        let blocker = dir.join("not-a-dir");
        std::fs::write(&blocker, b"x").unwrap();
        let cfg = Config { save_dir: blocker.join("sub"), ..Config::default() };
        let mut a = app_with(FakePlatform::new(100, 80, 1.0), cfg);
        to_editing(&mut a, rect(10.0, 10.0, 40.0, 30.0));
        a.on_action(EditorAction::QuickSave);
        assert_eq!(a.state(), State::Editing);
        let n = a.platform().notifications.borrow();
        assert_eq!(n.len(), 1);
        assert!(n[0].contains("Could not save"));
        drop(n);
        assert_eq!(a.platform().closed_count.get(), 0);
        assert!(a.controller().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_as_cancelled_dialog_stays_in_editing() {
        let mut a = app();
        to_editing(&mut a, rect(10.0, 10.0, 40.0, 30.0));
        a.on_action(EditorAction::SaveAs);
        assert_eq!(a.state(), State::Editing);
        assert_eq!(*a.platform().dialog_names.borrow(), vec!["snapr-2026-11-22-14.03.09.png".to_string()]);
        assert!(a.platform().notifications.borrow().is_empty());
        assert_eq!(a.platform().closed_count.get(), 0);
    }

    fn save_as_to(name: &str) -> (Vec<u8>, PathBuf) {
        let dir = unique_dir("saveas");
        let target = dir.join(name);
        let fp = FakePlatform::new(100, 80, 1.0);
        *fp.save_dialog_result.borrow_mut() = Some(target.clone());
        let mut a = app_with(fp, Config::default());
        to_editing(&mut a, rect(10.0, 10.0, 40.0, 30.0));
        a.on_action(EditorAction::SaveAs);
        assert_eq!(a.state(), State::Idle);
        assert!(a.platform().notifications.borrow()[0].contains(&target.display().to_string()));
        assert!(!a.has_buffers());
        let bytes = std::fs::read(&target).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        (bytes, target)
    }

    #[test]
    fn save_as_jpg_extension_writes_jpeg() {
        for name in ["shot.jpg", "shot.JPEG"] {
            let (bytes, _) = save_as_to(name);
            assert_eq!(&bytes[..2], &[0xFF, 0xD8], "{name}");
        }
    }

    #[test]
    fn save_as_unknown_extension_writes_png() {
        for name in ["shot.png", "shot.bmp", "shot"] {
            let (bytes, _) = save_as_to(name);
            assert_eq!(&bytes[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A], "{name}");
            assert_eq!(decode_png_dims(&bytes), (40, 30));
        }
    }

    #[test]
    fn cancel_returns_to_idle() {
        let mut a = app();
        to_editing(&mut a, rect(10.0, 10.0, 40.0, 30.0));
        a.on_action(EditorAction::Cancel);
        assert_eq!(a.state(), State::Idle);
        assert_eq!(a.platform().closed_count.get(), 1);
        assert!(!a.has_buffers());
        assert!(a.controller().is_none());
    }

    #[test]
    fn action_ignored_when_not_editing() {
        let mut a = app();
        a.on_action(EditorAction::Copy);
        a.on_action(EditorAction::Cancel);
        assert_eq!(a.state(), State::Idle);
        assert_eq!(a.platform().closed_count.get(), 0);
        assert!(a.platform().clipboard.borrow().is_empty());
    }

    #[test]
    fn pending_text_is_committed_before_copy() {
        let run = |with_text: bool| -> Vec<u8> {
            let mut a = app();
            to_editing(&mut a, rect(10.0, 10.0, 60.0, 40.0));
            if with_text {
                let c = a.controller().unwrap();
                c.set_tool(Tool::Text);
                c.pointer_down(Point { x: 5.0, y: 5.0 }, Modifiers::default());
                c.text_input("HELLO");
                assert!(c.document().shapes.is_empty(), "text still pending");
            }
            a.on_action(EditorAction::Copy);
            assert_eq!(a.state(), State::Idle);
            let png = a.platform().clipboard.borrow()[0].clone();
            png
        };
        let plain = run(false);
        let texted = run(true);
        assert_ne!(plain, texted, "committed text must change the rendered PNG");
    }

    #[test]
    fn start_registers_hotkey() {
        let mut a = app();
        a.start();
        assert_eq!(*a.platform().hotkeys.borrow(), vec![Config::default().hotkey]);
        assert!(a.platform().notifications.borrow().is_empty());
    }

    #[test]
    fn start_notifies_when_hotkey_taken() {
        let fp = FakePlatform::new(100, 80, 1.0);
        *fp.hotkey_result.borrow_mut() = Err(PlatformError::HotkeyTaken);
        let mut a = app_with(fp, Config::default());
        a.start();
        let n = a.platform().notifications.borrow();
        assert_eq!(n.len(), 1);
        assert!(n[0].contains("taken"));
        assert!(n[0].contains("config.toml"));
        assert!(n[0].contains("Reload Config"), "{}", n[0]);
        assert!(!n[0].contains("restart"), "{}", n[0]);
        drop(n);
        // App still runs.
        a.on_hotkey();
        assert_eq!(a.state(), State::Selecting);
    }

    #[test]
    fn reload_config_registers_new_hotkey_and_notifies_when_taken() {
        let mut a = app();
        a.start();
        let new = Config { hotkey: crate::config::Hotkey::parse("ctrl+alt+x").unwrap(), ..Config::default() };
        a.reload_config(new.clone());
        assert_eq!(a.platform().hotkeys.borrow().last(), Some(&new.hotkey));
        assert!(a.platform().notifications.borrow().is_empty());
        *a.platform().hotkey_result.borrow_mut() = Err(PlatformError::HotkeyTaken);
        a.reload_config(new);
        assert_eq!(a.platform().hotkeys.borrow().len(), 3);
        assert!(a.platform().notifications.borrow()[0].contains("taken"));
    }
}
