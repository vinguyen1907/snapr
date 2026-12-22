//! Drawing of the notch panel: soft pastels on black fading to indigo. Each miniapp has its
//! own hue; text always uses the neutral inks.

use std::path::Path;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AllocAnyThread;
use objc2_app_kit::{
    NSBezierPath, NSColor, NSLineCapStyle, NSGradient, NSFont, NSFontAttributeName, NSFontWeight, NSFontWeightMedium,
    NSFontWeightRegular, NSForegroundColorAttributeName, NSGraphicsContext, NSImage,
    NSImageSymbolConfiguration, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSStringDrawing, NSTextAlignment, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGContext;
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
use snapr_core::notch::layout::{self, Hit};
use snapr_core::notch::stats::{self, Pressure};
use snapr_core::notch::{timer, ClipKind, Model, Phase, Tab};
use snapr_core::Rect;

use super::Ctl;
use crate::cgimage::draw_image;

type Rgb = u32;
const BLACK: Rgb = 0x000000;
/// The panel's color at its bottom edge.
const DEEP: Rgb = 0x26224A;
/// Unfilled part of rings and bars.
const TRACK: Rgb = 0x3B3760;
/// Halo that lifts a marker off the line under it.
const HALO: Rgb = 0x1D1A38;
const INK: Rgb = 0xF4F2FC;
const MUTED: Rgb = 0xACA7C6;
/// Marks a value that needs attention, always next to a sign and a word.
const ALERT: Rgb = 0xFFD58A;

/// A hue and the neighbour it blends into along rings, bars and lines.
#[derive(Clone, Copy)]
struct Hue(Rgb, Rgb);
const SKY: Hue = Hue(0x7CC8FF, 0xA9B4FF);
const LAVENDER: Hue = Hue(0xB3A4FF, 0xF0A8E6);
const PEACH: Hue = Hue(0xFFB59B, 0xFF9DBB);
const MINT: Hue = Hue(0x7FE3C4, 0x7CC8FF);

fn hue_of(t: Tab) -> Hue {
    match t {
        Tab::Shelf => SKY,
        Tab::Clipboard => LAVENDER,
        Tab::Timer => PEACH,
        Tab::Monitor => MINT,
    }
}


const PANEL_RADIUS: f64 = 14.0;
const NOTCH_RADIUS: f64 = 9.0;
const CARD_RADIUS: f64 = 10.0;

pub fn cg(r: Rect) -> CGRect {
    CGRect::new(CGPoint::new(r.x.into(), r.y.into()), CGSize::new(r.w.into(), r.h.into()))
}

fn color(c: Rgb) -> Retained<NSColor> {
    let f = |shift: u32| f64::from((c >> shift) & 0xFF) / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(f(16), f(8), f(0), 1.0)
}

fn rounded(r: Rect, radius: f64) -> Retained<NSBezierPath> {
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(cg(r), radius, radius)
}

fn fill(r: Rect, radius: f64, c: Rgb) {
    color(c).setFill();
    rounded(r, radius).fill();
}

/// Translucent pale violet: cards pick up the panel's color and never look gray.
fn veil(alpha: f64) -> Retained<NSColor> {
    color(0xCBC4FF).colorWithAlphaComponent(alpha)
}

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    [16, 8, 0].into_iter().fold(0, |out, shift| {
        let (a, b) = (f64::from((a >> shift) & 0xFF), f64::from((b >> shift) & 0xFF));
        out | ((a + (b - a) * t.clamp(0.0, 1.0)).round() as Rgb) << shift
    })
}

/// Blends from `top` to `bottom` down the height of `path`.
fn fill_down(path: &NSBezierPath, top: &NSColor, bottom: &NSColor) {
    let gradient = NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), top, bottom);
    if let Some(g) = gradient {
        // The view is flipped, so 90 degrees points down.
        g.drawInBezierPath_angle(path, 90.0);
    }
}

/// A soft rounded backdrop in a hue, for icons and the active tab.
fn tint(r: Rect, radius: f64, hue: Hue) {
    let a = color(hue.0).colorWithAlphaComponent(0.26);
    let b = color(hue.1).colorWithAlphaComponent(0.14);
    fill_down(&rounded(r, radius), &a, &b);
}

fn card(r: Rect, hover: bool) {
    let (top, bottom) = if hover { (0.19, 0.13) } else { (0.11, 0.07) };
    fill_down(&rounded(r, CARD_RADIUS), &veil(top), &veil(bottom));
    let inner = Rect { x: r.x + 0.5, y: r.y + 0.5, w: r.w - 1.0, h: r.h - 1.0 };
    veil(if hover { 0.20 } else { 0.08 }).setStroke();
    let path = rounded(inner, CARD_RADIUS - 0.5);
    path.setLineWidth(1.0);
    path.stroke();
}

