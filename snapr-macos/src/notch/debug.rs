//! Debug builds only: renders the panel to PNG files, and drives the real view with
//! synthetic events. Neither shows a window, reads the clipboard nor moves the pointer.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSDragOperation, NSEvent, NSEventModifierFlags, NSEventType, NSPasteboard};
use objc2_core_foundation::CGPoint;
use objc2_foundation::NSObject;
use snapr_core::notch::layout::{self, Hit, Notch};
use snapr_core::notch::stats::{Battery, Pressure, Stats};
use snapr_core::notch::{ClipKind, Model, Tab};

use super::{now, pasteboard, with, Ctl, CTL};

/// `snapr render-notch <dir>` draws each state to a PNG with sample
/// data. Reads no clipboard and shows no window.
pub fn render_previews(dir: &Path) -> ! {
    let mtm = MainThreadMarker::new().expect("main thread");
    let _app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    CTL.with(|c| *c.borrow_mut() = Some(Rc::new(Ctl::new(mtm))));
    std::fs::create_dir_all(dir).expect("create dir");
    let shot = |name: &str, progress: f32| {
        with(|c| {
            c.progress.set(progress);
            c.open.set(progress > 0.0);
            c.apply_frame();
            let b = c.view.bounds();
            let rep = c.view.bitmapImageRepForCachingDisplayInRect(b).expect("bitmap");
            c.view.cacheDisplayInRect_toBitmapImageRep(b, &rep);
            let png = pasteboard::png_of(&rep).expect("png");
            std::fs::write(dir.join(format!("{name}.png")), png).expect("write");
        });
    };
    let edit = |f: &dyn Fn(&mut Model)| with(|c| f(&mut c.model.borrow_mut()));
    with(|c| {
        c.notch.set(Notch { w: 185.0, h: 37.0, real: true });
        c.clip_enabled.set(true);
    });
    shot("shelf-empty", 1.0);
    with(|c| c.drag_over.set(true));
    shot("shelf-drag-over", 1.0);
    with(|c| c.drag_over.set(false));
    edit(&|m| {
        for f in ["/Applications/Safari.app", "/etc/hosts", "/System/Library/CoreServices/Finder.app"] {
            m.shelf.add(Path::new(f));
        }
    });
    with(|c| c.hover.set(c.model.borrow().shelf.items().get(1).map(|i| Hit::ShelfItem(i.id))));
    shot("shelf-files", 1.0);
    shot("opening", 0.5);
    edit(&|m| m.tab = Tab::Clipboard);
    shot("clipboard-empty", 1.0);
    let png = std::fs::read(dir.join("shelf-files.png")).expect("png");
    edit(&|m| {
        m.clips.push(ClipKind::Files(vec!["/tmp/báo cáo.pdf".into(), "/tmp/b".into()]));
        m.clips.push(ClipKind::Image(png.clone()));
        m.clips.push(ClipKind::Text("Tiếng Việt, a long line of copied text ".repeat(6)));
        m.clips.push(ClipKind::Text("git push origin main".into()));
        let id = m.clips.items()[2].id;
        m.clips.toggle_pin(id);
    });
    with(|c| c.hover.set(c.model.borrow().clips.items().get(1).map(|i| Hit::Clip(i.id))));
    shot("clipboard", 1.0);
    with(|c| c.keyboard.set(true));
    shot("clipboard-keyboard", 1.0);
    with(|c| c.keyboard.set(false));
    with(|c| c.clip_blocked.set(true));
    shot("clipboard-blocked", 1.0);
    edit(&|m| m.tab = Tab::Timer);
    shot("timer-idle", 1.0);
    edit(&|m| {
        m.timer.start_pomodoro(now().saturating_sub(Duration::from_secs(600)));
    });
    shot("timer-running", 1.0);
    edit(&|m| {
        m.tab = Tab::Monitor;
        m.stats = Stats {
            chip: "Apple M6".into(),
            cpu: 0.38,
            cores: vec![0.9, 0.7, 0.5, 0.45, 0.3, 0.62, 0.2, 0.12, 0.3, 0.08, 0.15, 0.24],
            mem_used: 19_600_000_000,
            mem_total: 1 << 35,
            gpu: Some(0.34),
            temp: Some(58.0),
            net_down: 2_400_000.0,
            net_up: 180_000.0,
            disk_free: 312_000_000_000,
            battery: Some(Battery { percent: 90.0, charging: false, plugged_in: true }),
            ..Stats::default()
        };
        let t = now();
        for i in 0..60u32 {
            let x = i as f32;
            let v = 0.3 + 0.12 * (x / 4.0).sin() + 0.1 * (x / 1.7).cos() + if i / 6 == 5 { 0.35 } else { 0.0 };
            m.cpu_history.push(t - Duration::from_secs(u64::from(59 - i)), v);
        }
    });
    shot("monitor", 1.0);
    with(|c| {
        c.hover.set(Some(Hit::CpuChart));
        c.pointer.set(snapr_core::Point { x: 150.0, y: 150.0 });
        c.model.borrow_mut().stats.temp = Some(97.0);
        c.model.borrow_mut().stats.pressure = Pressure::Warning;
    });
    shot("monitor-hover-hot", 1.0);
    shot("collapsed", 0.0);
    with(|c| c.notch.set(Notch::VIRTUAL));
    shot("collapsed-no-notch", 0.0);
    std::process::exit(0);
}

