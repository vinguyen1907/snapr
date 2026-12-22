//! The miniapps on the notch: Drop box, Clipboard and Timer, plus a capture button.
//!
//! One controller ([`Ctl`]) lives in a thread-local on the main thread. It never holds a
//! `RefCell` borrow across a call that can run AppKit callbacks, and it never touches the
//! `App` synchronously (`add_file` runs under the `App` borrow).

#[cfg(debug_assertions)]
pub mod debug;
mod draw;
mod panel;
mod paste;
mod pasteboard;
mod sensors;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplicationDidChangeScreenParametersNotification, NSEvent, NSImage, NSPasteboard, NSScreen,
    NSSound, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    ns_string, NSNotification, NSNotificationCenter, NSRunLoop, NSRunLoopCommonModes, NSTimer,
};
use snapr_core::app::State;
use snapr_core::notch::layout::{self, Hit, Notch};
use snapr_core::notch::stats::Stats;
use snapr_core::notch::{timer, ClipKind, Event, Model, Tab};
use snapr_core::{Config, Point};

use crate::hotkey::{self, Slot};
use panel::{NotchPanel, NotchView, Part};

const KEY_RETURN: u16 = 36;
const KEY_ENTER: u16 = 76;
const KEY_ESCAPE: u16 = 53;
const KEY_DOWN: u16 = 125;
const KEY_UP: u16 = 126;

const OPEN_DELAY: Duration = Duration::from_millis(120);
const CLOSE_DELAY: Duration = Duration::from_millis(350);
const COPIED_FOR: Duration = Duration::from_millis(900);
const ANIMATION: Duration = Duration::from_millis(220);
const FRAME: f64 = 1.0 / 120.0;
/// Housekeeping interval: clipboard polling, and the countdown while a timer runs.
const TICK_IDLE: f64 = 0.6;
const TICK_TIMER: f64 = 0.2;
const TICK_MONITOR: f64 = 0.5;
/// Time between system readings with the Monitor on screen, and otherwise (CPU only).
const SAMPLE_VISIBLE: Duration = Duration::from_millis(950);
const SAMPLE_HIDDEN: Duration = Duration::from_secs(2);

thread_local! {
    static CTL: RefCell<Option<Rc<Ctl>>> = const { RefCell::new(None) };
}

/// Runs `f` on the controller if the notch is on. The cell is not borrowed during `f`.
fn with(f: impl FnOnce(&Ctl)) {
    if let Some(c) = CTL.with(|c| c.borrow().clone()) {
        f(&c);
    }
}

/// Wall-clock time, so a countdown keeps counting while the Mac sleeps.
fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

fn after(delay: Duration, f: fn(&Ctl)) {
    if let Ok(when) = DispatchTime::try_from(delay) {
        let _ = DispatchQueue::main().after(when, move || with(f));
    }
}

/// Repeats `f` every `secs`, also while menus or drags track the mouse.
fn repeating(secs: f64, f: fn(&Ctl)) -> Retained<NSTimer> {
    let block = RcBlock::new(move |_: NonNull<NSTimer>| with(f));
    // SAFETY: scheduled on the main run loop, so the block runs on the main thread.
    let t = unsafe { NSTimer::timerWithTimeInterval_repeats_block(secs, true, &block) };
    t.setTolerance(secs * 0.1);
    // SAFETY: immutable framework constant.
    unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes) };
    t
}

/// Turns the notch on or off and applies the clipboard settings. Main thread only.
pub fn configure(cfg: &Config) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if cfg.notch && cfg.clipboard_history {
        if let Err(e) = hotkey::register(Slot::Clipboard, cfg.clipboard_hotkey) {
            crate::notify::notify(&format!(
                "Could not register the clipboard hotkey ({e}). \
                 Change `clipboard_hotkey` in config.toml and choose Reload Config from the menu."
            ));
        }
    } else {
        hotkey::unregister(Slot::Clipboard);
    }
    if !cfg.notch {
        let old = CTL.with(|c| c.borrow_mut().take());
        drop(old);
        return;
    }
    if CTL.with(|c| c.borrow().is_none()) {
        let ctl = Rc::new(Ctl::new(mtm));
        CTL.with(|c| *c.borrow_mut() = Some(ctl));
        observe_screens();
        with(|c| {
            c.place();
            c.panel.orderFrontRegardless();
            c.retune();
        });
    }
    with(|c| c.set_clipboard_enabled(cfg.clipboard_history));
}