/// An arc track with its first `fraction` filled, centered in `r`. It runs clockwise from
/// `start` degrees (0 is right, 90 is down) over `sweep` degrees. The hue blends along the
/// whole sweep, so a given position always has the same color.
fn arc(r: Rect, width: f64, start: f64, sweep: f64, fraction: f32, hue: Hue) {
    let d = cg(r);
    let center =
        CGPoint::new(d.origin.x + d.size.width / 2.0, d.origin.y + d.size.height / 2.0);
    let radius = (d.size.width.min(d.size.height) - width) / 2.0;
    let stroke = |from: f64, to: f64, c: Rgb, cap: NSLineCapStyle| {
        let path = NSBezierPath::bezierPath();
        path.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle(
            center,
            radius,
            start + from,
            start + to,
        );
        path.setLineWidth(width);
        path.setLineCapStyle(cap);
        color(c).setStroke();
        path.stroke();
    };
    stroke(0.0, sweep.min(359.99), TRACK, NSLineCapStyle::Round);
    let end = (sweep * f64::from(fraction)).min(359.99);
    if fraction <= 0.004 {
        return;
    }
    // Short pieces, each a step further along the blend; they overlap to hide the seams.
    const STEP: f64 = 4.0;
    let at = |deg: f64| mix(hue.0, hue.1, deg / sweep);
    stroke(0.0, 0.1, at(0.0), NSLineCapStyle::Round);
    let mut deg = 0.0;
    while deg < end {
        stroke(deg, (deg + STEP + 0.6).min(end), at(deg), NSLineCapStyle::Butt);
        deg += STEP;
    }
    stroke((end - 0.1).max(0.0), end, at(end), NSLineCapStyle::Round);
}

fn ring(r: Rect, width: f64, fraction: f32, hue: Hue) {
    arc(r, width, -90.0, 360.0, fraction, hue);
}

/// `hue` faded into the track, for a paused timer.
fn resting(hue: Hue) -> Hue {
    Hue(mix(TRACK, hue.0, 0.75), mix(TRACK, hue.1, 0.75))
}

fn regular() -> NSFontWeight {
    // SAFETY: immutable framework constant.
    unsafe { NSFontWeightRegular }
}

fn medium() -> NSFontWeight {
    // SAFETY: immutable framework constant.
    unsafe { NSFontWeightMedium }
}

struct Style {
    size: f64,
    weight: NSFontWeight,
    color: Rgb,
    align: NSTextAlignment,
}

impl Style {
    fn new(size: f64, weight: NSFontWeight, color: Rgb) -> Style {
        Style { size, weight, color, align: NSTextAlignment::Left }
    }
    fn center(self) -> Style {
        Style { align: NSTextAlignment::Center, ..self }
    }
    fn right(self) -> Style {
        Style { align: NSTextAlignment::Right, ..self }
    }
}

/// One line, vertically centered in `r`, truncated with an ellipsis (in the middle for
/// `middle`, which keeps file extensions visible).
fn text_mode(s: &str, r: Rect, st: Style, mode: NSLineBreakMode) {
    // Digits keep their width so a countdown does not jitter.
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(st.size, st.weight);
    let para = NSMutableParagraphStyle::new();
    para.setAlignment(st.align);
    para.setLineBreakMode(mode);
    // SAFETY: immutable framework constants, paired with values of the documented types.
    let keys = unsafe {
        [NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName]
    };
    let ink = color(st.color);
    let values: [&AnyObject; 3] = [&font, &ink, &para];
    let attrs = NSDictionary::from_slices(&keys, &values);
    let s = NSString::from_str(s);
    // SAFETY: as above.
    let h = unsafe { s.sizeWithAttributes(Some(&attrs)) }.height;
    let mut dst = cg(r);
    dst.origin.y += (dst.size.height - h) / 2.0;
    dst.size.height = h;
    // SAFETY: as above.
    unsafe { s.drawInRect_withAttributes(dst, Some(&attrs)) };
}

fn text(s: &str, r: Rect, st: Style) {
    text_mode(s, r, st, NSLineBreakMode::ByTruncatingTail);
}

