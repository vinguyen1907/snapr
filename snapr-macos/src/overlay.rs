//! Fullscreen region-selection overlay: a borderless window over one display showing the
//! frozen capture dimmed, with the dragged region at full brightness and a size label.
//!
//! Ownership: `Overlay` owns the window and the view (`Retained`). The window owns its
//! content view; the view only refers back to its window through AppKit's unretained
//! `window` pointer. The idle timer and the result delivery capture only plain data (a
//! generation number); they find the view through a thread-local `Weak`. So nothing keeps
//! a closed overlay — or its multi-MB frozen image — alive once `Overlay` is dropped, and
//! the image itself is released as soon as a result is reported.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{
    define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBezierPath, NSColor, NSCursor,
    NSEvent, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSImage, NSResponder, NSScreen, NSStringDrawing, NSView, NSWindow,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSDictionary, NSObject, NSString};
use snapr_core::{Image, Point, Rect};

use crate::capture::DisplayInfo;
use crate::cgimage::{draw_image, image_to_nsimage};
use crate::mainq;
use crate::geometry::{global_to_display_local, label_origin, selection_label, snap_to_pixels};

/// Safety net: cancel the overlay after this long without mouse or keyboard input.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

const KEY_ESCAPE: u16 = 53;
const KEY_SPACE: u16 = 49;
const DIM_ALPHA: f64 = 0.4;
const LABEL_FONT_SIZE: f64 = 12.0;
const LABEL_PAD_X: f64 = 6.0;
const LABEL_PAD_Y: f64 = 3.0;
const LABEL_RADIUS: f64 = 4.0;
const LABEL_BG_ALPHA: f64 = 0.75;

pub type OnDone = Box<dyn FnOnce(Option<Rect>)>;

thread_local! {
    /// The live overlay view, tagged with its generation, for the idle timer.
    static ACTIVE: RefCell<Option<(u64, Weak<OverlayView>)>> = const { RefCell::new(None) };
    static NEXT_GENERATION: Cell<u64> = const { Cell::new(1) };
}

/// Mutable per-overlay state, main thread only.
struct ViewState {
    /// The frozen capture; dropped as soon as a result is reported or the overlay closes.
    image: Option<Retained<NSImage>>,
    /// Display size in points (also the view bounds).
    size: (f32, f32),
    scale: f32,
    anchor: Option<Point>,
    current: Option<Point>,
    cursor: Point,
    space_down: bool,
    on_done: Option<OnDone>,
    generation: u64,
    last_activity: Instant,
}

pub struct ViewIvars {
    state: RefCell<ViewState>,
}

