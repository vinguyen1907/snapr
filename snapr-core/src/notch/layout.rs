//! Where everything in the notch panel goes. Panel-local points, top-left origin. Drawing
//! and mouse handling use the same rectangles.

use super::{Model, Tab};
use crate::types::{Point, Rect};

pub const PANEL_W: f32 = 620.0;
pub const CONTENT_H: f32 = 212.0;
pub const PAD: f32 = 14.0;
/// Panel height of the header when the display has no notch.
const MIN_HEADER: f32 = 34.0;

const ICON: f32 = 28.0;
const ICON_GAP: f32 = 4.0;
/// Extra width of the active tab, for its title.
const TITLE_W: f32 = 62.0;
/// Width of each side wing of the collapsed notch.
pub const WING: f32 = 58.0;

pub const TILE_W: f32 = 108.0;
pub const TILE_H: f32 = 148.0;
const TILE_GAP: f32 = 8.0;
pub const ROW_H: f32 = 34.0;
const ROW_GAP: f32 = 4.0;
const FOOTER_H: f32 = 26.0;

pub const PRESETS: [u32; 4] = [5, 15, 25, 45];

/// The hardware notch, or a stand-in for displays without one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Notch {
    pub w: f32,
    pub h: f32,
    pub real: bool,
}

impl Notch {
    pub const VIRTUAL: Notch = Notch { w: 120.0, h: 24.0, real: false };