fn text_width(s: &str, size: f64, weight: NSFontWeight) -> f32 {
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(size, weight);
    let font: &AnyObject = &font;
    // SAFETY: an immutable framework constant, paired with a font as documented.
    let size = unsafe {
        let attrs = NSDictionary::from_slices(&[NSFontAttributeName], &[font]);
        NSString::from_str(s).sizeWithAttributes(Some(&attrs))
    };
    size.width as f32
}

/// An SF Symbol centered in `r`.
fn symbol(name: &str, r: Rect, size: f64, c: Rgb) {
    let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    ) else {
        return;
    };
    // Filled badges need a second tone to stay readable; everything else is one flat color.
    let tint = if name.ends_with("circle.fill") {
        NSImageSymbolConfiguration::configurationWithHierarchicalColor(&color(c))
    } else {
        NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_retained_slice(&[color(c)]))
    };
    let conf = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, medium())
        .configurationByApplyingConfiguration(&tint);
    let img = img.imageWithSymbolConfiguration(&conf).unwrap_or(img);
    let (s, d) = (img.size(), cg(r));
    let origin = CGPoint::new(
        d.origin.x + (d.size.width - s.width) / 2.0,
        d.origin.y + (d.size.height - s.height) / 2.0,
    );
    draw_image(&img, CGRect::new(origin, s));
}

/// Draws `img` scaled to fit `r`, keeping its proportions.
fn fit(img: &NSImage, r: Rect) {
    let (s, d) = (img.size(), cg(r));
    if s.width <= 0.0 || s.height <= 0.0 {
        return;
    }
    let k = (d.size.width / s.width).min(d.size.height / s.height);
    let size = CGSize::new(s.width * k, s.height * k);
    let origin = CGPoint::new(
        d.origin.x + (d.size.width - size.width) / 2.0,
        d.origin.y + (d.size.height - size.height) / 2.0,
    );
    draw_image(img, CGRect::new(origin, size));
}

pub fn file_icon(path: &Path) -> Retained<NSImage> {
    NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&path.to_string_lossy()))
}

pub fn file_size(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(_) if path.extension().is_some_and(|e| e == "app") => "App".into(),
        Ok(m) if m.is_dir() => "Folder".into(),
        Ok(m) => stats::bytes(m.len()),
        Err(_) => String::new(),
    }
}

pub fn image_from_png(png: &[u8]) -> Option<Retained<NSImage>> {
    NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png))
}

/// Runs `f` with drawing state saved, at `alpha`, optionally clipped to `clip`.
fn layer(alpha: f64, clip: Option<Rect>, f: impl FnOnce()) {
    let Some(ctx) = NSGraphicsContext::currentContext() else { return };
    let ctx = ctx.CGContext();
    CGContext::save_g_state(Some(&ctx));
    CGContext::set_alpha(Some(&ctx), alpha);
    if let Some(c) = clip {
        CGContext::clip_to_rect(Some(&ctx), cg(c));
    }
    f();
    CGContext::restore_g_state(Some(&ctx));
}

/// Draws the whole panel into a flipped view of `w` × `h` points.
pub fn draw(ctl: &Ctl, w: f32, h: f32) {
    let p = f64::from(ctl.progress());
    let radius = NOTCH_RADIUS + (PANEL_RADIUS - NOTCH_RADIUS) * p;
    let radius = radius.min(f64::from(h) / 2.0);
    // Square at the top (the shape starts above the view), rounded at the bottom.
    let above = radius as f32 + 1.0;
    let shape = rounded(Rect { x: 0.0, y: -above, w, h: h + above }, radius);
    color(BLACK).setFill();
    shape.fill();
    // Pure black beside the hardware notch, turning indigo only below it.
    let top = ctl.notch.get().header_h().min(h);
    if p > 0.0 && h > top {
        layer(1.0, None, || {
            shape.addClip();
            let below = Rect { x: 0.0, y: top, w, h: h - top };
            let path = NSBezierPath::bezierPathWithRect(cg(below));
            fill_down(&path, &color(BLACK), &color(mix(BLACK, DEEP, p)));
        });
    }

    if p < 0.5 {
        layer(1.0 - 2.0 * p, None, || collapsed(ctl, w, h));
    }
    if p > 0.3 {
        layer((p - 0.3) / 0.7, None, || {
            // Content is laid out at full size and revealed as the panel grows.
            let dx = f64::from(w - layout::PANEL_W) / 2.0;
            if let Some(ctx) = NSGraphicsContext::currentContext() {
                CGContext::translate_ctm(Some(&ctx.CGContext()), dx, 0.0);
            }
            expanded(ctl);
        });
    }
}