define_class!(
    #[unsafe(super(NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SnaprOverlayWindow"]
    struct OverlayWindow;

    impl OverlayWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            true
        }

        /// Never let AppKit push the window below the menu bar.
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(&self, rect: CGRect, _screen: Option<&NSScreen>) -> CGRect {
            rect
        }
    }
);

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SnaprOverlayView"]
    #[ivars = ViewIvars]
    struct OverlayView;

    impl OverlayView {
        /// Top-left origin, matching the captured image and display-local coordinates.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            self.addCursorRect_cursor(self.bounds(), &NSCursor::crosshairCursor());
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            self.draw();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let p = self.local_point(event);
            if self.touch() {
                let mut st = self.ivars().state.borrow_mut();
                st.anchor = Some(p);
                st.current = Some(p);
                st.cursor = p;
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let p = self.local_point(event);
            if self.touch() {
                let (old, cursor) = {
                    let st = self.ivars().state.borrow();
                    (selection_of(&st), st.cursor)
                };
                self.drag_to(p);
                let new = selection_of(&self.ivars().state.borrow());
                if let (Some(a), Some(b)) = (old, new) {
                    for r in changed_edges(a, b) {
                        self.setNeedsDisplayInRect(inset(to_cg(r), -2.0));
                    }
                    // Include both label positions, even if it flips near a screen edge.
                    for c in [cursor, p] {
                        self.setNeedsDisplayInRect(to_cg(Rect {
                            x: c.x - 220., y: c.y - 60., w: 440., h: 120.,
                        }));
                    }
                } else {
                    self.setNeedsDisplay(true);
                }
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let p = self.local_point(event);
            // A release without a press on this overlay (the press happened before it was
            // shown) is not a selection: keep waiting.
            if !self.touch() || self.ivars().state.borrow().anchor.is_none() {
                return;
            }
            self.drag_to(p);
            let region = {
                let st = self.ivars().state.borrow();
                selection_of(&st)
            };
            if let Some(region) = region {
                self.finish(Some(region));
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let p = self.local_point(event);
            if self.touch() {
                self.ivars().state.borrow_mut().cursor = p;
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {
            self.finish(None);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if !self.touch() {
                return;
            }
            match event.keyCode() {
                KEY_ESCAPE => self.finish(None),
                KEY_SPACE => self.ivars().state.borrow_mut().space_down = true,
                // Swallow everything else (no beep, nothing else should react).
                _ => {}
            }
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, event: &NSEvent) {
            if self.touch() && event.keyCode() == KEY_SPACE {
                self.ivars().state.borrow_mut().space_down = false;
            }
        }
    }
);

impl OverlayView {
    fn new(mtm: MainThreadMarker, frame: CGRect, state: ViewState) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ViewIvars {
            state: RefCell::new(state),
        });
        // SAFETY: NSView's designated initializer on a fresh allocation.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn local_point(&self, event: &NSEvent) -> Point {
        let p = self.convertPoint_fromView(event.locationInWindow(), None);
        Point {
            x: p.x as f32,
            y: p.y as f32,
        }
    }

    /// Records input activity; returns false once a result was reported (ignore input).
    fn touch(&self) -> bool {
        let mut st = self.ivars().state.borrow_mut();
        st.last_activity = Instant::now();
        st.on_done.is_some()
    }

    fn idle_for(&self) -> Duration {
        self.ivars().state.borrow().last_activity.elapsed()
    }

    /// Resizes the region towards `p`, or moves it as a whole while Space is held.
    fn drag_to(&self, p: Point) {
        let mut st = self.ivars().state.borrow_mut();
        if st.anchor.is_none() {
            st.anchor = Some(p);
        }
        if st.space_down {
            // Keep the cursor-to-region offset fixed: shift both corners by the cursor delta.
            let (dx, dy) = (p.x - st.cursor.x, p.y - st.cursor.y);
            st.anchor = st.anchor.map(|a| Point {
                x: a.x + dx,
                y: a.y + dy,
            });
            st.current = st.current.map(|c| Point {
                x: c.x + dx,
                y: c.y + dy,
            });
        } else {
            st.current = Some(p);
        }
        st.cursor = p;
    }

    /// Reports `result` exactly once: hides the window, frees the image, and delivers the
    /// callback on the next main-queue turn (outside this AppKit event handler, so the
    /// callback may close and drop the overlay safely).
    fn finish(&self, result: Option<Rect>) {
        let (cb, generation) = {
            let mut st = self.ivars().state.borrow_mut();
            let Some(cb) = st.on_done.take() else { return };
            st.image = None;
            st.anchor = None;
            st.current = None;
            (cb, st.generation)
        };
        clear_active(generation);
        if let Some(window) = self.window() {
            window.orderOut(None);
        }
        mainq::defer(move || cb(result));
    }

    /// Drops the callback without calling it (the App closed the overlay itself).
    fn cancel_silently(&self) {
        let generation = {
            let mut st = self.ivars().state.borrow_mut();
            st.on_done = None;
            st.image = None;
            st.generation
        };
        clear_active(generation);
    }

    fn draw(&self) {
        let st = self.ivars().state.borrow();
        let bounds = self.bounds();
        let Some(image) = st.image.as_ref() else {
            return;
        };
        draw_image(image, bounds);
        NSColor::colorWithWhite_alpha(0.0, DIM_ALPHA).setFill();
        let Some(sel) = selection_of(&st) else {
            NSBezierPath::fillRect(bounds);
            return;
        };
        let r = to_cg(sel);
        // Dim only the exterior instead of drawing the screenshot a second time.
        let (w, h) = st.size;
        let (right, bottom) = (sel.x + sel.w, sel.y + sel.h);
        for band in [
            Rect { x: 0., y: 0., w, h: sel.y },
            Rect { x: 0., y: bottom, w, h: h - bottom },
            Rect { x: 0., y: sel.y, w: sel.x, h: sel.h },
            Rect { x: right, y: sel.y, w: w - right, h: sel.h },
        ] {
            if band.w > 0. && band.h > 0. {
                NSBezierPath::fillRect(to_cg(band));
            }
        }
        NSColor::whiteColor().setStroke();
        // 1 pt line just outside the region so it never covers selected pixels.
        NSBezierPath::strokeRect(inset(r, -0.5));
        draw_label(&selection_label(sel, st.scale), st.cursor, st.size);
    }
}

/// The current region: normalised, clamped to the display, snapped to the pixel grid.
fn selection_of(st: &ViewState) -> Option<Rect> {
    let (a, c) = (st.anchor?, st.current?);
    let bounds = Rect {
        x: 0.0,
        y: 0.0,
        w: st.size.0,
        h: st.size.1,
    };
    Some(snap_to_pixels(
        Rect::from_points(a, c).clamp_to(bounds),
        st.scale,
    ))
}

/// Swept strips cover changes during resizing, crossing the anchor and Space-dragging.
fn changed_edges(a: Rect, b: Rect) -> impl Iterator<Item = Rect> {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let w = (a.x + a.w).max(b.x + b.w) - x;
    let h = (a.y + a.h).max(b.y + b.h) - y;
    let vertical = |u: f32, v: f32| Rect { x: u.min(v), y, w: (u-v).abs(), h };
    let horizontal = |u: f32, v: f32| Rect { x, y: u.min(v), w, h: (u-v).abs() };
    [
        vertical(a.x, b.x), vertical(a.x+a.w, b.x+b.w),
        horizontal(a.y, b.y), horizontal(a.y+a.h, b.y+b.h),
    ].into_iter().filter(|r| r.w > 0. && r.h > 0.)
}

#[test]
fn swept_edges_cover_changed_pixels() {
    let a = Rect { x: 4., y: 5., w: 10., h: 9. };
    let inside = |r: Rect, x: f32, y: f32| x >= r.x && y >= r.y && x < r.x+r.w && y < r.y+r.h;
    for b in [
        Rect { x: 2., y: 1., ..a },
        Rect { x: 14., y: 14., ..a },
        Rect { w: 3., h: 2., ..a },
    ] {
        for i in 0..25 {
            for j in 0..25 {
                let (x, y) = (i as f32, j as f32);
                if inside(a,x,y) != inside(b,x,y) {
                    assert!(changed_edges(a,b).any(|r| inside(r,x,y)));
                }
            }
        }
    }
}

fn to_cg(r: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(r.x.into(), r.y.into()),
        CGSize::new(r.w.into(), r.h.into()),
    )
}

