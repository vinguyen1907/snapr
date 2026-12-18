//! The editor: a borderless window placed exactly over the selected region, whose flipped
//! content view shows the rendered document and forwards mouse, keyboard and IME text
//! input to the core `EditorController`, plus the floating toolbar child window.
//!
//! Ownership: `EditorWindow` owns the window, the view and the toolbar (`Retained`). The
//! view never owns the `App` or the controller: every draw/mouse/key event borrows them
//! briefly through `try_with_app` (and skips the event if the `App` is busy). The view finds
//! the toolbar view through a `Weak`, and the toolbar's button target finds the view through
//! the thread-local `Weak` in `ACTIVE`, so nothing keeps a closed editor (or its images)
//! alive. Rendered images live only for the duration of one `drawRect:`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBezierPath, NSColor, NSCursor, NSEvent,
    NSEventModifierFlags, NSResponder, NSScreen, NSTextInputClient, NSView,
    NSWindow, NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSNotFound, NSObjectProtocol, NSRange,
    NSRangePointer, NSString, NSUInteger,
};
use snapr_core::platform::EditorAction;
use snapr_core::render::render_with_shapes;
#[cfg(test)]
use snapr_core::Document;
use snapr_core::{EditorController, Image, Modifiers, Point, Rect, Rgba, ShapeKind, Tool};

use crate::capture::DisplayInfo;
use crate::cgimage::{draw_image, image_to_nsimage};
use crate::geometry::{display_local_to_global, global_to_display_local};
use crate::keymap::{map_key, KeyCommand, Mods};
use crate::levels;
use crate::mainq;
use crate::toolbar::{self, Active, Item, Toolbar, ToolbarView};

/// Dash pattern (points) of the selection / text-box outline.
const DASH: [CGFloat; 2] = [4.0, 3.0];
/// Minimum width of the outline around a (possibly empty) pending text.
const MIN_TEXT_BOX_W: f32 = 2.0;
/// Fallback height for the IME candidate anchor when no text is pending.
const FALLBACK_LINE_H: f64 = 20.0;

pub type OnAction = Box<dyn Fn(EditorAction)>;

thread_local! {
    /// The live editor view, for toolbar clicks and deferred refreshes.
    static ACTIVE: RefCell<Option<Weak<EditorView>>> = const { RefCell::new(None) };
    /// An editor action is queued and not yet delivered (guards e.g. a double Cmd+C).
    static ACTION_IN_FLIGHT: Cell<bool> = const { Cell::new(false) };
}

/// A command from a key press or a toolbar button.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EditorCommand {
    Key(KeyCommand),
    Color(Rgba),
    Stroke(f32),
}

/// Runs `f` on the controller as a short `App` borrow. `None` if the `App` is busy or not
/// editing (the event is then simply dropped).
fn with_controller<R>(f: impl FnOnce(&mut EditorController) -> R) -> Option<R> {
    let mut out = None;
    crate::try_with_app(|app| {
        if let Some(c) = app.controller() {
            out = Some(f(c));
        }
    });
    out
}

/// IME marked-text bookkeeping (pure). Marked text is committed into the pending text
/// before anything that would end or export the text, exactly once.
#[derive(Debug, Default)]
struct Composition {
    marked: String,
    /// The last flushed string, so an IME that echoes it back through `insertText` right
    /// after we flushed/discarded does not insert it twice.
    flushed: Option<String>,
}

impl Composition {
    fn set_marked(&mut self, s: &str) {
        self.flushed = None;
        self.marked.clear();
        self.marked.push_str(s);
    }

    fn is_empty(&self) -> bool {
        self.marked.is_empty()
    }

    fn utf16_len(&self) -> usize {
        self.marked.encode_utf16().count()
    }

    /// Takes the marked text to commit (emptying it first), or `None` if there is none.
    fn take_for_commit(&mut self) -> Option<String> {
        if self.marked.is_empty() {
            return None;
        }
        let taken = std::mem::take(&mut self.marked);
        self.flushed = Some(taken.clone());
        Some(taken)
    }

    /// The IME committed `s`; returns whether it should be inserted (false for an echo of
    /// the text we just flushed).
    fn accept_insert(&mut self, s: &str) -> bool {
        self.marked.clear();
        self.flushed.take().is_none_or(|f| f != s)
    }