fn collapsed(ctl: &Ctl, w: f32, h: f32) {
    let m = ctl.model.borrow();
    if !layout::has_activity(&m) {
        return;
    }
    let files = m.shelf.items().len();
    if files > 0 {
        symbol("tray.full", Rect { x: 10.0, y: 0.0, w: 18.0, h }, 11.0, SKY.0);
        text(&files.to_string(), Rect { x: 32.0, y: 0.0, w: 24.0, h }, Style::new(11.5, medium(), INK));
    }
    if let Some(left) = m.timer.remaining(super::now()) {
        let c = if m.timer.is_paused() { MUTED } else { PEACH.0 };
        let r = Rect { x: w - layout::WING - 2.0, y: 0.0, w: layout::WING - 8.0, h };
        text(&timer::format(left), r, Style::new(11.5, medium(), c).right());
    }
}

fn expanded(ctl: &Ctl) {
    let m = ctl.model.borrow();
    let n = ctl.notch.get();
    let hover = ctl.hover.get();
    let mut items = layout::expanded(&m, n);
    if ctl.drag_over.get() {
        // The drop zone takes the place of the held files.
        items.retain(|(h, _)| matches!(h, Hit::Tab(_) | Hit::Capture));
    }
    for (hit, r) in items.iter().filter(|(h, _)| !layout::scrolls(*h)) {
        control(ctl, &m, *hit, *r, hover == Some(*hit));
    }
    layer(1.0, Some(layout::viewport(n)), || {
        for (hit, r) in items.iter().filter(|(h, _)| layout::scrolls(*h)) {
            control(ctl, &m, *hit, *r, hover == Some(*hit));
        }
    });

    let footer = layout::footer(n);
    let note = Style::new(11.0, regular(), MUTED);
    match m.tab {
        Tab::Shelf => {
            let count = m.shelf.items().len();
            if count == 0 || ctl.drag_over.get() {
                drop_zone(ctl, n);
            } else {
                let s = if count == 1 { "1 file".into() } else { format!("{count} files") };
                text(&s, footer, note);
            }
        }
        Tab::Clipboard => {
            let c = layout::content(n);
            if !ctl.clip_enabled.get() {
                empty(c, LAVENDER, "clipboard", "Clipboard history is off", "Set clipboard_history = true in the config");
            } else if ctl.clip_blocked.get() && !m.clips.items().is_empty() {
                text("macOS is blocking new copies (Privacy & Security > Paste from Other Apps)", footer, note);
            } else if ctl.clip_blocked.get() {
                empty(
                    c,
                    LAVENDER,
                    "hand.raised",
                    "macOS is blocking clipboard access",
                    "Allow snapr in System Settings > Privacy & Security > Paste from Other Apps",
                );
            } else if m.clips.items().is_empty() {
                empty(c, LAVENDER, "clipboard", "Nothing copied yet", "Text, images and files you copy show up here");
            } else {
                let hint = if ctl.keyboard.get() {
                    "↑ ↓ to choose, Return to paste, Esc to close"
                } else {
                    "Click to copy, or drag into an app"
                };
                text(hint, footer, note);
            }
        }
        Tab::Timer => {
            if let Some(left) = m.timer.remaining(super::now()) {
                running_timer(&m, n, left);
            }
        }
        Tab::Monitor => monitor(ctl, &m, n),
    }
}

fn empty(c: Rect, hue: Hue, icon: &str, title: &str, hint: &str) {
    let badge = Rect { x: c.x + (c.w - 52.0) / 2.0, y: c.y + 34.0, w: 52.0, h: 52.0 };
    tint(badge, 14.0, hue);
    symbol(icon, badge, 20.0, hue.0);
    text(title, Rect { y: c.y + 98.0, h: 20.0, ..c }, Style::new(13.0, medium(), INK).center());
    text(hint, Rect { y: c.y + 118.0, h: 18.0, ..c }, Style::new(11.5, regular(), MUTED).center());
}

fn drop_zone(ctl: &Ctl, n: layout::Notch) {
    let c = layout::content(n);
    let over = ctl.drag_over.get();
    let r = Rect { x: c.x + 0.5, y: c.y + 0.5, w: c.w - 1.0, h: c.h - 1.0 };
    if over {
        tint(r, CARD_RADIUS, SKY);
    }
    let path = rounded(r, CARD_RADIUS);
    color(if over { SKY.0 } else { TRACK }).setStroke();
    let dash = [5.0, 4.0];
    // SAFETY: `dash` holds two values and is copied by the call.
    unsafe { path.setLineDash_count_phase(dash.as_ptr(), 2, 0.0) };
    path.setLineWidth(1.0);
    path.stroke();
    if over {
        empty(c, SKY, "tray.and.arrow.down", "Release to hold", "The original file stays where it is");
    } else {
        empty(c, SKY, "tray.and.arrow.down", "Drop files here", "Then drag them out into any app");
    }
}