fn inset(r: CGRect, d: f64) -> CGRect {
    CGRect::new(
        CGPoint::new(r.origin.x + d, r.origin.y + d),
        CGSize::new(
            (r.size.width - 2.0 * d).max(0.0),
            (r.size.height - 2.0 * d).max(0.0),
        ),
    )
}

fn draw_label(text: &str, cursor: Point, display: (f32, f32)) {
    let font = NSFont::systemFontOfSize(LABEL_FONT_SIZE);
    let color = NSColor::whiteColor();
    // SAFETY: immutable AppKit string constants.
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let objects: [&AnyObject; 2] = [&font, &color];
    let attrs = NSDictionary::from_slices(&keys, &objects);
    let text = NSString::from_str(text);
    // SAFETY: attribute values have the types AppKit expects for these keys.
    let size = unsafe { text.sizeWithAttributes(Some(&attrs)) };
    let (w, h) = (
        size.width + 2.0 * LABEL_PAD_X,
        size.height + 2.0 * LABEL_PAD_Y,
    );
    let o = label_origin(cursor, w as f32, h as f32, display.0, display.1);
    let bg = CGRect::new(CGPoint::new(o.x.into(), o.y.into()), CGSize::new(w, h));
    NSColor::colorWithWhite_alpha(0.0, LABEL_BG_ALPHA).setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bg, LABEL_RADIUS, LABEL_RADIUS).fill();
    let at = CGPoint::new(bg.origin.x + LABEL_PAD_X, bg.origin.y + LABEL_PAD_Y);
    // SAFETY: as above.
    unsafe { text.drawAtPoint_withAttributes(at, Some(&attrs)) };
}

/// The mouse position in display-local points (AppKit global → top-left origin).
fn cursor_in_display(display_frame: Rect) -> Point {
    let m = NSEvent::mouseLocation();
    let at = Rect {
        x: m.x as f32,
        y: m.y as f32,
        w: 0.0,
        h: 0.0,
    };
    let local = global_to_display_local(at, display_frame);
    Point {
        x: local.x,
        y: local.y,
    }
}