    pub fn header_h(&self) -> f32 {
        self.h.max(MIN_HEADER)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Tab(Tab),
    Capture,
    ShelfAll,
    ShelfItem(u64),
    ShelfRemove(u64),
    ClearShelf,
    Clip(u64),
    ClipPin(u64),
    ClipDelete(u64),
    ClearClips,
    Preset(u32),
    Pomodoro,
    TimerToggle,
    TimerAdd,
    TimerStop,
    CpuChart,
}

/// True when the collapsed notch has something to show in its wings.
pub fn has_activity(m: &Model) -> bool {
    m.timer.is_active() || !m.shelf.items().is_empty()
}

pub fn collapsed_size(m: &Model, n: Notch) -> (f32, f32) {
    match (has_activity(m), n.real) {
        (true, true) => (n.w + 2.0 * WING, n.h),
        // Nothing hides the middle here, so the two labels only need their own width.
        (true, false) => (2.0 * WING, n.h),
        (false, true) => (n.w, n.h),
        (false, false) => (n.w, 5.0),
    }
}

pub fn expanded_size(n: Notch) -> (f32, f32) {
    (PANEL_W, n.header_h() + CONTENT_H)
}

/// The area below the header, inside the padding.
pub fn content(n: Notch) -> Rect {
    Rect { x: PAD, y: n.header_h() + 6.0, w: PANEL_W - 2.0 * PAD, h: CONTENT_H - 6.0 - PAD }
}

/// The scrolling part of the content: everything above the footer line.
pub fn viewport(n: Notch) -> Rect {
    let c = content(n);
    Rect { h: c.h - FOOTER_H - 6.0, ..c }
}

pub fn footer(n: Notch) -> Rect {
    let c = content(n);
    Rect { y: c.y + c.h - FOOTER_H, h: FOOTER_H, ..c }
}

/// Right of the ring on the running timer.
pub fn timer_side(n: Notch) -> Rect {
    let c = content(n);
    Rect { x: c.x + 216.0, w: c.w - 216.0, ..c }
}

/// Cards of the Monitor tab.
#[derive(Debug, Clone, Copy)]
pub struct Monitor {
    pub cpu: Rect,
    /// Plot area inside `cpu`.
    pub chart: Rect,
    /// Memory, GPU, temperature.
    pub gauges: [Rect; 3],
    /// Network, disk, battery.
    pub strip: [Rect; 3],
}

pub fn monitor(n: Notch) -> Monitor {
    let c = content(n);
    let gap = 8.0;
    let strip_h = 38.0;
    let h = c.h - strip_h - gap;
    let cpu = Rect { w: 232.0, h, ..c };
    let gauge_w = (c.w - cpu.w - 3.0 * gap) / 3.0;
    let cell_w = (c.w - 2.0 * gap) / 3.0;
    let at = |i: usize, x: f32, y: f32, w: f32, h: f32| Rect { x: x + i as f32 * (w + gap), y, w, h };
    Monitor {
        cpu,
        chart: Rect { x: cpu.x + 14.0, y: cpu.y + 72.0, w: cpu.w - 28.0, h: h - 72.0 - 14.0 },
        gauges: [0, 1, 2].map(|i| at(i, cpu.x + cpu.w + gap, c.y, gauge_w, h)),
        strip: [0, 1, 2].map(|i| at(i, c.x, c.y + h + gap, cell_w, strip_h)),
    }
}

/// The "drag everything" tile appears once there is more than one file.
fn tile_count(m: &Model) -> usize {
    let n = m.shelf.items().len();
    n + usize::from(n > 1)
}

fn list_len(count: usize, size: f32, gap: f32) -> f32 {
    if count == 0 { 0.0 } else { count as f32 * (size + gap) - gap }
}

/// Clamps both scroll offsets to what there is to scroll.
pub fn clamp_scroll(m: &mut Model, n: Notch) {
    let v = viewport(n);
    let max_x = (list_len(tile_count(m), TILE_W, TILE_GAP) - v.w).max(0.0);
    let max_y = (list_len(m.clips.items().len(), ROW_H, ROW_GAP) - v.h).max(0.0);
    m.shelf_scroll = m.shelf_scroll.clamp(0.0, max_x);
    m.clip_scroll = m.clip_scroll.clamp(0.0, max_y);
}

/// The clip `delta` rows from `current` (the first one if nothing is selected), stopping at
/// both ends.
pub fn step_clip(m: &Model, current: Option<u64>, delta: isize) -> Option<u64> {
    let items = m.clips.items();
    let last = items.len().checked_sub(1)?;
    let at = match items.iter().position(|c| Some(c.id) == current) {
        Some(i) => i.saturating_add_signed(delta).min(last),
        None => 0,
    };
    Some(items[at].id)
}

/// Scrolls the clipboard list just enough to show the whole row of `id`.
pub fn reveal_clip(m: &mut Model, n: Notch, id: u64) {
    let Some(i) = m.clips.items().iter().position(|c| c.id == id) else { return };
    let top = i as f32 * (ROW_H + ROW_GAP);
    m.clip_scroll = m.clip_scroll.min(top).max(top + ROW_H - viewport(n).h);
    clamp_scroll(m, n);
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

fn contains(r: Rect, p: Point) -> bool {
    p.x >= r.x && p.x < r.x + r.w && p.y >= r.y && p.y < r.y + r.h
}

/// Every interactive rectangle of the expanded panel, back to front.
pub fn expanded(m: &Model, n: Notch) -> Vec<(Hit, Rect)> {
    let mut out = Vec::new();
    let icon_y = (n.header_h() - ICON) / 2.0;
    let mut x = PAD;
    for tab in Tab::ALL {
        let w = if tab == m.tab { ICON + TITLE_W } else { ICON };
        out.push((Hit::Tab(tab), Rect { x, y: icon_y, w, h: ICON }));
        x += w + ICON_GAP;
    }
    out.push((Hit::Capture, Rect { x: PANEL_W - PAD - ICON, y: icon_y, w: ICON, h: ICON }));

    let v = viewport(n);
    let f = footer(n);
    let clear = Rect { x: f.x + f.w - 56.0, y: f.y, w: 56.0, h: f.h };
    match m.tab {
        Tab::Shelf => {
            let ids = m.shelf.items();
            let all = (ids.len() > 1).then_some(Hit::ShelfAll);
            let mut x = v.x - m.shelf_scroll;
            for hit in all.into_iter().chain(ids.iter().map(|i| Hit::ShelfItem(i.id))) {
                let tile = Rect { x, y: v.y, w: TILE_W, h: TILE_H };
                if overlaps(tile, v) {
                    out.push((hit, tile));
                    if let Hit::ShelfItem(id) = hit {
                        let close = Rect { x: x + TILE_W - 24.0, y: v.y + 4.0, w: 20.0, h: 20.0 };
                        out.push((Hit::ShelfRemove(id), close));
                    }
                }
                x += TILE_W + TILE_GAP;
            }
            if !ids.is_empty() {
                out.push((Hit::ClearShelf, clear));
            }
        }
        Tab::Clipboard => {
            let mut y = v.y - m.clip_scroll;
            for c in m.clips.items() {
                let row = Rect { x: v.x, y, w: v.w, h: ROW_H };
                if overlaps(row, v) {
                    let button = |from_right: f32| Rect {
                        x: v.x + v.w - from_right,
                        y: y + (ROW_H - 24.0) / 2.0,
                        w: 24.0,
                        h: 24.0,
                    };
                    out.push((Hit::Clip(c.id), row));
                    out.push((Hit::ClipPin(c.id), button(58.0)));
                    out.push((Hit::ClipDelete(c.id), button(30.0)));
                }
                y += ROW_H + ROW_GAP;
            }
            if m.clips.items().iter().any(|c| !c.pinned) {
                out.push((Hit::ClearClips, clear));
            }
        }
        Tab::Timer => {
            let c = content(n);
            let gap = 8.0;
            if m.timer.is_active() {
                let area = timer_side(n);
                let w = (area.w - 2.0 * gap) / 3.0;
                let (start, y) = (area.x, area.y + area.h - 40.0);
                for (i, hit) in [Hit::TimerToggle, Hit::TimerAdd, Hit::TimerStop].into_iter().enumerate() {
                    out.push((hit, Rect { x: start + i as f32 * (w + gap), y, w, h: 40.0 }));
                }
            } else {
                let count = PRESETS.len() as f32;
                let w = (c.w - (count - 1.0) * gap) / count;
                for (i, p) in PRESETS.into_iter().enumerate() {
                    let x = c.x + i as f32 * (w + gap);
                    out.push((Hit::Preset(p), Rect { x, y: c.y, w, h: 130.0 }));
                }
                out.push((Hit::Pomodoro, Rect { x: c.x, y: c.y + 138.0, w: c.w, h: c.h - 138.0 }));
            }
        }
        Tab::Monitor => out.push((Hit::CpuChart, monitor(n).chart)),
    }
    out
}

/// True for elements that scroll and are therefore only live inside the viewport.
pub fn scrolls(hit: Hit) -> bool {
    matches!(
        hit,
        Hit::ShelfAll
            | Hit::ShelfItem(_)
            | Hit::ShelfRemove(_)
            | Hit::Clip(_)
            | Hit::ClipPin(_)
            | Hit::ClipDelete(_)
    )
}

/// The front-most element at `p`.
pub fn hit_test(m: &Model, n: Notch, p: Point) -> Option<Hit> {
    let v = viewport(n);
    expanded(m, n)
        .into_iter()
        .rev()
        .find(|(hit, r)| contains(*r, p) && (!scrolls(*hit) || contains(v, p)))
        .map(|(hit, _)| hit)
}

#[cfg(test)]
mod tests {
    use super::super::ClipKind;
    use super::*;
    use std::path::Path;
    use std::time::Duration;

    const N: Notch = Notch { w: 185.0, h: 37.0, real: true };

    fn center(r: Rect) -> Point {
        Point { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0 }
    }

    fn rect_of(m: &Model, hit: Hit) -> Rect {
        expanded(m, N).into_iter().find(|(h, _)| *h == hit).unwrap().1
    }

    fn files(count: usize) -> Model {
        let mut m = Model::default();
        for i in 0..count {
            m.shelf.add(Path::new(&format!("/f{i}")));
        }
        m
    }

    #[test]
    fn header_buttons_never_sit_behind_the_notch() {
        let (left, right) = ((PANEL_W - N.w) / 2.0, (PANEL_W + N.w) / 2.0);
        for tab in Tab::ALL {
            for (hit, r) in expanded(&Model { tab, ..Model::default() }, N) {
                if matches!(hit, Hit::Tab(_) | Hit::Capture) {
                    assert!(r.x + r.w <= left || r.x >= right, "{hit:?} {r:?}");
                    assert!(r.y >= 0.0 && r.y + r.h <= N.header_h());
                }
            }
        }
    }

    #[test]
    fn collapsed_is_the_notch_and_grows_only_with_activity() {
        let mut m = Model::default();
        assert_eq!(collapsed_size(&m, N), (185.0, 37.0));
        assert_eq!(collapsed_size(&m, Notch::VIRTUAL).1, 5.0);
        m.timer.start(Duration::from_secs(60), Duration::ZERO);
        assert_eq!(collapsed_size(&m, N), (185.0 + 2.0 * WING, 37.0));
        assert_eq!(collapsed_size(&m, Notch::VIRTUAL).1, 24.0);
    }

    #[test]
    fn everything_unscrolled_stays_inside_the_panel_on_every_tab() {
        let mut m = files(3);
        m.clips.push(ClipKind::Text("x".into()));
        for n in [N, Notch::VIRTUAL] {
            let (w, h) = expanded_size(n);
            for active in [false, true] {
                if active {
                    m.timer.start(Duration::from_secs(60), Duration::ZERO);
                } else {
                    m.timer.stop();
                }
                for tab in Tab::ALL {
                    m.tab = tab;
                    for (hit, r) in expanded(&m, n) {
                        assert!(r.x >= 0.0 && r.x + r.w <= w && r.y + r.h <= h, "{hit:?} {r:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn monitor_cards_fill_the_content_without_overlapping() {
        for n in [N, Notch::VIRTUAL] {
            let (m, c) = (monitor(n), content(n));
            let cards: Vec<Rect> = [m.cpu].into_iter().chain(m.gauges).chain(m.strip).collect();
            for (i, a) in cards.iter().enumerate() {
                assert!(a.x >= c.x && a.x + a.w <= c.x + c.w + 0.01 && a.y + a.h <= c.y + c.h + 0.01);
                assert!(cards[i + 1..].iter().all(|b| !overlaps(*a, *b)), "{a:?}");
            }
            assert!(m.chart.h > 40.0 && m.chart.y + m.chart.h < m.cpu.y + m.cpu.h);
        }
    }

    #[test]
    fn remove_button_wins_over_its_tile() {
        let m = files(1);
        let id = m.shelf.items()[0].id;
        assert_eq!(hit_test(&m, N, center(rect_of(&m, Hit::ShelfItem(id)))), Some(Hit::ShelfItem(id)));
        assert_eq!(hit_test(&m, N, center(rect_of(&m, Hit::ShelfRemove(id)))), Some(Hit::ShelfRemove(id)));
    }

    #[test]
    fn drag_all_tile_needs_two_files() {
        let has_all = |m: &Model| expanded(m, N).iter().any(|(h, _)| *h == Hit::ShelfAll);
        assert!(!has_all(&files(1)));
        assert!(has_all(&files(2)));
    }

    #[test]
    fn scroll_is_clamped_and_reaches_the_last_item() {
        let mut m = files(20);
        m.shelf_scroll = 1e9;
        clamp_scroll(&mut m, N);
        let last = m.shelf.items()[19].id;
        let (r, v) = (rect_of(&m, Hit::ShelfItem(last)), viewport(N));
        assert!((r.x + r.w - (v.x + v.w)).abs() < 0.01);
        m.shelf.clear();
        clamp_scroll(&mut m, N);
        assert_eq!(m.shelf_scroll, 0.0);
    }

    #[test]
    fn keyboard_selection_stops_at_the_ends_and_stays_visible() {
        let mut m = Model { tab: Tab::Clipboard, ..Model::default() };
        assert_eq!(step_clip(&m, None, 1), None);
        for i in 0..10 {
            m.clips.push(ClipKind::Text(format!("{i}")));
        }
        let ids: Vec<u64> = m.clips.items().iter().map(|c| c.id).collect();
        let mut at = step_clip(&m, None, 1);
        assert_eq!(at, Some(ids[0]));
        assert_eq!(step_clip(&m, at, -1), Some(ids[0]));
        let v = viewport(N);
        for delta in [1, -1] {
            for _ in 0..12 {
                at = step_clip(&m, at, delta);
                reveal_clip(&mut m, N, at.unwrap());
                let r = rect_of(&m, Hit::Clip(at.unwrap()));
                assert!(r.y >= v.y - 0.01 && r.y + r.h <= v.y + v.h + 0.01, "{r:?}");
            }
            assert_eq!(at, Some(if delta == 1 { ids[9] } else { ids[0] }));
        }
    }

    #[test]
    fn rows_scrolled_under_the_footer_or_header_are_not_clickable() {
        let mut m = Model { tab: Tab::Clipboard, ..Model::default() };
        for i in 0..20 {
            m.clips.push(ClipKind::Text(format!("{i}")));
        }
        m.clip_scroll = 20.0;
        let (v, f) = (viewport(N), footer(N));
        for y in [v.y - 1.0, f.y + 2.0] {
            let hit = hit_test(&m, N, Point { x: v.x + 20.0, y });
            assert!(!matches!(hit, Some(Hit::Clip(_))), "{hit:?}");
        }
    }
}