fn running_timer(m: &Model, n: layout::Notch, left: std::time::Duration) {
    let c = layout::content(n);
    let paused = m.timer.is_paused();
    let dial = Rect { x: c.x + 12.0, y: c.y + 4.0, w: c.h - 8.0, h: c.h - 8.0 };
    ring(dial, 9.0, m.timer.progress(super::now()), if paused { resting(PEACH) } else { PEACH });
    let digits = timer::format(left);
    let size = if digits.len() > 5 { 32.0 } else { 40.0 };
    text(&digits, dial, Style::new(size, medium(), if paused { MUTED } else { INK }).center());

    let side = layout::timer_side(n);
    let title = match m.timer.phase() {
        Some(Phase::Focus) => "Focus",
        Some(Phase::Break) => "Break",
        _ => "Countdown",
    };
    text(title, Rect { y: side.y + 34.0, h: 32.0, ..side }, Style::new(24.0, medium(), INK));
    let ends = chrono::Local::now() + left;
    let detail = match (paused, m.timer.phase()) {
        (true, _) => "Paused".into(),
        (_, Some(Phase::Focus)) => format!("Break starts at {}", ends.format("%H:%M")),
        (_, Some(Phase::Break)) => format!("Back to focus at {}", ends.format("%H:%M")),
        _ => format!("Ends at {}", ends.format("%H:%M")),
    };
    text(&detail, Rect { y: side.y + 68.0, h: 20.0, ..side }, Style::new(13.0, regular(), MUTED));
}

fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

fn monitor(ctl: &Ctl, m: &Model, n: layout::Notch) {
    let l = layout::monitor(n);
    let s = &m.stats;
    cpu_card(ctl, m, &l);

    let used = if s.mem_total > 0 { s.mem_used as f32 / s.mem_total as f32 } else { 0.0 };
    let memory = format!("{:.1} of {:.0} GB", stats::mem_gb(s.mem_used), stats::mem_gb(s.mem_total));
    let (memory, alert) = match s.pressure {
        Pressure::Normal => (memory, false),
        Pressure::Warning => ("High pressure".into(), true),
        Pressure::Critical => ("Almost full".into(), true),
    };
    gauge(l.gauges[0], LAVENDER, "Memory", Some((used, percent(used))), &memory, alert);
    let load = s.gpu.map(|g| (g, percent(g)));
    let word = match s.gpu {
        Some(g) if g < 0.1 => "Idle",
        Some(g) if g < 0.7 => "Active",
        Some(_) => "Busy",
        None => "Not available",
    };
    gauge(l.gauges[1], SKY, "GPU", load, word, false);
    let temp = s.temp.map(|t| (stats::temp_fraction(t), format!("{t:.0}°")));
    let (word, hot) = s.temp.map_or(("Not available", false), stats::temp_word);
    gauge(l.gauges[2], PEACH, "Chip temp", temp, word, hot);

    let rate = |v: f64| format!("{}/s", stats::bytes(v.max(0.0) as u64));
    let net = strip_cell(l.strip[0], "network", SKY);
    let half = net.w / 2.0;
    text(&format!("↓ {}", rate(s.net_down)), Rect { w: half, ..net }, Style::new(11.5, medium(), INK));
    let up = Rect { x: net.x + half, w: half, ..net };
    text(&format!("↑ {}", rate(s.net_up)), up, Style::new(11.5, medium(), INK));
    let disk = strip_cell(l.strip[1], "internaldrive", LAVENDER);
    text("Disk", disk, Style::new(11.5, regular(), MUTED));
    text(&format!("{} free", stats::bytes(s.disk_free)), disk, Style::new(11.5, medium(), INK).right());
    match s.battery {
        Some(b) => {
            let icon = if b.charging { "battery.100percent.bolt" } else { "battery.75percent" };
            let r = strip_cell(l.strip[2], icon, MINT);
            let state = match (b.charging, b.plugged_in) {
                (true, _) => "Charging",
                (false, true) => "Plugged in",
                _ => "On battery",
            };
            text(state, r, Style::new(11.5, regular(), MUTED));
            text(&format!("{:.0}%", b.percent), r, Style::new(11.5, medium(), INK).right());
        }
        None => {
            let r = strip_cell(l.strip[2], "powerplug", MINT);
            text("AC power", r, Style::new(11.5, regular(), MUTED));
        }
    }
}