/// Opens the Clipboard for keyboard use, or closes it if it is already open that way.
/// Ignored during a capture, whose windows need the keyboard.
pub fn toggle_clipboard() {
    let mut idle = false;
    crate::with_app(|app| idle = app.state() == State::Idle);
    if idle {
        with(Ctl::toggle_clipboard);
    }
}

/// Adds a file to the Drop box (no-op when the notch is off).
pub fn add_file(path: &Path) {
    with(|c| c.add_files(&[path.to_path_buf()]));
}

fn observe_screens() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    if DONE.replace(true) {
        return;
    }
    let block = RcBlock::new(|_: NonNull<NSNotification>| with(Ctl::place));
    // SAFETY: AppKit posts this on the main thread; the observer stays for the process.
    unsafe {
        let _ = NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
            None,
            &block,
        );
    }
}

/// The display to live on (the one with a notch, else the primary) and its notch.
fn find_notch(mtm: MainThreadMarker) -> Option<(CGRect, Notch)> {
    let screens = NSScreen::screens(mtm);
    for s in screens.iter() {
        let (top, f) = (s.safeAreaInsets().top, s.frame());
        let (l, r) = (s.auxiliaryTopLeftArea().size.width, s.auxiliaryTopRightArea().size.width);
        if top > 0.0 && l > 0.0 && r > 0.0 {
            let w = (f.size.width - l - r) as f32;
            return Some((f, Notch { w, h: top as f32, real: true }));
        }
    }
    screens.firstObject().map(|s| (s.frame(), Notch::VIRTUAL))
}

pub struct Ctl {
    mtm: MainThreadMarker,
    panel: Retained<NotchPanel>,
    view: Retained<NotchView>,
    model: RefCell<Model>,
    notch: Cell<Notch>,
    screen: Cell<CGRect>,
    open: Cell<bool>,
    /// 0 collapsed, 1 expanded; `anim` holds the start value and time.
    progress: Cell<f32>,
    anim: Cell<Option<(f32, Instant)>>,
    anim_timer: RefCell<Option<Retained<NSTimer>>>,
    tick_timer: RefCell<Option<(f64, Retained<NSTimer>)>>,
    hover: Cell<Option<Hit>>,
    /// Opened with the hotkey: the panel has the keyboard and ignores where the pointer is.
    /// The selected row is `hover`.
    keyboard: Cell<bool>,
    left_at: Cell<Option<Instant>>,
    drag_over: Cell<bool>,
    dragging_out: Cell<bool>,
    clip_enabled: Cell<bool>,
    clip_blocked: Cell<bool>,
    change_count: Cell<isize>,
    copied: Cell<Option<u64>>,
    shown_time: RefCell<String>,
    /// Pointer position in panel coordinates, for the chart readout.
    pointer: Cell<Point>,
    cpu: RefCell<sensors::Cpu>,
    /// Started the first time the Monitor is shown.
    reader: OnceCell<sensors::Reader>,
    /// A reading is under way.
    reading: Cell<bool>,
    sampled_at: Cell<Option<Instant>>,
    /// Icon and size of each held file.
    icons: RefCell<HashMap<PathBuf, (Retained<NSImage>, String)>>,
    thumbs: RefCell<HashMap<u64, Retained<NSImage>>>,
}

impl Drop for Ctl {
    fn drop(&mut self) {
        if let Some(t) = self.anim_timer.take() {
            t.invalidate();
        }
        if let Some((_, t)) = self.tick_timer.take() {
            t.invalidate();
        }
        self.panel.orderOut(None);
        self.panel.close();
    }
}

impl Ctl {
    fn new(mtm: MainThreadMarker) -> Ctl {
        let (panel, view) = panel::create(mtm);
        Ctl {
            mtm,
            panel,
            view,
            model: RefCell::default(),
            notch: Cell::new(Notch::VIRTUAL),
            screen: Cell::new(CGRect::ZERO),
            open: Cell::new(false),
            progress: Cell::new(0.0),
            anim: Cell::new(None),
            anim_timer: RefCell::default(),
            tick_timer: RefCell::default(),
            hover: Cell::new(None),
            keyboard: Cell::new(false),
            left_at: Cell::new(None),
            drag_over: Cell::new(false),
            dragging_out: Cell::new(false),
            clip_enabled: Cell::new(false),
            clip_blocked: Cell::new(false),
            change_count: Cell::new(0),
            copied: Cell::new(None),
            shown_time: RefCell::default(),
            pointer: Cell::new(Point { x: 0.0, y: 0.0 }),
            cpu: RefCell::default(),
            reader: OnceCell::new(),
            reading: Cell::new(false),
            sampled_at: Cell::new(None),
            icons: RefCell::default(),
            thumbs: RefCell::default(),
        }
    }