struct DragIvars {
    pb: Retained<NSPasteboard>,
    mask: NSDragOperation,
}

define_class!(
    /// The parts of `NSDraggingInfo` the notch uses.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SnaprFakeDrag"]
    #[ivars = DragIvars]
    struct FakeDrag;

    impl FakeDrag {
        #[unsafe(method_id(draggingPasteboard))]
        fn pasteboard(&self) -> Retained<NSPasteboard> {
            self.ivars().pb.clone()
        }
        #[unsafe(method_id(draggingSource))]
        fn source(&self) -> Option<Retained<AnyObject>> {
            None
        }
        #[unsafe(method(draggingSourceOperationMask))]
        fn mask(&self) -> NSDragOperation {
            self.ivars().mask
        }
    }
);

fn drag_of(mtm: MainThreadMarker, files: &[&Path], mask: NSDragOperation) -> Retained<FakeDrag> {
    let pb = NSPasteboard::pasteboardWithUniqueName();
    pasteboard::write(&pb, &ClipKind::Files(files.iter().map(|f| f.to_path_buf()).collect()));
    let this = mtm.alloc::<FakeDrag>().set_ivars(DragIvars { pb, mask });
    // SAFETY: NSObject's designated initializer on a fresh allocation.
    unsafe { msg_send![super(this), init] }
}

/// Presses and releases the middle of `hit` through the view's own mouse handlers.
fn click(hit: Hit) {
    let mut target = None;
    with(|c| {
        let n = c.notch.get();
        let (_, r) = layout::expanded(&c.model.borrow(), n)
            .into_iter()
            .find(|(h, _)| *h == hit)
            .unwrap_or_else(|| panic!("{hit:?} is not on screen"));
        // Window coordinates have their origin at the bottom.
        let h = layout::expanded_size(n).1;
        let at = CGPoint::new((r.x + r.w / 2.0).into(), (h - r.y - r.h / 2.0).into());
        target = Some((c.view.clone(), at));
    });
    let (view, at) = target.expect("notch is on");
    for ty in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            ty, at, NSEventModifierFlags::empty(), 0.0, 0, None, 0, 1, 1.0,
        )
        .expect("event");
        if ty == NSEventType::LeftMouseDown {
            view.mouseDown(&e);
        } else {
            view.mouseUp(&e);
        }
    }
}

fn check(what: &str, f: impl FnOnce(&Ctl) -> bool) {
    let mut ok = false;
    with(|c| ok = f(c));
    assert!(ok, "FAILED: {what}");
    println!("ok  {what}");
}

