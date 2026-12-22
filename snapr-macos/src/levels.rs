//! Window levels for every snapr window, in one place.
//!
//! The editor and its toolbar sit at the status level, above the Dock (20) and the menu
//! bar (24), so a region near either is fully visible and clickable. The selection overlay
//! and the Save As panel sit one above that, so they are never hidden behind the editor.

use objc2_app_kit::{NSStatusWindowLevel, NSWindowLevel};

/// The borderless editor window.
pub fn editor() -> NSWindowLevel {
    NSStatusWindowLevel
}

/// The toolbar child window (ordered above the editor as a child window).
pub fn toolbar() -> NSWindowLevel {
    NSStatusWindowLevel
}

/// The notch panel: above the menu bar, below the selection overlay.
pub fn notch() -> NSWindowLevel {
    NSStatusWindowLevel
}

/// The fullscreen selection overlay.
pub fn overlay() -> NSWindowLevel {
    NSStatusWindowLevel + 1
}

/// The modal Save As panel shown over the editor.
pub fn save_panel() -> NSWindowLevel {
    NSStatusWindowLevel + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_app_kit::NSMainMenuWindowLevel;

    /// `kCGDockWindowLevel`; AppKit has no named constant for it.
    const DOCK_LEVEL: NSWindowLevel = 20;

    #[test]
    fn editor_and_toolbar_are_above_dock_and_menu_bar() {
        for level in [editor(), toolbar()] {
            assert!(level > DOCK_LEVEL && level > NSMainMenuWindowLevel, "{level}");
        }
    }

    #[test]
    fn overlay_and_save_panel_are_above_the_editor() {
        assert!(overlay() > editor() && overlay() > notch());
        assert!(save_panel() > editor() && save_panel() > toolbar());
    }
}