/// Draws the card and its icon; returns where the text goes.
fn strip_cell(r: Rect, icon: &str, hue: Hue) -> Rect {
    card(r, false);
    symbol(icon, Rect { x: r.x + 10.0, w: 22.0, ..r }, 12.0, hue.0);
    Rect { x: r.x + 40.0, w: r.w - 52.0, ..r }
}

fn gauge(r: Rect, hue: Hue, title: &str, value: Option<(f32, String)>, note: &str, alert: bool) {
    card(r, false);
    let line = Rect { x: r.x + 8.0, w: r.w - 16.0, ..r };
    text(title, Rect { y: r.y + 10.0, h: 16.0, ..line }, Style::new(11.5, regular(), MUTED).center());
    let dial = Rect { x: r.x + (r.w - 82.0) / 2.0, y: r.y + 34.0, w: 82.0, h: 82.0 };
    let (fraction, label) = value.unwrap_or((0.0, "–".into()));
    // Open at the bottom, like a car's dial.
    arc(dial, 7.0, 135.0, 270.0, fraction, hue);
    text(&label, dial, Style::new(20.0, medium(), INK).center());
    let below = Rect { y: r.y + r.h - 30.0, h: 18.0, ..line };
    if alert {
        // Said with a sign and words: the arc's hue only names the gauge.
        let w = (text_width(note, 11.0, medium()) + 1.0).min(below.w - 16.0);
        let x = below.x + (below.w - w - 16.0) / 2.0;
        symbol("exclamationmark.triangle.fill", Rect { x, w: 13.0, ..below }, 10.0, ALERT);
        text(note, Rect { x: x + 16.0, w, ..below }, Style::new(11.0, medium(), INK));
    } else {
        text(note, below, Style::new(11.0, regular(), MUTED).center());
    }
}

fn cpu_card(ctl: &Ctl, m: &Model, l: &layout::Monitor) {
    let (r, s) = (l.cpu, &m.stats);
    card(r, false);
    let points = m.cpu_history.plot(super::now());
    let chart = l.chart;
    // The reading nearest to the pointer, while it is over the chart.
    let picked = (ctl.hover.get() == Some(Hit::CpuChart))
        .then(|| (ctl.pointer.get().x - chart.x) / chart.w)
        .and_then(|x| {
            points.iter().copied().min_by(|a, b| (a.0 - x).abs().total_cmp(&(b.0 - x).abs()))
        });

    let head = Rect { x: r.x + 14.0, w: r.w - 28.0, ..r };
    let title = match picked {
        Some((x, _)) => {
            let ago = (1.0 - x) * stats::WINDOW.as_secs_f32();
            if ago < 1.5 { "CPU, now".into() } else { format!("CPU, {ago:.0} s ago") }
        }
        None => "CPU".to_string(),
    };
    text(&title, Rect { y: r.y + 10.0, h: 16.0, ..head }, Style::new(11.5, regular(), MUTED));
    let chip = s.chip.strip_prefix("Apple ").unwrap_or(&s.chip);
    let chip_r = Rect { x: head.x + 100.0, y: r.y + 10.0, w: head.w - 100.0, h: 16.0 };
    text(chip, chip_r, Style::new(11.5, regular(), MUTED).right());
    let value = percent(picked.map_or(s.cpu, |p| p.1));
    text(&value, Rect { y: r.y + 28.0, w: 90.0, h: 34.0, ..head }, Style::new(28.0, medium(), INK));

    // One bar per core, right aligned with the title row.
    let (count, h) = (s.cores.len() as f32, 28.0);
    let pitch = (110.0 / count.max(1.0)).min(9.0);
    let bar_w = (pitch - 2.0).max(2.0);
    let left = head.x + head.w - count * pitch + 2.0;
    for (i, load) in s.cores.iter().enumerate() {
        let slot = Rect { x: left + i as f32 * pitch, y: r.y + 32.0, w: bar_w, h };
        fill(slot, 2.0, TRACK);
        let filled = (load * h).max(2.0);
        let bar = rounded(Rect { y: slot.y + h - filled, h: filled, ..slot }, 2.0);
        fill_down(&bar, &color(MINT.1), &color(MINT.0));
    }

    // Recessive lines at 0, 50 and 100 %.
    for step in [0.0, 0.5, 1.0] {
        let line = Rect { y: chart.y + chart.h * step - 0.5, h: 1.0, ..chart };
        veil(if step == 1.0 { 0.16 } else { 0.07 }).setFill();
        NSBezierPath::bezierPathWithRect(cg(line)).fill();
    }
    let place = |(x, v): (f32, f32)| {
        CGPoint::new((chart.x + x * chart.w).into(), (chart.y + chart.h * (1.0 - v)).into())
    };
    let (Some(first), Some(last)) = (points.first(), points.last()) else { return };
    let line = NSBezierPath::bezierPath();
    line.moveToPoint(place(*first));
    for p in &points[1..] {
        line.lineToPoint(place(*p));
    }
    // A wash under the line that fades out toward the baseline.
    let area = NSBezierPath::bezierPath();
    area.appendBezierPath(&line);
    area.lineToPoint(place((last.0, 0.0)));
    area.lineToPoint(place((first.0, 0.0)));
    area.closePath();
    let tone = |x: f32| mix(MINT.0, MINT.1, x.into());
    let wash = color(tone(0.5));
    fill_down(&area, &wash.colorWithAlphaComponent(0.38), &wash.colorWithAlphaComponent(0.02));
    // Each piece takes the color of its place along the chart.
    for pair in points.windows(2) {
        let piece = NSBezierPath::bezierPath();
        piece.moveToPoint(place(pair[0]));
        piece.lineToPoint(place(pair[1]));
        piece.setLineWidth(2.0);
        piece.setLineCapStyle(NSLineCapStyle::Round);
        color(tone(pair[0].0)).setStroke();
        piece.stroke();
    }
    let mark = picked.unwrap_or(*last);
    let at = place(mark);
    if picked.is_some() {
        fill(Rect { x: at.x as f32 - 0.5, w: 1.0, ..chart }, 0.0, MUTED);
    }
    let dot = |d: f32| Rect { x: at.x as f32 - d / 2.0, y: at.y as f32 - d / 2.0, w: d, h: d };
    fill(dot(12.0), 6.0, HALO);
    fill(dot(8.0), 4.0, tone(mark.0));
}

