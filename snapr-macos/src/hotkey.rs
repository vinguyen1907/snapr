//! Global hotkey: pure Hotkey -> Carbon mapping plus `RegisterEventHotKey` glue.

use std::cell::Cell;
use std::ffi::c_void;

use snapr_core::platform::PlatformError;
use snapr_core::Hotkey;

use crate::keymap::{self, KeyCommand, Mods};

pub const CMD_KEY: u32 = 0x100;
pub const SHIFT_KEY: u32 = 0x200;
pub const OPTION_KEY: u32 = 0x800;
pub const CONTROL_KEY: u32 = 0x1000;

const EVENT_HOTKEY_EXISTS_ERR: i32 = -9878;

/// ANSI virtual key code for a (lowercase) character, if known.
pub fn keycode_for(c: char) -> Option<u32> {
    Some(match c.to_ascii_lowercase() {
        'a' => 0,
        's' => 1,
        'd' => 2,
        'f' => 3,
        'h' => 4,
        'g' => 5,
        'z' => 6,
        'x' => 7,
        'c' => 8,
        'v' => 9,
        'b' => 11,
        'q' => 12,
        'w' => 13,
        'e' => 14,
        'r' => 15,
        'y' => 16,
        't' => 17,
        '1' => 18,
        '2' => 19,
        '3' => 20,
        '4' => 21,
        '6' => 22,
        '5' => 23,
        '9' => 25,
        '7' => 26,
        '8' => 28,
        '0' => 29,
        'o' => 31,
        'u' => 32,
        'i' => 34,
        'p' => 35,
        'l' => 37,
        'j' => 38,
        'k' => 40,
        'n' => 45,
        'm' => 46,
        _ => return None,
    })
}

/// Maps a hotkey to `(carbon key code, carbon modifier mask)`.
pub fn to_carbon(h: Hotkey) -> Result<(u32, u32), PlatformError> {
    let code = keycode_for(h.key).ok_or_else(|| {
        PlatformError::Other(format!("hotkey key {:?} is not supported (use a-z or 0-9)", h.key))
    })?;
    let mut mods = 0;
    if h.cmd {
        mods |= CMD_KEY;
    }
    if h.shift {
        mods |= SHIFT_KEY;
    }
    if h.alt {
        mods |= OPTION_KEY;
    }
    if h.ctrl {
        mods |= CONTROL_KEY;
    }
    Ok((code, mods))
}

/// What a press of the registered global hotkey should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    /// Start a capture (through `App::on_hotkey`).
    Capture,
    /// The editor is open and the combo is one of its shortcuts: run it there.
    EditorCommand(KeyCommand),
}

/// Decides what a hotkey press does. `RegisterEventHotKey` combos are matched before the
/// focused window sees the key, so the editor never gets a `keyDown:` for them; when an
/// editor is open, the combo is translated exactly as a real key press would be.
pub fn hotkey_action(h: &Hotkey, editor_active: bool, editing_text: bool) -> HotkeyAction {
    if !editor_active {
        return HotkeyAction::Capture;
    }
    let mods = Mods { cmd: h.cmd, shift: h.shift, ctrl: h.ctrl, alt: h.alt };
    // Hotkey keys are single characters (never Esc/Delete), so the key code only matters
    // for keymap's special keys; an unknown key gets a code that matches none of them.
    let code = keycode_for(h.key).and_then(|c| u16::try_from(c).ok()).unwrap_or(u16::MAX);
    match keymap::map_key(&h.key.to_string(), code, mods, editing_text) {
        Some(cmd) => HotkeyAction::EditorCommand(cmd),
        None => HotkeyAction::Capture,
    }
}

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

/// The global hotkeys snapr can hold at once; the discriminant is the Carbon hotkey id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Capture = 1,
    Clipboard = 2,
}

type EventHandler = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: EventHandler,
        num_types: usize, // ItemCount = unsigned long
        types: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        id: EventHotKeyID,
        target: *mut c_void,
        options: u32,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn GetEventParameter(
        event: *mut c_void,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        buffer_size: usize, // ByteCount = unsigned long
        actual_size: *mut usize,
        data: *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(hot_key: *mut c_void) -> i32;
}

const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_EVENT_HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");
const SIGNATURE: u32 = u32::from_be_bytes(*b"snpr");

thread_local! {
    /// Indexed by `Slot as usize - 1`.
    static HOTKEY_REFS: Cell<[*mut c_void; 2]> = const { Cell::new([std::ptr::null_mut(); 2]) };
    static HANDLER_INSTALLED: Cell<bool> = const { Cell::new(false) };
    /// The capture combo currently registered, so a press can be translated for the editor.
    static REGISTERED: Cell<Option<Hotkey>> = const { Cell::new(None) };
}

/// The id a hotkey event was registered with.
fn pressed_id(event: *mut c_void) -> Option<u32> {
    let mut id = EventHotKeyID { signature: 0, id: 0 };
    // SAFETY: `event` is the live event being handled; the buffer is an EventHotKeyID of
    // the size passed, and the optional out parameters may be null.
    let st = unsafe {
        GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            std::ptr::null_mut(),
            std::mem::size_of::<EventHotKeyID>(),
            std::ptr::null_mut(),
            (&raw mut id).cast(),
        )
    };
    (st == 0 && id.signature == SIGNATURE).then_some(id.id)
}