fn clear_active(generation: u64) {
    ACTIVE.with(|a| {
        let mut a = a.borrow_mut();
        if a.as_ref().is_some_and(|(g, _)| *g == generation) {
            *a = None;
        }
    });
}

fn schedule_idle_check(generation: u64, after: Duration) {
    match DispatchTime::try_from(after) {
        Ok(when) => {
            if DispatchQueue::main()
                .after(when, move || idle_check(generation))
                .is_err()
            {
                eprintln!("snapr: could not schedule the overlay idle timeout");
            }
        }
        Err(()) => eprintln!("snapr: invalid overlay idle timeout"),
    }
}

/// Cancels the overlay of `generation` if it has been idle for `IDLE_TIMEOUT`, else
/// re-checks when the remaining time is up. A stale generation is a no-op.
fn idle_check(generation: u64) {
    let view = ACTIVE.with(|a| match a.borrow().as_ref() {
        Some((g, weak)) if *g == generation => weak.load(),
        _ => None,
    });
    let Some(view) = view else { return };
    let idle = view.idle_for();
    if idle >= IDLE_TIMEOUT {
        eprintln!(
            "snapr: selection idle for {}s, cancelling",
            IDLE_TIMEOUT.as_secs()
        );
        view.finish(None);
    } else {
        schedule_idle_check(generation, IDLE_TIMEOUT - idle);
    }
}

/// A visible selection overlay. Dropping it closes the window without calling `on_done`.
pub struct Overlay {
    window: Retained<OverlayWindow>,
    view: Retained<OverlayView>,
}

impl Overlay {
    /// Covers the captured display with the frozen image and starts a selection. `on_done`
    /// is called exactly once, on a later main-queue turn, with the region in display-local
    /// points (snapped to the pixel grid) or `None` when cancelled — unless the overlay is
    /// closed/dropped first, in which case it is never called. On `Err` it is not called.
    pub fn show(frozen: &Image, info: DisplayInfo, on_done: OnDone) -> Result<Overlay, String> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| "overlay must run on the main thread".to_string())?;
        let size = CGSize::new(info.frame.w.into(), info.frame.h.into());
        let image = image_to_nsimage(frozen, size)?;
        let frame = CGRect::new(CGPoint::new(info.frame.x.into(), info.frame.y.into()), size);

        let generation = NEXT_GENERATION.with(|g| {
            let v = g.get();
            g.set(v.wrapping_add(1));
            v
        });
        let state = ViewState {
            image: Some(image),
            size: (info.frame.w, info.frame.h),
            scale: info.scale,
            anchor: None,
            current: None,
            cursor: cursor_in_display(info.frame),
            space_down: false,
            on_done: Some(on_done),
            generation,
            last_activity: Instant::now(),
        };
        let view = OverlayView::new(mtm, CGRect::new(CGPoint::ZERO, size), state);
        let window = new_window(mtm, frame);
        window.setContentView(Some(&view));
        window.setFrame_display(frame, true);
        window.makeFirstResponder(Some(&view));

        ACTIVE.with(|a| *a.borrow_mut() = Some((generation, Weak::from_retained(&view))));
        schedule_idle_check(generation, IDLE_TIMEOUT);

        let app = NSApplication::sharedApplication(mtm);
        // The app is hidden when the previous capture closed (`close_all_windows`).
        app.unhide(None);
        // `activateIgnoringOtherApps:` is deprecated since macOS 14, but the cooperative
        // `activate` may not bring an accessory app forward; key events need it frontmost.
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        window.makeKeyAndOrderFront(None);
        window.invalidateCursorRectsForView(&view);
        NSCursor::crosshairCursor().set();
        Ok(Overlay { window, view })
    }

    /// Closes the window and frees the image without reporting. Idempotent.
    pub fn close(&self) {
        self.view.cancel_silently();
        self.window.orderOut(None);
        self.window.close();
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.close();
    }
}

fn new_window(mtm: MainThreadMarker, frame: CGRect) -> Retained<OverlayWindow> {
    let this = mtm.alloc::<OverlayWindow>().set_ivars(());
    // SAFETY: NSWindow's designated initializer on a fresh allocation.
    let window: Retained<OverlayWindow> = unsafe {
        msg_send![
            super(this),
            initWithContentRect: frame,
            styleMask: NSWindowStyleMask::Borderless,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    // SAFETY: we own the window through `Retained`, so AppKit must not release it on close.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setLevel(crate::levels::overlay());
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    window.setHasShadow(false);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setAcceptsMouseMovedEvents(true);
    window
}