fn button(r: Rect, label: &str, hover: bool) {
    card(r, hover);
    text(label, r, Style::new(12.5, medium(), INK).center());
}

fn icon_button(r: Rect, icon: &str, hue: Hue, hover: bool) {
    if hover {
        tint(r, 8.0, hue);
    }
    symbol(icon, r, 13.0, if hover { hue.0 } else { mix(BLACK, hue.0, 0.72) });
}

fn tile(r: Rect, name: &str, detail: &str, hover: bool, icon: impl FnOnce(Rect)) {
    card(r, hover);
    icon(Rect { x: r.x + (r.w - 60.0) / 2.0, y: r.y + 22.0, w: 60.0, h: 60.0 });
    let label = Rect { x: r.x + 8.0, y: r.y + r.h - 50.0, w: r.w - 16.0, h: 18.0 };
    let below = Rect { y: label.y + 18.0, h: 16.0, ..label };
    text(detail, below, Style::new(10.5, regular(), MUTED).center());
    text_mode(
        name,
        label,
        Style::new(11.5, medium(), INK).center(),
        NSLineBreakMode::ByTruncatingMiddle,
    );
}

fn control(ctl: &Ctl, m: &Model, hit: Hit, r: Rect, hover: bool) {
    match hit {
        Hit::Tab(t) => {
            let icon = match t {
                Tab::Shelf => "tray",
                Tab::Clipboard => "clipboard",
                Tab::Timer => "timer",
                Tab::Monitor => "gauge.with.dots.needle.33percent",
            };
            if m.tab == t {
                tint(r, 8.0, hue_of(t));
                symbol(icon, Rect { x: r.x + 2.0, w: 26.0, ..r }, 13.0, hue_of(t).0);
                let title = Rect { x: r.x + 30.0, w: r.w - 32.0, ..r };
                text(t.title(), title, Style::new(11.5, medium(), INK));
            } else {
                icon_button(r, icon, hue_of(t), hover);
            }
        }
        Hit::Capture => icon_button(r, "camera.viewfinder", LAVENDER, hover),
        Hit::ClearShelf | Hit::ClearClips => {
            if hover {
                card(r, true);
            }
            text("Clear", r, Style::new(11.0, medium(), if hover { INK } else { MUTED }).center());
        }
        Hit::ShelfAll => {
            let detail = format!("{} files", m.shelf.items().len());
            tile(r, "Drag all", &detail, hover, |i| {
                tint(i, 16.0, SKY);
                symbol("square.stack.3d.up", i, 24.0, SKY.0);
            });
        }
        Hit::ShelfItem(id) => {
            let Some(item) = m.shelf.get(id) else { return };
            let (icon, size) = ctl.file_info(&item.path);
            let hover = hover || ctl.hover.get() == Some(Hit::ShelfRemove(id));
            tile(r, &item.name(), &size, hover, |i| fit(&icon, i));
        }
        Hit::ShelfRemove(id) => {
            if hover || ctl.hover.get() == Some(Hit::ShelfItem(id)) {
                symbol("xmark.circle.fill", r, 13.0, if hover { INK } else { MUTED });
            }
        }
        Hit::Clip(id) => clip_row(ctl, m, id, r, hover),
        Hit::ClipPin(id) => {
            let pinned = m.clips.get(id).is_some_and(|c| c.pinned);
            if pinned || clip_hovered(ctl, id) {
                let c = if pinned { LAVENDER.1 } else if hover { INK } else { MUTED };
                symbol(if pinned { "pin.fill" } else { "pin" }, r, 11.0, c);
            }
        }
        Hit::ClipDelete(id) => {
            if clip_hovered(ctl, id) {
                symbol("xmark", r, 10.5, if hover { INK } else { MUTED });
            }
        }
        Hit::Preset(min) => {
            card(r, hover);
            // The ring shows the share of an hour, like a clock face.
            let dial = Rect { x: r.x + (r.w - 90.0) / 2.0, y: r.y + 20.0, w: 90.0, h: 90.0 };
            let hue = match min {
                0..=5 => MINT,
                6..=15 => SKY,
                16..=25 => LAVENDER,
                _ => PEACH,
            };
            ring(dial, 6.0, min as f32 / 60.0, hue);
            let number = Rect { y: dial.y + 20.0, h: 32.0, ..dial };
            text(&min.to_string(), number, Style::new(26.0, medium(), INK).center());
            let unit = Rect { y: dial.y + 51.0, h: 16.0, ..dial };
            text("min", unit, Style::new(11.0, regular(), MUTED).center());
        }
        Hit::Pomodoro => {
            card(r, hover);
            let dial = Rect { x: r.x + 14.0, y: r.y + (r.h - 26.0) / 2.0, w: 26.0, h: 26.0 };
            ring(dial, 4.0, 25.0 / 30.0, PEACH);
            let inner = Rect { x: r.x + 52.0, w: r.w - 68.0, ..r };
            text("Pomodoro", inner, Style::new(12.5, medium(), INK));
            text("25 min focus, 5 min break, repeating", inner, Style::new(11.5, regular(), MUTED).right());
        }
        Hit::TimerToggle => button(r, if m.timer.is_paused() { "Resume" } else { "Pause" }, hover),
        Hit::TimerAdd => button(r, "+5 min", hover),
        Hit::TimerStop => button(r, "Stop", hover),
        // Drawn with its card.
        Hit::CpuChart => {}
    }
}