extern "C" fn on_hotkey_event(_next: *mut c_void, event: *mut c_void, _user: *mut c_void) -> i32 {
    if pressed_id(event) == Some(Slot::Clipboard as u32) {
        crate::notch::toggle_clipboard();
        return 0;
    }
    // Delivered on the main thread by the application event target. The hotkey is matched
    // before any window sees the key, so with the editor focused it never gets a keyDown:
    // for this combo; run the editor's own shortcut for it instead (if it is one).
    let editing_text = crate::editor::active_editing_text();
    let action = match REGISTERED.with(Cell::get) {
        Some(h) => hotkey_action(&h, editing_text.is_some(), editing_text.unwrap_or(false)),
        None => HotkeyAction::Capture,
    };
    match action {
        HotkeyAction::EditorCommand(cmd) if crate::editor::dispatch_key(cmd) => {}
        _ => crate::trigger_capture(),
    }
    0
}

fn swap_ref(slot: Slot, new: *mut c_void) -> *mut c_void {
    HOTKEY_REFS.with(|r| {
        let mut refs = r.get();
        let old = std::mem::replace(&mut refs[slot as usize - 1], new);
        r.set(refs);
        old
    })
}

/// Releases the hotkey in `slot`, if any. Main thread only.
pub fn unregister(slot: Slot) {
    let old = swap_ref(slot, std::ptr::null_mut());
    if slot == Slot::Capture {
        REGISTERED.with(|r| r.set(None));
    }
    if !old.is_null() {
        // SAFETY: `old` came from a successful RegisterEventHotKey and is unregistered once.
        unsafe { UnregisterEventHotKey(old) };
    }
}

/// Registers `h` as the global hotkey of `slot`, first unregistering any previous one.
/// Must be called on the main thread.
pub fn register(slot: Slot, h: Hotkey) -> Result<(), PlatformError> {
    let (code, mods) = to_carbon(h)?;
    unregister(slot);
    // SAFETY: plain Carbon calls with valid pointers; handler is an `extern "C"` fn.
    unsafe {
        if !HANDLER_INSTALLED.with(Cell::get) {
            let spec = EventTypeSpec {
                event_class: K_EVENT_CLASS_KEYBOARD,
                event_kind: K_EVENT_HOT_KEY_PRESSED,
            };
            let mut handler_ref = std::ptr::null_mut();
            let st = InstallEventHandler(
                GetApplicationEventTarget(),
                on_hotkey_event,
                1,
                &spec,
                std::ptr::null_mut(),
                &mut handler_ref,
            );
            if st != 0 {
                return Err(PlatformError::Other(format!("InstallEventHandler failed ({st})")));
            }
            HANDLER_INSTALLED.with(|c| c.set(true));
        }
        let mut hk = std::ptr::null_mut();
        let st = RegisterEventHotKey(
            code,
            mods,
            EventHotKeyID { signature: SIGNATURE, id: slot as u32 },
            GetApplicationEventTarget(),
            0,
            &mut hk,
        );
        match st {
            0 => {
                swap_ref(slot, hk);
                if slot == Slot::Capture {
                    REGISTERED.with(|r| r.set(Some(h)));
                }
                Ok(())
            }
            EVENT_HOTKEY_EXISTS_ERR => Err(PlatformError::HotkeyTaken),
            other => Err(PlatformError::Other(format!("RegisterEventHotKey failed ({other})"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hk(s: &str) -> Hotkey {
        Hotkey::parse(s).unwrap()
    }

    #[test]
    fn hotkey_cmd_shift_s_maps_to_keycode_1_and_cmd_shift_mask() {
        assert_eq!(to_carbon(hk("cmd+shift+s")), Ok((1, 0x100 | 0x200)));
        assert_eq!(to_carbon(hk("ctrl+alt+0")), Ok((29, 0x1000 | 0x800)));
    }

    #[test]
    fn unmappable_key_is_an_error() {
        let hk = Hotkey { cmd: true, shift: false, ctrl: false, alt: false, key: '-' };
        match to_carbon(hk) {
            Err(PlatformError::Other(m)) => assert!(m.contains("not supported")),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn default_hotkey_in_editor_is_save_as() {
        let h = hk("cmd+shift+s");
        assert_eq!(hotkey_action(&h, true, false), HotkeyAction::EditorCommand(KeyCommand::SaveAs));
        assert_eq!(hotkey_action(&h, true, true), HotkeyAction::EditorCommand(KeyCommand::SaveAs));
    }

    #[test]
    fn default_hotkey_without_editor_captures() {
        assert_eq!(hotkey_action(&hk("cmd+shift+s"), false, false), HotkeyAction::Capture);
    }

    #[test]
    fn custom_non_editor_hotkey_in_editor_captures() {
        assert_eq!(hotkey_action(&hk("cmd+shift+x"), true, false), HotkeyAction::Capture);
        assert_eq!(hotkey_action(&hk("ctrl+alt+0"), true, true), HotkeyAction::Capture);
    }

    #[test]
    fn ctrl_c_hotkey_in_editor_is_copy() {
        let h = hk("ctrl+c");
        assert_eq!(hotkey_action(&h, true, false), HotkeyAction::EditorCommand(KeyCommand::Copy));
        assert_eq!(hotkey_action(&h, false, false), HotkeyAction::Capture);
    }

    #[test]
    fn all_letters_and_digits_map_uniquely() {
        let mut seen = std::collections::HashSet::new();
        for c in ('a'..='z').chain('0'..='9') {
            assert!(seen.insert(keycode_for(c).unwrap()), "{c}");
        }
    }
}
