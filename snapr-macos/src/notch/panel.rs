//! The notch window and its view: mouse handling and drag and drop.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSDragOperation, NSDraggingContext, NSDraggingDestination,
    NSDraggingInfo, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent, NSImage, NSPanel,
    NSPasteboardTypeFileURL, NSPasteboardWriting, NSResponder, NSScreen, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol};
use snapr_core::notch::{layout, Hit};
use snapr_core::Point;

use super::{draw, pasteboard, with};

/// Pointer travel before a press becomes a drag.
const DRAG_THRESHOLD: f32 = 4.0;

define_class!(
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SnaprNotchPanel"]
    pub struct NotchPanel;

    impl NotchPanel {
        /// Never let AppKit push the window below the menu bar.
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(&self, rect: CGRect, _screen: Option<&NSScreen>) -> CGRect {
            rect
        }

        #[unsafe(method(canBecomeKeyWindow))]
        /// Only while driven by the keyboard; a click must not take focus from the app in
        /// front. Becoming key does not activate snapr (the panel is non-activating).
        fn can_become_key_window(&self) -> bool {
            let mut keyboard = false;
            with(|c| keyboard = c.keyboard.get());
            keyboard
        }

        #[unsafe(method(resignKeyWindow))]
        fn resign_key_window(&self) {
            // SAFETY: plain call to the superclass implementation.
            let _: () = unsafe { msg_send![super(self), resignKeyWindow] };
            with(|c| c.keyboard_lost());
        }
    }
);

#[derive(Default)]
pub struct ViewIvars {
    press: std::cell::Cell<Option<(Hit, Point)>>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SnaprNotchView"]
    #[ivars = ViewIvars]
    pub struct NotchView;

    impl NotchView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            with(|c| c.key(event.keyCode()));
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let size = self.bounds().size;
            with(|c| draw::draw(c, size.width as f32, size.height as f32));
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            with(|c| c.pointer_entered());
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            with(|c| {
                if !c.keyboard.get() {
                    c.set_hover(None);
                }
                c.pointer_left();
            });
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let p = self.panel_point(event.locationInWindow());
            with(|c| {
                c.pointer.set(p);
                c.set_hover(c.hit(p));
                if c.hover.get() == Some(Hit::CpuChart) {
                    self.setNeedsDisplay(true);
                }
            });
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let p = self.panel_point(event.locationInWindow());
            with(|c| {
                if c.is_open() {
                    self.ivars().press.set(c.hit(p).map(|h| (h, p)));
                } else {
                    c.open();
                }
            });
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let Some((hit, start)) = self.ivars().press.get() else { return };
            let p = self.panel_point(event.locationInWindow());
            if (p.x - start.x).hypot(p.y - start.y) < DRAG_THRESHOLD {
                return;
            }
            self.ivars().press.set(None);
            self.begin_drag(hit, event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let Some((hit, _)) = self.ivars().press.take() else { return };
            let p = self.panel_point(event.locationInWindow());
            with(|c| {
                if c.hit(p) == Some(hit) {
                    c.activate(hit, event.clickCount());
                    c.set_hover(c.hit(p));
                }
            });
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let k = if event.hasPreciseScrollingDeltas() { 1.0 } else { 12.0 };
            let (dx, dy) = (event.scrollingDeltaX() * k, event.scrollingDeltaY() * k);
            let p = self.panel_point(event.locationInWindow());
            with(|c| {
                c.scroll(dx as f32, dy as f32);
                c.set_hover(c.hit(p));
            });
        }
    }

    unsafe impl NSObjectProtocol for NotchView {}

    unsafe impl NSDraggingSource for NotchView {
        /// Copy or link only: dragging out must never move the original file.
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn source_mask(&self, _s: &NSDraggingSession, _c: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy | NSDragOperation::Link
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn drag_ended(&self, _s: &NSDraggingSession, _p: CGPoint, _op: NSDragOperation) {
            with(|c| c.drag_out_ended());
        }
    }

    unsafe impl NSDraggingDestination for NotchView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let op = self.accepted(info);
            if !op.is_empty() {
                with(|c| c.drag_over(true));
            }
            op
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.accepted(info)
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            with(|c| c.drag_over(false));
        }

        #[unsafe(method(prepareForDragOperation:))]
        fn prepare(&self, _info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            true
        }

        #[unsafe(method(performDragOperation:))]
        fn perform(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let files = pasteboard::file_paths(&info.draggingPasteboard());
            with(|c| {
                c.drag_over(false);
                c.add_files(&files);
            });
            !files.is_empty()
        }
    }
);