fn clip_hovered(ctl: &Ctl, id: u64) -> bool {
    matches!(ctl.hover.get(), Some(Hit::Clip(i) | Hit::ClipPin(i) | Hit::ClipDelete(i)) if i == id)
}

fn clip_row(ctl: &Ctl, m: &Model, id: u64, r: Rect, _hover: bool) {
    let Some(clip) = m.clips.get(id) else { return };
    card(r, clip_hovered(ctl, id));
    let lead = Rect { x: r.x + 8.0, y: r.y + 6.0, w: 26.0, h: r.h - 12.0 };
    let detail = Rect { x: r.x + r.w - 66.0 - 84.0, w: 80.0, ..r };
    text(&clip.kind.detail(), detail, Style::new(11.0, regular(), MUTED).right());
    match &clip.kind {
        ClipKind::Text(_) => symbol("text.alignleft", lead, 11.0, LAVENDER.0),
        ClipKind::Files(_) => symbol("doc", lead, 12.0, SKY.0),
        ClipKind::Image(png) => match ctl.thumb(id, png) {
            Some(img) => fit(&img, lead),
            None => symbol("photo", lead, 12.0, MUTED),
        },
    }
    let body = Rect { x: r.x + 42.0, w: r.w - 42.0 - 66.0 - 96.0, ..r };
    if ctl.copied.get() == Some(id) {
        text("Copied", body, Style::new(12.5, medium(), LAVENDER.0));
    } else {
        text(&clip.kind.preview(), body, Style::new(12.5, regular(), INK));
    }
}
