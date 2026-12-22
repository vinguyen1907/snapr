//! Pasting into the app in front: finds out what has the keyboard focus there through the
//! Accessibility API, then sends Cmd+V. Both need the user's Accessibility permission.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::msg_send;
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CFRetained, CFString, CFType};
use objc2_foundation::{ns_string, NSDictionary, NSNumber, NSString};

/// Lets the keyboard return to the app in front after the panel closes.
const FOCUS_DELAY: Duration = Duration::from_millis(80);
/// A hung app must not hang snapr.
const AX_TIMEOUT_SECS: f32 = 0.25;
const KEY_V: u16 = 9;
const FLAG_COMMAND: u64 = 0x10_0000;
const SESSION_EVENT_TAP: u32 = 1;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> *mut CFType;
    fn AXUIElementSetMessagingTimeout(element: *const CFType, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: *const CFType,
        attribute: *const CFString,
        value: *mut *mut CFType,
    ) -> i32;
    fn AXUIElementIsAttributeSettable(
        element: *const CFType,
        attribute: *const CFString,
        settable: *mut u8,
    ) -> i32;
    fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> *mut CFType;
    fn CGEventSetFlags(event: *const CFType, flags: u64);
    fn CGEventPost(tap: u32, event: *const CFType);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Paste into the app with this process id.
    Paste(i32),
    /// The focus is not a text input: copying is all there is to do.
    CopyOnly,
    /// snapr may not look or paste yet.
    NoPermission,
}

/// Decides from the focused element's role. Many apps (Electron, browsers, GPU-drawn
/// terminals) do not describe their focus; those get the paste, since Cmd+V outside a text
/// input does nothing there. Finder is the exception: there it would copy files.
fn is_text_input(role: Option<&str>, editable_selection: bool, in_finder: bool) -> bool {
    match role {
        Some("AXTextField" | "AXTextArea" | "AXComboBox") => true,
        _ if editable_selection => true,
        None | Some("AXWebArea" | "AXWindow" | "AXUnknown") => !in_finder,
        Some(_) => false,
    }
}

/// Takes ownership of a +1 reference returned by a Create or Copy function.
fn owned(p: *mut CFType) -> Option<CFRetained<CFType>> {
    // SAFETY: callers pass null or a valid CF object they own one reference to.
    NonNull::new(p).map(|p| unsafe { CFRetained::from_raw(p) })
}

fn attribute(element: &CFType, name: &str) -> Option<CFRetained<CFType>> {
    let mut value = ptr::null_mut();
    // SAFETY: a valid element and name; on success `value` is an owned CF object.
    let err = unsafe {
        AXUIElementCopyAttributeValue(element, &*CFString::from_str(name), &mut value)
    };
    if err == 0 { owned(value) } else { None }
}

fn is_settable(element: &CFType, name: &str) -> bool {
    let mut settable = 0;
    // SAFETY: a valid element, name and out pointer.
    let err = unsafe {
        AXUIElementIsAttributeSettable(element, &*CFString::from_str(name), &mut settable)
    };
    err == 0 && settable != 0
}

/// Where a paste would go right now. The panel takes the keyboard without activating
/// snapr, so the frontmost app is still the one the user came from.
pub fn target() -> Target {
    // SAFETY: no arguments, no side effects.
    if unsafe { AXIsProcessTrusted() } == 0 {
        return Target::NoPermission;
    }
    let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
        return Target::CopyOnly;
    };
    // SAFETY: `processIdentifier` returns a pid_t.
    let pid: i32 = unsafe { msg_send![&app, processIdentifier] };
    if pid <= 0 || pid == std::process::id() as i32 {
        return Target::CopyOnly;
    }
    // SAFETY: any pid is accepted; the result is owned by the caller.
    let Some(ax_app) = owned(unsafe { AXUIElementCreateApplication(pid) }) else {
        return Target::CopyOnly;
    };
    // SAFETY: a valid element.
    unsafe { AXUIElementSetMessagingTimeout(&*ax_app, AX_TIMEOUT_SECS) };
    let focused = attribute(&ax_app, "AXFocusedUIElement");
    let role = focused
        .as_ref()
        .and_then(|f| attribute(f, "AXRole"))
        .and_then(|r| r.downcast_ref::<CFString>().map(ToString::to_string));
    let editable = focused.as_ref().is_some_and(|f| is_settable(f, "AXSelectedTextRange"));
    let in_finder = app.bundleIdentifier().is_some_and(|b| b.to_string() == "com.apple.finder");
    if is_text_input(role.as_deref(), editable, in_finder) {
        Target::Paste(pid)
    } else {
        Target::CopyOnly
    }
}

/// Shows the system's Accessibility prompt, once per launch.
pub fn ask_permission() {
    thread_local!(static ASKED: Cell<bool> = const { Cell::new(false) });
    if ASKED.replace(true) {
        return;
    }
    let options: objc2::rc::Retained<NSDictionary<NSString, NSNumber>> = NSDictionary::from_slices(
        &[ns_string!("AXTrustedCheckOptionPrompt")],
        &[&*NSNumber::numberWithBool(true)],
    );
    // SAFETY: NSDictionary is toll-free bridged to the CFDictionary this expects.
    unsafe { AXIsProcessTrustedWithOptions(objc2::rc::Retained::as_ptr(&options).cast()) };
}

/// Cmd+V as a key press and release. Uses the physical V key of a QWERTY-type layout.
fn cmd_v() -> Option<[CFRetained<CFType>; 2]> {
    let key = |down| {
        // SAFETY: a null source is allowed; the result is owned by the caller.
        let e = owned(unsafe { CGEventCreateKeyboardEvent(ptr::null(), KEY_V, down) })?;
        // Set explicitly, so modifiers still held from the hotkey do not leak in.
        // SAFETY: a valid event.
        unsafe { CGEventSetFlags(&*e, FLAG_COMMAND) };
        Some(e)
    };
    Some([key(true)?, key(false)?])
}

/// Sends Cmd+V shortly, provided `pid` is still in front by then.
pub fn paste_soon(pid: i32) {
    let Ok(when) = DispatchTime::try_from(FOCUS_DELAY) else { return };
    let _ = DispatchQueue::main().after(when, move || {
        let front = NSWorkspace::sharedWorkspace().frontmostApplication();
        // SAFETY: `processIdentifier` returns a pid_t.
        let front = front.map(|a| -> i32 { unsafe { msg_send![&a, processIdentifier] } });
        if front != Some(pid) {
            return;
        }
        for e in cmd_v().iter().flatten() {
            // SAFETY: a valid event.
            unsafe { CGEventPost(SESSION_EVENT_TAP, &**e) };
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_inputs_paste_and_other_controls_do_not() {
        for role in ["AXTextField", "AXTextArea", "AXComboBox"] {
            assert!(is_text_input(Some(role), false, false), "{role}");
        }
        for role in ["AXButton", "AXList", "AXOutline", "AXTable"] {
            assert!(!is_text_input(Some(role), false, false), "{role}");
        }
        assert!(is_text_input(Some("AXGroup"), true, false));
    }

    #[test]
    fn undescribed_focus_pastes_except_in_finder() {
        for role in [None, Some("AXWebArea"), Some("AXWindow")] {
            assert!(is_text_input(role, false, false), "{role:?}");
            assert!(!is_text_input(role, false, true), "{role:?}");
        }
        // Renaming a file is a real text field.
        assert!(is_text_input(Some("AXTextField"), false, true));
    }

    #[test]
    fn paste_events_can_be_created() {
        assert!(cmd_v().is_some());
    }
}