/// `snapr notch-selftest`
pub fn selftest() -> ! {
    let mtm = MainThreadMarker::new().expect("main thread");
    let _app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    CTL.with(|c| *c.borrow_mut() = Some(Rc::new(Ctl::new(mtm))));
    with(Ctl::place);
    let mut view = None;
    with(|c| view = Some(c.view.clone()));
    let view = view.expect("view");
    // Own files: macOS can stall when a system file such as /etc/passwd is put on a pasteboard.
    let dir = std::env::temp_dir().join(format!("snapr-selftest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp folder");
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&a, "a").and_then(|()| std::fs::write(&b, "b")).expect("temp files");
    let (a, b) = (a.as_path(), b.as_path());
    let copy = NSDragOperation::Copy;

    let drag = drag_of(mtm, &[a, b], copy | NSDragOperation::Move);
    // SAFETY: `FakeDrag` answers every NSDraggingInfo message these methods send.
    let op: NSDragOperation = unsafe { msg_send![&*view, draggingEntered: &*drag] };
    assert_eq!(op, copy);
    check("dragging a file over opens the Drop box", |c| {
        c.is_open() && c.drag_over.get() && c.model.borrow().tab == Tab::Shelf
    });
    std::thread::sleep(super::ANIMATION);
    with(Ctl::step);
    check("the opening animation reaches full size", |c| {
        c.progress() == 1.0 && c.anim.get().is_none() && c.anim_timer.borrow().is_none()
    });
    // SAFETY: as above.
    let done: bool = unsafe { msg_send![&*view, performDragOperation: &*drag] };
    assert!(done);
    check("dropping holds both files", |c| {
        !c.drag_over.get() && c.model.borrow().shelf.items().len() == 2
    });
    // SAFETY: as above.
    let _: bool = unsafe { msg_send![&*view, performDragOperation: &*drag] };
    check("dropping them again adds nothing", |c| c.model.borrow().shelf.items().len() == 2);
    let refused = drag_of(mtm, &[a], NSDragOperation::Move);
    // SAFETY: as above.
    let op: NSDragOperation = unsafe { msg_send![&*view, draggingEntered: &*refused] };
    assert_eq!(op, NSDragOperation::None);
    println!("ok  a move-only drag is refused");
    check("dragging All out carries every file", |c| c.drag_parts(Hit::ShelfAll).len() == 2);

    let mut id = 0;
    with(|c| id = c.model.borrow().shelf.items()[0].id);
    click(Hit::ShelfRemove(id));
    check("x removes one file", |c| c.model.borrow().shelf.items().len() == 1);
    click(Hit::ClearShelf);
    check("Clear empties the Drop box", |c| c.model.borrow().shelf.items().is_empty());

    with(|c| {
        let mut m = c.model.borrow_mut();
        m.clips.push(ClipKind::Text("one".into()));
        m.clips.push(ClipKind::Text("two".into()));
    });
    click(Hit::Tab(Tab::Clipboard));
    with(|c| id = c.model.borrow().clips.items()[1].id);
    click(Hit::ClipPin(id));
    check("pin moves an item to the top", |c| c.model.borrow().clips.items()[0].id == id);
    check("text can be dragged out", |c| c.drag_parts(Hit::Clip(id)).len() == 1);
    with(Ctl::toggle_clipboard);
    check("the hotkey selects the first item", |c| c.hover.get() == Some(Hit::Clip(id)));
    let press = |code: u16| {
        let none = objc2_foundation::ns_string!("");
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown, CGPoint::ZERO, NSEventModifierFlags::empty(), 0.0, 0, None, none, none, false, code,
        )
        .expect("event");
        view.keyDown(&e);
    };
    press(super::KEY_DOWN);
    check("Down selects the next item", |c| {
        c.hover.get() == Some(Hit::Clip(c.model.borrow().clips.items()[1].id))
    });
    with(Ctl::close_if_left);
    check("the pointer being elsewhere does not close it", Ctl::is_open);
    press(super::KEY_ESCAPE);
    check("Esc closes", |c| !c.is_open() && !c.keyboard.get());
    with(Ctl::toggle_clipboard);
    with(Ctl::toggle_clipboard);
    check("the hotkey again closes", |c| !c.is_open());
    with(Ctl::open);
    click(Hit::ClearClips);
    check("Clear keeps pinned items", |c| c.model.borrow().clips.items().len() == 1);
    click(Hit::ClipDelete(id));
    check("x deletes an item", |c| c.model.borrow().clips.items().is_empty());

    click(Hit::Tab(Tab::Timer));
    click(Hit::Preset(5));
    check("a preset starts the countdown", |c| {
        let left = c.model.borrow().timer.remaining(now()).unwrap_or_default();
        left > Duration::from_secs(295) && left <= Duration::from_secs(300)
    });
    click(Hit::TimerToggle);
    check("Pause pauses", |c| c.model.borrow().timer.is_paused());
    click(Hit::TimerAdd);
    check("+5 min adds", |c| {
        c.model.borrow().timer.remaining(now()).unwrap_or_default() > Duration::from_secs(595)
    });
    click(Hit::TimerStop);
    check("Stop stops", |c| !c.model.borrow().timer.is_active());
    click(Hit::Tab(Tab::Monitor));
    std::thread::sleep(Duration::from_millis(200));
    with(|c| c.sample(true));
    std::thread::sleep(Duration::from_millis(200));
    let start = std::time::Instant::now();
    with(|c| c.sample(true));
    let took = start.elapsed();
    // The rest arrives through the main queue.
    objc2_foundation::NSRunLoop::mainRunLoop()
        .runUntilDate(&objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.4));
    check("the Monitor shows live values", |c| {
        let m = c.model.borrow();
        !m.stats.cores.is_empty() && m.stats.mem_used > 0 && !m.cpu_history.plot(now()).is_empty()
    });
    with(|c| println!("info  the main thread was busy for {took:?}: {:?}", c.model.borrow().stats));
    with(Ctl::close);
    std::thread::sleep(super::ANIMATION);
    with(Ctl::step);
    check("closing returns to the notch size", |c| {
        let (w, _) = layout::collapsed_size(&c.model.borrow(), c.notch.get());
        c.progress() == 0.0 && (c.panel.frame().size.width - f64::from(w)).abs() <= 1.0
    });
    println!("info  focus right now: {:?}", super::paste::target());
    let _ = std::fs::remove_dir_all(&dir);
    println!("all passed");
    std::process::exit(0);
}