    // ---- Geometry and animation ----

    fn place(&self) {
        let Some((screen, notch)) = find_notch(self.mtm) else { return };
        self.screen.set(screen);
        self.notch.set(notch);
        self.apply_frame();
    }

    fn progress(&self) -> f32 {
        self.progress.get()
    }

    /// Sizes the window for the current progress, hanging from the top of the screen.
    fn apply_frame(&self) {
        let (n, p) = (self.notch.get(), self.progress.get());
        let (cw, ch) = layout::collapsed_size(&self.model.borrow(), n);
        let (ew, eh) = layout::expanded_size(n);
        // Whole points, with a width of the same parity as the screen, keep edges sharp.
        let w = f64::from(cw + (ew - cw) * p).round();
        let h = f64::from(ch + (eh - ch) * p).round();
        let s = self.screen.get();
        let x = s.origin.x + ((s.size.width - w) / 2.0 * 2.0).round() / 2.0;
        let y = s.origin.y + s.size.height - h;
        self.panel.setFrame_display(CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)), false);
        self.panel.setHasShadow(p > 0.0);
        self.redraw();
    }

    fn redraw(&self) {
        self.view.setNeedsDisplay(true);
    }

    fn animate(&self) {
        if NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() {
            self.progress.set(if self.open.get() { 1.0 } else { 0.0 });
            return self.apply_frame();
        }
        self.anim.set(Some((self.progress.get(), Instant::now())));
        let mut t = self.anim_timer.borrow_mut();
        if t.is_none() {
            *t = Some(repeating(FRAME, Ctl::step));
        }
    }

    fn step(&self) {
        let Some((from, start)) = self.anim.get() else { return };
        let t = (start.elapsed().as_secs_f32() / ANIMATION.as_secs_f32()).min(1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        let to = if self.open.get() { 1.0 } else { 0.0 };
        self.progress.set(from + (to - from) * eased);
        if t >= 1.0 {
            self.progress.set(to);
            self.anim.set(None);
            if let Some(t) = self.anim_timer.take() {
                t.invalidate();
            }
        }
        self.apply_frame();
        if t >= 1.0 {
            self.panel.invalidateShadow();
        }
    }

    // ---- Opening and closing ----

    fn is_open(&self) -> bool {
        self.open.get()
    }

    fn open(&self) {
        self.left_at.set(None);
        if self.open.replace(true) {
            return;
        }
        self.model.borrow_mut().shelf.prune(Path::exists);
        self.check_clipboard_access();
        self.clamp();
        if self.monitor_visible() {
            self.sample(true);
        }
        self.animate();
        self.retune();
    }

    fn close(&self) {
        self.hover.set(None);
        // Cleared first: ordering out resigns key, which calls `keyboard_lost`.
        if self.keyboard.replace(false) && self.panel.isKeyWindow() {
            // Only ordering a window out hands the keyboard back to the app in front.
            self.panel.orderOut(None);
            self.panel.orderFrontRegardless();
        }
        if self.open.replace(false) {
            self.animate();
        }
    }

    // ---- Keyboard ----

    fn toggle_clipboard(&self) {
        if self.keyboard.get() && self.model.borrow().tab == Tab::Clipboard {
            return self.close();
        }
        {
            let mut m = self.model.borrow_mut();
            m.tab = Tab::Clipboard;
            m.clip_scroll = 0.0;
        }
        self.open();
        self.keyboard.set(true);
        self.panel.makeKeyWindow();
        self.hover.set(None);
        self.select(0);
    }

    /// Another window took the keyboard, for example after a click elsewhere.
    fn keyboard_lost(&self) {
        if self.keyboard.get() {
            self.close();
        }
    }

    fn select(&self, delta: isize) {
        let current = match self.hover.get() {
            Some(Hit::Clip(id) | Hit::ClipPin(id) | Hit::ClipDelete(id)) => Some(id),
            _ => None,
        };
        let next = layout::step_clip(&self.model.borrow(), current, delta);
        if let Some(id) = next {
            layout::reveal_clip(&mut self.model.borrow_mut(), self.notch.get(), id);
            self.hover.set(Some(Hit::Clip(id)));
        }
        self.redraw();
    }

    fn key(&self, code: u16) {
        let on_clips = self.model.borrow().tab == Tab::Clipboard;
        match code {
            KEY_ESCAPE => self.close(),
            KEY_DOWN if on_clips => self.select(1),
            KEY_UP if on_clips => self.select(-1),
            KEY_RETURN | KEY_ENTER if on_clips => {
                if let Some(Hit::Clip(id)) = self.hover.get() {
                    // Asked before closing, while the app in front is certain.
                    let target = paste::target();
                    let copied = self.copy_clip(id);
                    self.changed();
                    self.close();
                    match target {
                        paste::Target::Paste(pid) if copied => paste::paste_soon(pid),
                        paste::Target::NoPermission => paste::ask_permission(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn pointer_inside(&self) -> bool {
        let (p, f) = (NSEvent::mouseLocation(), self.panel.frame());
        // Inclusive at the top: the cursor resting on the top pixel row reports y == maxY.
        p.x >= f.origin.x
            && p.x <= f.origin.x + f.size.width
            && p.y >= f.origin.y
            && p.y <= f.origin.y + f.size.height
    }

    fn pointer_entered(&self) {
        self.left_at.set(None);
        if !self.open.get() {
            after(OPEN_DELAY, |c| {
                // A pressed button means a drag or a menu, not a hover.
                if c.pointer_inside() && NSEvent::pressedMouseButtons() == 0 {
                    c.open();
                }
            });
        }
    }

    fn pointer_left(&self) {
        if self.open.get() && self.left_at.get().is_none() {
            self.left_at.set(Some(Instant::now()));
            after(CLOSE_DELAY, Ctl::close_if_left);
        }
    }

    fn close_if_left(&self) {
        if self.keyboard.get()
            || self.dragging_out.get()
            || self.drag_over.get()
            || self.pointer_inside()
        {
            self.left_at.set(None);
        } else if self.left_at.get().is_some_and(|t| t.elapsed() >= CLOSE_DELAY) {
            self.left_at.set(None);
            self.close();
        }
    }

    // ---- Input ----

    fn hit(&self, p: Point) -> Option<Hit> {
        if !self.open.get() {
            return None;
        }
        layout::hit_test(&self.model.borrow(), self.notch.get(), p)
    }

    fn set_hover(&self, hit: Option<Hit>) {
        if self.hover.replace(hit) != hit {
            self.redraw();
        }
    }

    fn scroll(&self, dx: f32, dy: f32) {
        {
            let mut m = self.model.borrow_mut();
            match m.tab {
                // A plain mouse wheel scrolls the row of files too.
                Tab::Shelf => m.shelf_scroll -= if dx.abs() > dy.abs() { dx } else { dy },
                Tab::Clipboard => m.clip_scroll -= dy,
                Tab::Timer | Tab::Monitor => return,
            }
        }
        self.clamp();
        self.redraw();
    }

    fn clamp(&self) {
        layout::clamp_scroll(&mut self.model.borrow_mut(), self.notch.get());
    }

    fn activate(&self, hit: Hit, clicks: isize) {
        let t = now();
        match hit {
            Hit::Capture => {
                self.close();
                crate::mainq::defer(crate::trigger_capture);
            }
            Hit::ShelfItem(id) if clicks == 2 => {
                let path = self.model.borrow().shelf.get(id).map(|i| i.path.clone());
                if let Some(path) = path {
                    NSWorkspace::sharedWorkspace().openURL(&pasteboard::file_url(&path));
                }
            }
            Hit::Clip(id) => {
                self.copy_clip(id);
            }
            _ => {
                let mut m = self.model.borrow_mut();
                match hit {
                    Hit::Tab(tab) => m.tab = tab,
                    Hit::ShelfRemove(id) => m.shelf.remove(id),
                    Hit::ClearShelf => m.shelf.clear(),
                    Hit::ClipPin(id) => m.clips.toggle_pin(id),
                    Hit::ClipDelete(id) => m.clips.remove(id),
                    Hit::ClearClips => m.clips.clear_unpinned(),
                    Hit::Preset(min) => m.timer.start(Duration::from_secs(u64::from(min) * 60), t),
                    Hit::Pomodoro => m.timer.start_pomodoro(t),
                    Hit::TimerToggle => m.timer.toggle_pause(t),
                    Hit::TimerAdd => m.timer.add(Duration::from_secs(300), t),
                    Hit::TimerStop => m.timer.stop(),
                    Hit::Capture | Hit::ShelfAll | Hit::ShelfItem(_) | Hit::Clip(_) | Hit::CpuChart => {}
                }
            }
        }
        if hit == Hit::Tab(Tab::Monitor) {
            self.sample(true);
        }
        self.changed();
    }

    /// After any model change: scroll limits, caches, window size, tick rate, redraw.
    fn changed(&self) {
        self.clamp();
        {
            let m = self.model.borrow();
            self.icons.borrow_mut().retain(|p, _| m.shelf.items().iter().any(|i| i.path == *p));
            self.thumbs.borrow_mut().retain(|id, _| m.clips.get(*id).is_some());
        }
        self.apply_frame();
        self.retune();
    }

    // ---- Drag and drop ----

    fn drag_over(&self, over: bool) {
        self.drag_over.set(over);
        if over {
            self.model.borrow_mut().tab = Tab::Shelf;
            self.open();
        } else {
            self.pointer_left();
        }
        self.redraw();
    }

    fn add_files(&self, files: &[PathBuf]) {
        {
            let mut m = self.model.borrow_mut();
            for f in files {
                m.shelf.add(&pasteboard::normalized(f));
            }
        }
        self.changed();
    }

    fn drag_out_ended(&self) {
        self.dragging_out.set(false);
        self.pointer_left();
    }

    fn drag_parts(&self, hit: Hit) -> Vec<Part> {
        let file = |p: &Path| Part { writer: pasteboard::file_writer(p), image: self.icon(p) };
        self.model.borrow_mut().shelf.prune(Path::exists);
        let m = self.model.borrow();
        match hit {
            Hit::ShelfAll => m.shelf.items().iter().map(|i| file(&i.path)).collect(),
            Hit::ShelfItem(id) => m.shelf.get(id).map(|i| file(&i.path)).into_iter().collect(),
            Hit::Clip(id) => match m.clips.get(id).map(|c| &c.kind) {
                Some(ClipKind::Files(f)) => f.iter().filter(|p| p.exists()).map(|p| file(p)).collect(),
                Some(ClipKind::Text(t)) => {
                    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                        ns_string!("doc.plaintext"),
                        None,
                    );
                    image
                        .map(|image| Part { writer: pasteboard::text_writer(t), image })
                        .into_iter()
                        .collect()
                }
                // Most apps accept a dropped image only as a file.
                Some(ClipKind::Image(png)) => match (write_drag_image(id, png), self.thumb(id, png)) {
                    (Ok(path), Some(image)) => {
                        vec![Part { writer: pasteboard::file_writer(&path), image }]
                    }
                    (Err(e), _) => {
                        eprintln!("snapr: could not prepare the image for dragging: {e}");
                        Vec::new()
                    }
                    _ => Vec::new(),
                },
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    // ---- Clipboard ----

    fn set_clipboard_enabled(&self, on: bool) {
        // Start from now: what was copied before snapr started (or while off) is not read.
        self.change_count.set(NSPasteboard::generalPasteboard().changeCount());
        self.clip_enabled.set(on);
        if !on {
            self.model.borrow_mut().clips.clear_all();
        }
        self.check_clipboard_access();
        self.changed();
    }

    fn check_clipboard_access(&self) {
        self.clip_blocked.set(!pasteboard::may_read(&NSPasteboard::generalPasteboard()));
    }

    fn poll_clipboard(&self) {
        if !self.clip_enabled.get() {
            return;
        }
        let pb = NSPasteboard::generalPasteboard();
        let count = pb.changeCount();
        if self.change_count.replace(count) == count {
            return;
        }
        self.check_clipboard_access();
        if self.clip_blocked.get() {
            return self.redraw();
        }
        let Some(kind) = pasteboard::read(&pb) else { return };
        let pushed = self.model.borrow_mut().clips.push(kind);
        if pushed {
            self.changed();
        }
    }

    fn copy_clip(&self, id: u64) -> bool {
        let Some(kind) = self.model.borrow().clips.get(id).map(|c| c.kind.clone()) else {
            return false;
        };
        let pb = NSPasteboard::generalPasteboard();
        if !pasteboard::write(&pb, &kind) {
            crate::notify::notify("Could not copy to the clipboard");
            return false;
        }
        self.change_count.set(pb.changeCount());
        self.model.borrow_mut().clips.push(kind);
        self.copied.set(Some(id));
        after(COPIED_FOR, |c| {
            c.copied.set(None);
            c.redraw();
        });
        true
    }

    // ---- Monitor ----

    fn monitor_visible(&self) -> bool {
        self.open.get() && self.model.borrow().tab == Tab::Monitor
    }

    /// Reads the system if a reading is due, or always with `force`.
    fn sample(&self, force: bool) {
        let visible = self.monitor_visible();
        let wait = if visible { SAMPLE_VISIBLE } else { SAMPLE_HIDDEN };
        if !force && self.sampled_at.get().is_some_and(|t| t.elapsed() < wait) {
            return;
        }
        self.sampled_at.set(Some(Instant::now()));
        {
            let mut m = self.model.borrow_mut();
            if self.cpu.borrow_mut().read(&mut m.stats) {
                let cpu = m.stats.cpu;
                m.cpu_history.push(now(), cpu);
            }
        }
        if visible {
            if !self.reading.replace(true) {
                self.reader
                    .get_or_init(|| {
                        sensors::Reader::spawn(|s| {
                            DispatchQueue::main().exec_async(move || with(|c| c.reading_done(s)));
                        })
                    })
                    .request();
            }
            self.redraw();
        }
    }

    /// Takes everything from the reader except the CPU load, which is read separately.
    fn reading_done(&self, new: Stats) {
        self.reading.set(false);
        {
            let old = &mut self.model.borrow_mut().stats;
            *old = Stats { cpu: old.cpu, cores: std::mem::take(&mut old.cores), ..new };
        }
        self.redraw();
    }

    // ---- Housekeeping ----

    /// Runs the tick at the rate the current state needs, or not at all.
    fn retune(&self) {
        let want = if self.model.borrow().timer.is_active() {
            Some(TICK_TIMER)
        } else if self.monitor_visible() {
            Some(TICK_MONITOR)
        } else if self.clip_enabled.get() || self.open.get() {
            Some(TICK_IDLE)
        } else {
            None
        };
        let mut t = self.tick_timer.borrow_mut();
        if t.as_ref().map(|(secs, _)| *secs) == want {
            return;
        }
        if let Some((_, old)) = t.take() {
            old.invalidate();
        }
        *t = want.map(|secs| (secs, repeating(secs, Ctl::tick)));
    }

    fn tick(&self) {
        self.poll_clipboard();
        self.sample(false);
        // AppKit can miss a mouse-exit after a drag or a resize.
        if self.open.get() && !self.pointer_inside() {
            self.pointer_left();
        }
        let event = self.model.borrow_mut().timer.tick(now());
        if let Some(e) = event {
            crate::notify::notify(match e {
                Event::CountdownDone => "Time is up",
                Event::FocusDone => "Focus done. Take a 5 minute break.",
                Event::BreakDone => "Break is over. Back to focus.",
            });
            if let Some(s) = NSSound::soundNamed(ns_string!("Glass")) {
                s.play();
            }
            self.changed();
        }
        let shown = self.model.borrow().timer.remaining(now()).map(timer::format).unwrap_or_default();
        if self.shown_time.replace(shown.clone()) != shown {
            self.redraw();
        }
    }

    fn icon(&self, path: &Path) -> Retained<NSImage> {
        self.file_info(path).0
    }

    fn file_info(&self, path: &Path) -> (Retained<NSImage>, String) {
        self.icons
            .borrow_mut()
            .entry(path.to_path_buf())
            .or_insert_with(|| (draw::file_icon(path), draw::file_size(path)))
            .clone()
    }

    fn thumb(&self, id: u64, png: &[u8]) -> Option<Retained<NSImage>> {
        if let Some(i) = self.thumbs.borrow().get(&id) {
            return Some(i.clone());
        }
        let img = draw::image_from_png(png)?;
        self.thumbs.borrow_mut().insert(id, img.clone());
        Some(img)
    }
}

/// Writes a clipboard image to the per-user temp folder so it can be dragged as a file.
fn write_drag_image(id: u64, png: &[u8]) -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("snapr-drag");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("clipboard-{}-{id}.png", std::process::id()));
    std::fs::write(&path, png)?;
    Ok(path)
}