impl NotchView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ViewIvars::default());
        // SAFETY: NSView's designated initializer on a fresh allocation.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: CGRect::ZERO] };
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the view owns the area, so the unretained owner outlives it.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                CGRect::ZERO,
                options,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        // SAFETY: immutable framework constant.
        view.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
        view
    }

    /// Window point to panel layout coordinates (the layout is centered in the view).
    fn panel_point(&self, in_window: CGPoint) -> Point {
        let p = self.convertPoint_fromView(in_window, None);
        let dx = (self.bounds().size.width - f64::from(layout::PANEL_W)) / 2.0;
        Point { x: (p.x - dx) as f32, y: p.y as f32 }
    }

    fn accepted(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
        let me: *const AnyObject = (self as *const Self).cast();
        if info.draggingSource().is_some_and(|s| std::ptr::eq(Retained::as_ptr(&s), me)) {
            return NSDragOperation::None;
        }
        let offered = info.draggingSourceOperationMask();
        [NSDragOperation::Copy, NSDragOperation::Link, NSDragOperation::Generic]
            .into_iter()
            .find(|op| offered.contains(*op))
            .unwrap_or(NSDragOperation::None)
    }

    fn begin_drag(&self, hit: Hit, event: &NSEvent) {
        // Collected first: the session may call back into the view while it starts.
        let mut parts: Vec<Part> = Vec::new();
        with(|c| parts = c.drag_parts(hit));
        if parts.is_empty() {
            return;
        }
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        let items: Vec<Retained<NSDraggingItem>> = parts
            .iter()
            .enumerate()
            .map(|(i, part)| {
                let item =
                    NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), &part.writer);
                let shift = (i.min(6) * 5) as f64;
                let size = fit_size(part.image.size(), 48.0);
                let origin =
                    CGPoint::new(at.x - size.width / 2.0 + shift, at.y - size.height / 2.0 + shift);
                // SAFETY: an NSImage is a documented kind of dragging contents.
                unsafe {
                    item.setDraggingFrame_contents(CGRect::new(origin, size), Some(&part.image))
                };
                item
            })
            .collect();
        with(|c| c.dragging_out.set(true));
        self.beginDraggingSessionWithItems_event_source(
            &NSArray::from_retained_slice(&items),
            event,
            ProtocolObject::from_ref(self),
        );
    }
}

/// One dragged item.
pub struct Part {
    pub writer: Retained<ProtocolObject<dyn NSPasteboardWriting>>,
    pub image: Retained<NSImage>,
}

fn fit_size(s: CGSize, max: f64) -> CGSize {
    if s.width <= 0.0 || s.height <= 0.0 {
        return CGSize::new(max, max);
    }
    let k = (max / s.width).min(max / s.height);
    CGSize::new(s.width * k, s.height * k)
}

pub fn create(mtm: MainThreadMarker) -> (Retained<NotchPanel>, Retained<NotchView>) {
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let this = mtm.alloc::<NotchPanel>().set_ivars(());
    // SAFETY: the designated initializer on a fresh allocation.
    let panel: Retained<NotchPanel> = unsafe {
        msg_send![
            super(this),
            initWithContentRect: CGRect::ZERO,
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    // SAFETY: we own the window through `Retained`, so AppKit must not release it on close.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setLevel(crate::levels::notch());
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    // The app hides itself after a capture to give focus back; the notch must stay.
    panel.setCanHide(false);
    panel.setHidesOnDeactivate(false);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    let view = NotchView::new(mtm);
    panel.setContentView(Some(&view));
    panel.makeFirstResponder(Some(&view));
    (panel, view)
}