    /// Forgets the echo guard (a new key press starts fresh input).
    fn new_input(&mut self) {
        self.flushed = None;
    }

    /// Drops everything without committing (the editor is closing).
    fn clear(&mut self) {
        self.marked.clear();
        self.flushed = None;
    }
}

struct ViewState {
    /// `None` once the editor is closed.
    on_action: Option<Rc<OnAction>>,
    /// IME marked text currently shown as composition.
    comp: Composition,
    toolbar: Option<Weak<ToolbarView>>,
}

pub struct EditorViewIvars {
    state: RefCell<ViewState>,
}

define_class!(
    #[unsafe(super(NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SnaprEditorWindow"]
    struct EditorNSWindow;

    impl EditorNSWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            true
        }

        /// Keep the window exactly over the region (no push below the menu bar).
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(&self, rect: CGRect, _screen: Option<&NSScreen>) -> CGRect {
            rect
        }
    }
);

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SnaprEditorView"]
    #[ivars = EditorViewIvars]
    pub struct EditorView;

    impl EditorView {
        /// Top-left origin: view points are document points.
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
            let cursor = match with_controller(|c| c.tool()) {
                Some(Tool::Select) | None => NSCursor::arrowCursor(),
                Some(Tool::Text) => NSCursor::IBeamCursor(),
                Some(_) => NSCursor::crosshairCursor(),
            };
            self.addCursorRect_cursor(self.bounds(), &cursor);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            self.draw();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let (p, m) = self.pointer(event);
            // A Text click commits the previous text: put the IME's marked word in first.
            self.flush_composition();
            with_controller(|c| c.pointer_down(p, m));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let (p, m) = self.pointer(event);
            with_controller(|c| c.pointer_move(p, m));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let (p, m) = self.pointer(event);
            with_controller(|c| c.pointer_up(p, m));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {
            self.flush_composition();
            self.dispatch(EditorCommand::Key(KeyCommand::CommitText));
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            self.handle_key(event);
        }
    }

    unsafe impl NSObjectProtocol for EditorView {}

    unsafe impl NSTextInputClient for EditorView {
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, string: &AnyObject, _replacement: NSRange) {
            let s = text_of(string);
            let accept = self.ivars().state.borrow_mut().comp.accept_insert(&s);
            if accept {
                with_controller(|c| c.text_input(&s));
            } else {
                // Echo of a word we already committed: just drop the controller's copy.
                with_controller(|c| c.set_composition(""));
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(doCommandBySelector:))]
        fn do_command_by_selector(&self, selector: Sel) {
            // Return inserts a newline and Backspace deletes the last pending char; other
            // editing commands (moves, forward delete) are not supported and are ignored.
            if selector == sel!(insertNewline:) || selector == sel!(insertLineBreak:) {
                with_controller(|c| c.text_input("\n"));
                self.setNeedsDisplay(true);
            } else if selector == sel!(deleteBackward:) {
                with_controller(|c| c.backspace());
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(&self, string: &AnyObject, _selected: NSRange, _replacement: NSRange) {
            let s = text_of(string);
            self.ivars().state.borrow_mut().comp.set_marked(&s);
            with_controller(|c| c.set_composition(&s));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(unmarkText))]
        /// Accepts the marked text as currently displayed (Apple's documented semantics).
        fn unmark_text(&self) {
            let taken = self.ivars().state.borrow_mut().comp.take_for_commit();
            if let Some(m) = taken {
                with_controller(|c| c.text_input(&m));
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange {
            NSRange::new(self.marked_len(), 0)
        }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            match self.marked_len() {
                0 => NSRange::new(NSNotFound as NSUInteger, 0),
                len => NSRange::new(0, len),
            }
        }

        #[unsafe(method(hasMarkedText))]
        fn has_marked_text(&self) -> bool {
            self.marked_len() > 0
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn attributed_substring(
            &self,
            _range: NSRange,
            _actual: NSRangePointer,
        ) -> Option<Retained<NSAttributedString>> {
            None
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn valid_attributes_for_marked_text(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect_for_character_range(&self, _range: NSRange, _actual: NSRangePointer) -> CGRect {
            self.text_anchor_on_screen()
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn character_index_for_point(&self, _point: CGPoint) -> NSUInteger {
            NSNotFound as NSUInteger
        }
    }
);

/// The plain string of an `NSString` or `NSAttributedString` argument.
fn text_of(obj: &AnyObject) -> String {
    if let Some(a) = obj.downcast_ref::<NSAttributedString>() {
        a.string().to_string()
    } else if let Some(s) = obj.downcast_ref::<NSString>() {
        s.to_string()
    } else {
        String::new()
    }
}

fn cg(r: Rect) -> CGRect {
    CGRect::new(CGPoint::new(r.x.into(), r.y.into()), CGSize::new(r.w.into(), r.h.into()))
}

fn mods_of(flags: NSEventModifierFlags) -> Mods {
    Mods {
        cmd: flags.contains(NSEventModifierFlags::Command),
        shift: flags.contains(NSEventModifierFlags::Shift),
        ctrl: flags.contains(NSEventModifierFlags::Control),
        alt: flags.contains(NSEventModifierFlags::Option),
    }
}

/// What one `drawRect:` needs, computed under a short `App` borrow.
struct Frame {
    image: Image,
    selection: Option<Rect>,
    text_box: Option<Rect>,
}

/// Renders the document plus the in-progress preview (a moved copy replaces its original)
/// at native pixels, without touching the real document.
fn render_frame(c: &EditorController) -> Frame {
    let doc = c.document();
    let mut shapes = doc.shapes.clone();
    if let Some(p) = c.preview_shape() {
        match shapes.iter_mut().find(|s| p.id != 0 && s.id == p.id) {
            Some(s) => *s = p.clone(),
            None => shapes.push(p.clone()),
        }
    }
    let selection = c
        .selected()
        .and_then(|id| shapes.iter().find(|s| s.id == id))
        .map(|s| s.bounds());
    let text_box = if c.is_editing_text() {
        c.preview_shape().map(|s| {
            let b = s.bounds();
            let line_h = match &s.kind {
                ShapeKind::Text { size, .. } => size * 1.2,
                _ => b.h,
            };
            Rect { w: b.w.max(MIN_TEXT_BOX_W), h: b.h.max(line_h), ..b }
        })
    } else {
        None
    };
    Frame { image: render_with_shapes(doc, &shapes, doc.scale), selection, text_box }
}

fn stroke_dashed(r: Rect) {
    let path = NSBezierPath::bezierPathWithRect(cg(Rect {
        x: r.x - 1.5,
        y: r.y - 1.5,
        w: r.w + 3.0,
        h: r.h + 3.0,
    }));
    path.setLineWidth(1.0);
    // SAFETY: `DASH` holds exactly the 2 values passed as the count.
    unsafe { path.setLineDash_count_phase(DASH.as_ptr(), DASH.len() as _, 0.0) };
    NSColor::controlAccentColor().setStroke();
    path.stroke();
}

impl EditorView {
    fn new(mtm: MainThreadMarker, frame: CGRect, on_action: OnAction) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(EditorViewIvars {
            state: RefCell::new(ViewState {
                on_action: Some(Rc::new(on_action)),
                comp: Composition::default(),
                toolbar: None,
            }),
        });
        // SAFETY: NSView's designated initializer on a fresh allocation.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn pointer(&self, event: &NSEvent) -> (Point, Modifiers) {
        let p = self.convertPoint_fromView(event.locationInWindow(), None);
        let shift = event.modifierFlags().contains(NSEventModifierFlags::Shift);
        (Point { x: p.x as f32, y: p.y as f32 }, Modifiers { shift })
    }

    fn marked_len(&self) -> NSUInteger {
        self.ivars().state.borrow().comp.utf16_len()
    }

    fn draw(&self) {
        let bounds = self.bounds();
        let Some(frame) = with_controller(|c| render_frame(c)) else {
            return;
        };
        match image_to_nsimage(&frame.image, bounds.size) {
            Ok(image) => draw_image(&image, bounds),
            Err(e) => eprintln!("snapr: could not draw the editor image: {e}"),
        }
        for r in [frame.selection, frame.text_box].into_iter().flatten() {
            stroke_dashed(r);
        }
    }

    fn handle_key(&self, event: &NSEvent) {
        self.ivars().state.borrow_mut().comp.new_input();
        let mods = mods_of(event.modifierFlags());
        let chars = event
            .charactersIgnoringModifiers()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let Some(editing) = with_controller(|c| c.is_editing_text()) else {
            return;
        };
        // While the IME is composing, plain keys (Esc, Delete, letters) belong to it.
        if editing && self.marked_len() > 0 && !mods.cmd && !mods.ctrl {
            return self.interpret(event);
        }
        match map_key(&chars, event.keyCode(), mods, editing) {
            Some(cmd) => self.dispatch(EditorCommand::Key(cmd)),
            None if editing && !mods.cmd => self.interpret(event),
            // Swallow everything else (no beep).
            None => {}
        }
    }

    /// Hands a key event to the text input system (→ NSTextInputClient methods).
    fn interpret(&self, event: &NSEvent) {
        self.interpretKeyEvents(&NSArray::from_slice(&[event]));
    }

    /// Executes a key/toolbar command.
    pub fn dispatch(&self, cmd: EditorCommand) {
        // Anything that commits, exports, undoes or switches tools must see the IME's
        // marked word as typed text first. Color/stroke changes leave the composition alone.
        if !matches!(cmd, EditorCommand::Color(_) | EditorCommand::Stroke(_)) {
            self.flush_composition();
        }
        match cmd {
            EditorCommand::Key(KeyCommand::Copy) => return self.fire(EditorAction::Copy),
            EditorCommand::Key(KeyCommand::QuickSave) => return self.fire(EditorAction::QuickSave),
            EditorCommand::Key(KeyCommand::SaveAs) => return self.fire(EditorAction::SaveAs),
            EditorCommand::Key(KeyCommand::Cancel) => return self.fire(EditorAction::Cancel),
            EditorCommand::Key(KeyCommand::Undo) => {
                with_controller(|c| c.undo());
            }
            EditorCommand::Key(KeyCommand::Redo) => {
                with_controller(|c| c.redo());
            }
            EditorCommand::Key(KeyCommand::Delete) => {
                with_controller(|c| c.delete_selected());
            }
            EditorCommand::Key(KeyCommand::CommitText) => {
                with_controller(|c| c.commit_text());
            }
            EditorCommand::Key(KeyCommand::SelectTool(t)) => {
                with_controller(|c| c.set_tool(t));
                if let Some(window) = self.window() {
                    window.invalidateCursorRectsForView(self);
                }
            }
            EditorCommand::Color(color) => {
                with_controller(|c| c.set_color(color));
            }
            EditorCommand::Stroke(w) => {
                with_controller(|c| c.set_stroke(w));
            }
        }
        self.setNeedsDisplay(true);
        self.refresh_toolbar();
    }

    /// Queues `action` for the `App` on the next main-queue turn (outside this event
    /// handler, since the action may close this window). Ignored while one is queued.
    fn fire(&self, action: EditorAction) {
        if ACTION_IN_FLIGHT.with(Cell::get) {
            return;
        }
        let Some(cb) = self.ivars().state.borrow().on_action.clone() else {
            return;
        };
        ACTION_IN_FLIGHT.with(|f| f.set(true));
        mainq::defer(move || {
            cb(action);
            ACTION_IN_FLIGHT.with(|f| f.set(false));
        });
    }

    /// Commits the IME's marked text into the pending text (once; the local copy is cleared
    /// before anything else runs) and tells the IME the composition is over.
    fn flush_composition(&self) {
        let taken = self.ivars().state.borrow_mut().comp.take_for_commit();
        let Some(marked) = taken else { return };
        with_controller(|c| c.text_input(&marked));
        if let Some(ctx) = self.inputContext() {
            ctx.discardMarkedText();
        }
    }

    /// Drops IME marked text without committing it (the editor is closing).
    fn discard_composition(&self) {
        let had_marked = {
            let mut st = self.ivars().state.borrow_mut();
            let had = !st.comp.is_empty();
            st.comp.clear();
            had
        };
        if had_marked {
            if let Some(ctx) = self.inputContext() {
                ctx.discardMarkedText();
            }
        }
    }

    fn refresh_toolbar(&self) {
        let Some(active) = with_controller(|c| Active {
            tool: Some(c.tool()),
            color: Some(c.color()),
            stroke: Some(c.stroke()),
        }) else {
            return;
        };
        let toolbar = self.ivars().state.borrow().toolbar.as_ref().and_then(Weak::load);
        if let Some(toolbar) = toolbar {
            toolbar.set_active(active);
        }
    }

    /// A small rect at the pending text's origin, in screen coordinates, for the IME
    /// candidate window.
    fn text_anchor_on_screen(&self) -> CGRect {
        let at = with_controller(|c| match c.preview_shape().map(|s| &s.kind) {
            Some(ShapeKind::Text { origin, size, .. }) => Some((*origin, f64::from(*size) * 1.2)),
            _ => None,
        })
        .flatten();
        let (origin, h) = at.unwrap_or((Point { x: 0.0, y: 0.0 }, FALLBACK_LINE_H));
        let local = CGRect::new(
            CGPoint::new(origin.x.into(), origin.y.into()),
            CGSize::new(1.0, h),
        );
        let in_window = self.convertRect_toView(local, None);
        match self.window() {
            Some(window) => window.convertRectToScreen(in_window),
            None => in_window,
        }
    }

    /// Detaches the view from the `App` and the toolbar (called when the editor closes).
    fn detach(&self) {
        self.discard_composition();
        let mut st = self.ivars().state.borrow_mut();
        st.on_action = None;
        st.toolbar = None;
    }
}

/// Runs a toolbar item through the active editor's dispatch (no-op if none is open).
pub fn dispatch_item(item: Item) {
    let cmd = match item {
        Item::Tool(t) => EditorCommand::Key(KeyCommand::SelectTool(t)),
        Item::Color(c) => EditorCommand::Color(c),
        Item::Stroke(w) => EditorCommand::Stroke(w),
        Item::Undo => EditorCommand::Key(KeyCommand::Undo),
        Item::Redo => EditorCommand::Key(KeyCommand::Redo),
        Item::Copy => EditorCommand::Key(KeyCommand::Copy),
        Item::Save => EditorCommand::Key(KeyCommand::QuickSave),
        Item::SaveAs => EditorCommand::Key(KeyCommand::SaveAs),
    };
    if let Some(view) = active_view() {
        view.dispatch(cmd);
    }
}

fn active_view() -> Option<Retained<EditorView>> {
    ACTIVE.with(|a| a.borrow().as_ref().and_then(Weak::load))
}

/// `Some(is_editing_text)` while an editor is open, else `None`. A busy `App` (e.g. during
/// the Save As modal) reads as not editing text.
pub fn active_editing_text() -> Option<bool> {
    active_view().map(|_| with_controller(|c| c.is_editing_text()).unwrap_or(false))
}

/// Runs `cmd` on the active editor exactly like the matching key press (IME flush, the
/// one-action-in-flight guard). Returns false when no editor is open.
pub fn dispatch_key(cmd: KeyCommand) -> bool {
    let Some(view) = active_view() else { return false };
    view.ivars().state.borrow_mut().comp.new_input();
    view.dispatch(EditorCommand::Key(cmd));
    true
}

/// Initial toolbar highlight, once the `App` borrow that opened the editor has ended.
fn refresh_active() {
    if let Some(view) = active_view() {
        view.refresh_toolbar();
        view.setNeedsDisplay(true);
    }
}

/// The area the toolbar may occupy, in display-local top-left points: the screen's visible
/// frame (no menu bar, no Dock).
fn toolbar_bounds(info: &DisplayInfo) -> Rect {
    global_to_display_local(info.visible, info.frame)
}

/// An open editor. Dropping it closes the windows and frees all state.
pub struct EditorWindow {
    window: Retained<EditorNSWindow>,
    view: Retained<EditorView>,
    toolbar: Toolbar,
}

impl EditorWindow {
    /// Opens the editor over `region` (display-local points of the captured display) with
    /// its toolbar. Must not touch the `App` (it may be borrowed by the caller): the view
    /// reaches the controller lazily in later events. `on_action` is called on a later
    /// main-queue turn, at most one action at a time.
    pub fn open(region: Rect, info: DisplayInfo, on_action: OnAction) -> Result<EditorWindow, String> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| "the editor must run on the main thread".to_string())?;
        if region.w <= 0.0 || region.h <= 0.0 {
            return Err("empty editor region".into());
        }
        let frame = cg(display_local_to_global(region, info.frame));
        let view = EditorView::new(mtm, CGRect::new(CGPoint::ZERO, frame.size), on_action);
        let window = new_window(mtm, frame);
        window.setContentView(Some(&view));
        window.setFrame_display(frame, false);

        let toolbar = Toolbar::new(mtm, levels::toolbar());
        // Keep the toolbar out of the Dock and menu bar areas.
        let local = toolbar::place(region, Toolbar::size(), toolbar_bounds(&info));
        toolbar.set_frame(display_local_to_global(local, info.frame));
        view.ivars().state.borrow_mut().toolbar = Some(Weak::from_retained(toolbar.view()));

        ACTIVE.with(|a| *a.borrow_mut() = Some(Weak::from_retained(&view)));
        ACTION_IN_FLIGHT.with(|f| f.set(false));

        let app = NSApplication::sharedApplication(mtm);
        // The app may have been hidden when the last capture closed.
        app.unhide(None);
        // `activateIgnoringOtherApps:` is deprecated since macOS 14, but the cooperative
        // `activate` may not bring an accessory app forward; key events need it frontmost.
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        window.makeKeyAndOrderFront(None);
        // SAFETY: both windows are alive and owned by this `EditorWindow`.
        unsafe { window.addChildWindow_ordered(toolbar.window(), NSWindowOrderingMode::Above) };
        window.makeFirstResponder(Some(&view));
        window.invalidateCursorRectsForView(&view);
        mainq::defer(refresh_active);
        Ok(EditorWindow { window, view, toolbar })
    }

    /// Closes the editor and toolbar windows without reporting. Idempotent.
    pub fn close(&self) {
        ACTIVE.with(|a| {
            let mut a = a.borrow_mut();
            let ours = a
                .as_ref()
                .and_then(Weak::load)
                .is_none_or(|v| std::ptr::eq(&*v, &*self.view));
            if ours {
                *a = None;
            }
        });
        self.view.detach();
        self.window.removeChildWindow(self.toolbar.window());
        self.toolbar.close();
        self.window.orderOut(None);
        self.window.close();
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        self.close();
    }
}

fn new_window(mtm: MainThreadMarker, frame: CGRect) -> Retained<EditorNSWindow> {
    let this = mtm.alloc::<EditorNSWindow>().set_ivars(());
    // SAFETY: NSWindow's designated initializer on a fresh allocation.
    let window: Retained<EditorNSWindow> = unsafe {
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
    window.setLevel(levels::editor());
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    window.setHasShadow(true);
    // A draw skipped while the `App` is busy (e.g. the very first display, which happens
    // inside `App::on_selection`) shows the identical live screen instead of a gray flash.
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window
}

#[cfg(test)]
mod composition_tests {
    use super::*;

    #[test]
    fn flush_with_marked_text_commits_it_exactly_once() {
        let mut c = Composition::default();
        c.set_marked("Việt");
        assert_eq!(c.take_for_commit().as_deref(), Some("Việt"));
        assert!(c.is_empty());
        assert_eq!(c.take_for_commit(), None);
    }

    #[test]
    fn flush_with_empty_marked_does_nothing() {
        let mut c = Composition::default();
        assert_eq!(c.take_for_commit(), None);
        c.set_marked("a");
        c.set_marked("");
        assert_eq!(c.take_for_commit(), None);
    }

    #[test]
    fn unmark_then_insert_of_same_string_does_not_double_insert() {
        let mut c = Composition::default();
        c.set_marked("Việt");
        assert_eq!(c.take_for_commit().as_deref(), Some("Việt")); // unmarkText / flush
        assert!(!c.accept_insert("Việt")); // IME echo
        assert!(c.accept_insert("Việt")); // the echo guard is single-use
    }

    #[test]
    fn insert_of_other_text_after_flush_is_accepted() {
        let mut c = Composition::default();
        c.set_marked("ab");
        c.take_for_commit();
        assert!(c.accept_insert("x"));
    }

    #[test]
    fn new_marked_text_or_key_resets_echo_guard() {
        let mut c = Composition::default();
        c.set_marked("ab");
        c.take_for_commit();
        c.set_marked("a");
        assert!(c.accept_insert("ab"));
        let mut c = Composition::default();
        c.set_marked("ab");
        c.take_for_commit();
        c.new_input();
        assert!(c.accept_insert("ab"));
    }

    #[test]
    fn insert_clears_marked_text() {
        let mut c = Composition::default();
        c.set_marked("tiê");
        assert!(c.accept_insert("tiếng"));
        assert!(c.is_empty());
        assert_eq!(c.utf16_len(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapr_core::Config;

    fn ctl() -> EditorController {
        let base = Image { width: 200, height: 100, rgba: vec![255; 200 * 100 * 4] };
        EditorController::new(Document::new(base, 2.0), &Config::default())
    }

    fn drag(c: &mut EditorController, a: (f32, f32), b: (f32, f32)) {
        let m = Modifiers::default();
        c.pointer_down(Point { x: a.0, y: a.1 }, m);
        c.pointer_move(Point { x: b.0, y: b.1 }, m);
        c.pointer_up(Point { x: b.0, y: b.1 }, m);
    }

    #[test]
    fn render_frame_is_native_pixels_and_leaves_document_untouched() {
        let mut c = ctl();
        c.set_tool(Tool::Rect);
        c.pointer_down(Point { x: 10.0, y: 10.0 }, Modifiers::default());
        c.pointer_move(Point { x: 40.0, y: 30.0 }, Modifiers::default());
        let f = render_frame(&c);
        assert_eq!((f.image.width, f.image.height), (200, 100));
        assert!(c.document().shapes.is_empty());
        // The preview rect is drawn: its top-left corner pixel is no longer white.
        let i = (20 * 200 + 20) * 4;
        assert_ne!(&f.image.rgba[i..i + 4], &[255, 255, 255, 255]);
    }

    #[test]
    fn render_frame_moved_preview_replaces_original_and_outlines_selection() {
        let mut c = ctl();
        c.set_tool(Tool::Blur);
        drag(&mut c, (10.0, 10.0), (30.0, 30.0));
        c.set_tool(Tool::Select);
        c.pointer_down(Point { x: 20.0, y: 20.0 }, Modifiers::default());
        c.pointer_move(Point { x: 40.0, y: 25.0 }, Modifiers::default());
        let f = render_frame(&c);
        let sel = f.selection.expect("selected shape outlined");
        assert_eq!((sel.x, sel.y, sel.w, sel.h), (30.0, 15.0, 20.0, 20.0));
        assert!(f.text_box.is_none());
    }

    #[test]
    fn render_frame_text_box_while_editing_text() {
        let mut c = ctl();
        c.set_tool(Tool::Text);
        c.pointer_down(Point { x: 5.0, y: 6.0 }, Modifiers::default());
        let f = render_frame(&c);
        let b = f.text_box.expect("text box while editing");
        assert_eq!((b.x, b.y), (5.0, 6.0));
        assert!(b.w >= MIN_TEXT_BOX_W && b.h > 0.0);
    }

    #[test]
    fn toolbar_bounds_is_the_display_local_visible_frame() {
        // 1440x900 primary display, 25 pt menu bar, 80 pt Dock at the bottom.
        let info = DisplayInfo {
            frame: Rect { x: 0.0, y: 0.0, w: 1440.0, h: 900.0 },
            visible: Rect { x: 0.0, y: 80.0, w: 1440.0, h: 795.0 },
            scale: 2.0,
        };
        assert_eq!(toolbar_bounds(&info), Rect { x: 0.0, y: 25.0, w: 1440.0, h: 795.0 });
        // A secondary display above the primary, with no Dock/menu bar.
        let f = Rect { x: 0.0, y: 900.0, w: 2560.0, h: 1440.0 };
        let info = DisplayInfo { frame: f, visible: f, scale: 1.0 };
        assert_eq!(toolbar_bounds(&info), Rect { x: 0.0, y: 0.0, w: 2560.0, h: 1440.0 });
    }

    #[test]
    fn mods_of_reads_each_flag() {
        let f = NSEventModifierFlags::Command | NSEventModifierFlags::Shift;
        assert_eq!(mods_of(f), Mods { cmd: true, shift: true, ctrl: false, alt: false });
        let f = NSEventModifierFlags::Control | NSEventModifierFlags::Option;
        assert_eq!(mods_of(f), Mods { cmd: false, shift: false, ctrl: true, alt: true });
    }
}
