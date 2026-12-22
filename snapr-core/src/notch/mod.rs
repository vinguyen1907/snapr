//! Portable state and layout of the notch miniapps. No OS code and no clock access.

pub mod clips;
pub mod layout;
pub mod shelf;
pub mod stats;
pub mod timer;

pub use clips::{is_private_type, Clip, ClipHistory, ClipKind};
pub use layout::{Hit, Notch};
pub use shelf::{Shelf, ShelfItem};
pub use timer::{Event, Phase, Timer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Shelf,
    Clipboard,
    Timer,
    Monitor,
}

impl Tab {
    pub fn title(self) -> &'static str {
        match self {
            Tab::Shelf => "Drop box",
            Tab::Clipboard => "Clipboard",
            Tab::Timer => "Timer",
            Tab::Monitor => "Monitor",
        }
    }

    pub const ALL: [Tab; 4] = [Tab::Shelf, Tab::Clipboard, Tab::Timer, Tab::Monitor];
}

/// Everything the notch shows.
#[derive(Debug)]
pub struct Model {
    pub tab: Tab,
    pub shelf: Shelf,
    pub clips: ClipHistory,
    pub timer: Timer,
    pub stats: stats::Stats,
    pub cpu_history: stats::History,
    /// Scroll offsets in points: horizontal for the shelf, vertical for the clipboard.
    pub shelf_scroll: f32,
    pub clip_scroll: f32,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            tab: Tab::Shelf,
            shelf: Shelf::default(),
            clips: ClipHistory::default(),
            timer: Timer::default(),
            stats: stats::Stats::default(),
            cpu_history: stats::History::default(),
            shelf_scroll: 0.0,
            clip_scroll: 0.0,
        }
    }
}
