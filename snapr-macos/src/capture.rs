//! Captures the display under the cursor with ScreenCaptureKit (macOS 14+).

use std::ffi::c_void;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{AllocAnyThread, MainThreadMarker};
use objc2_app_kit::{NSEvent, NSScreen};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::{ns_string, NSArray, NSError, NSNumber};
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration, SCWindow,
};
use snapr_core::platform::PlatformError;
use snapr_core::{Image, Point, Rect};

use crate::geometry::point_in_screen;
use crate::permission;

/// How long to wait for ScreenCaptureKit before giving up.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);

/// `kCVPixelFormatType_32BGRA` ('BGRA').
const PIXEL_FORMAT_BGRA: u32 = 0x4247_5241;

/// The display a capture came from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayInfo {
    /// AppKit global coordinates of the `NSScreen` frame: bottom-left origin, points.
    pub frame: Rect,
    /// AppKit global `visibleFrame` of the same screen (excludes the menu bar and Dock);
    /// equals `frame` when the screen does not report a usable one.
    pub visible: Rect,
    /// Image pixel width ÷ frame width in points.
    pub scale: f32,
}

/// What the background capture pipeline needs, all plain data so it can cross threads.
#[derive(Clone, Copy)]
struct CaptureRequest {
    display_id: u32,
    width_px: usize,
    height_px: usize,
    own_pid: i32,
}

/// Captures the display under the mouse at native pixel size. Main thread only.
pub fn capture_display_under_cursor() -> Result<(Image, DisplayInfo), PlatformError> {
    if !permission::has_screen_capture_access() {
        // Shows the system prompt the first time; the App then explains and opens Settings.
        permission::request_screen_capture_access();
        return Err(PlatformError::PermissionDenied);
    }
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| PlatformError::Other("screen capture must run on the main thread".into()))?;
    let screen = screen_under_cursor(mtm)
        .ok_or_else(|| PlatformError::Other("no display found under the cursor".into()))?;
    let display_id = display_id(&screen)
        .ok_or_else(|| PlatformError::Other("could not identify the display".into()))?;

    let f = screen.frame();
    let backing = screen.backingScaleFactor();
    let width_px = (f.size.width * backing).round();
    let height_px = (f.size.height * backing).round();
    if !(width_px >= 1.0 && height_px >= 1.0 && f.size.width > 0.0) {
        return Err(PlatformError::Other(
            "the display reports a zero size".into(),
        ));
    }
    let req = CaptureRequest {
        display_id,
        width_px: width_px as usize,
        height_px: height_px as usize,
        own_pid: std::process::id() as i32,
    };

    let image = run_capture(req).map_err(PlatformError::Other)?;
    let frame = rect_from_cg(f);
    let visible = usable_visible_frame(rect_from_cg(screen.visibleFrame()), frame);
    let scale = image.width as f32 / frame.w;
    Ok((image, DisplayInfo { frame, visible, scale }))
}

/// The `NSScreen` whose frame contains the mouse, else the main screen.
fn screen_under_cursor(mtm: MainThreadMarker) -> Option<Retained<NSScreen>> {
    let p = NSEvent::mouseLocation();
    let p = Point { x: p.x as f32, y: p.y as f32 };
    NSScreen::screens(mtm)
        .iter()
        .find(|s| point_in_screen(p, rect_from_cg(s.frame())))
        .or_else(|| NSScreen::mainScreen(mtm))
}

/// `visible` if it is a finite, non-empty rect, else `frame`.
fn usable_visible_frame(visible: Rect, frame: Rect) -> Rect {
    let finite = [visible.x, visible.y, visible.w, visible.h].iter().all(|v| v.is_finite());
    if finite && visible.w > 0.0 && visible.h > 0.0 {
        visible
    } else {
        frame
    }
}

fn rect_from_cg(r: CGRect) -> Rect {
    Rect {
        x: r.origin.x as f32,
        y: r.origin.y as f32,
        w: r.size.width as f32,
        h: r.size.height as f32,
    }
}

/// `CGDirectDisplayID` from `deviceDescription["NSScreenNumber"]`.
fn display_id(screen: &NSScreen) -> Option<u32> {
    let desc = screen.deviceDescription();
    let value = desc.objectForKey(ns_string!("NSScreenNumber"))?;
    let number = value.downcast::<NSNumber>().ok()?;
    Some(number.unsignedIntValue())
}

/// Runs the asynchronous ScreenCaptureKit pipeline and waits for its result.
///
/// Threading assumption: ScreenCaptureKit delivers both completion handlers on its own
/// background queue, never the main queue, so blocking the main thread on the channel
/// cannot deadlock. If that ever changed, `recv_timeout` still bounds the wait and the
/// capture fails with a timeout instead of hanging.
fn run_capture(req: CaptureRequest) -> Result<Image, String> {
    let (tx, rx) = mpsc::channel::<Result<Image, String>>();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: ScreenCaptureKit passes either null or a valid object that lives for
            // the duration of this callback.
            let (content, error) = unsafe { (content.as_ref(), error.as_ref()) };
            let result = match content {
                Some(content) => start_screenshot(content, req, tx.clone()),
                None => Err(describe("could not list displays", error)),
            };
            if let Err(e) = result {
                let _ = tx.send(Err(e));
            }
        },
    );
    // SAFETY: the block has the signature the method expects; ScreenCaptureKit copies it.
    unsafe { SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(false, true, &handler) };
    match rx.recv_timeout(CAPTURE_TIMEOUT) {
        Ok(r) => r,
        Err(_) => Err("screen capture timed out".into()),
    }
}

/// Builds the filter/configuration for the requested display and starts the screenshot.
/// The final image (or error) is sent on `tx` from the screenshot completion handler.
fn start_screenshot(
    content: &SCShareableContent,
    req: CaptureRequest,
    tx: mpsc::Sender<Result<Image, String>>,
) -> Result<(), String> {
    // SAFETY: plain property getters on a valid SCShareableContent.
    let display = unsafe { content.displays() }
        .iter()
        // SAFETY: plain property getter on a valid SCDisplay.
        .find(|d| unsafe { d.displayID() } == req.display_id)
        .ok_or_else(|| "the display under the cursor is not capturable".to_string())?;
    // Exclude snapr's own windows (if any) so they never appear in the screenshot.
    // SAFETY: plain property getter on a valid SCShareableContent.
    let own: Vec<Retained<SCWindow>> = unsafe { content.windows() }
        .iter()
        .filter(|w| {
            // SAFETY: plain property getters on valid SCWindow / SCRunningApplication.
            unsafe { w.owningApplication() }
                .is_some_and(|a| unsafe { a.processID() } == req.own_pid)
        })
        .collect();
    let excluded = NSArray::from_retained_slice(&own);
    // SAFETY: valid display and window array; init consumes the fresh allocation.
    let filter = unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &display,
            &excluded,
        )
    };
    // SAFETY: a fresh configuration object; setters take plain values.
    let config = unsafe {
        let c = SCStreamConfiguration::new();
        c.setWidth(req.width_px);
        c.setHeight(req.height_px);
        c.setShowsCursor(false);
        c.setPixelFormat(PIXEL_FORMAT_BGRA);
        c
    };
    let done = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        // SAFETY: null or a valid object for the duration of this callback.
        let (image, error) = unsafe { (image.as_ref(), error.as_ref()) };
        let result = match image {
            Some(img) => cgimage_to_image(img),
            None => Err(describe("screen capture failed", error)),
        };
        let _ = tx.send(result);
    });
    // SAFETY: valid filter/config; the block matches the expected signature and is copied.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&done),
        )
    };
    Ok(())
}

fn describe(what: &str, error: Option<&NSError>) -> String {
    match error {
        Some(e) => format!("{what}: {}", e.localizedDescription()),
        None => what.to_string(),
    }
}

/// Renders a `CGImage` into tightly packed RGBA8 (sRGB) with straight alpha.
fn cgimage_to_image(img: &CGImage) -> Result<Image, String> {
    let (w, h) = (CGImage::width(Some(img)), CGImage::height(Some(img)));
    if w == 0 || h == 0 {
        return Err("screen capture returned an empty image".into());
    }
    let too_big = || "screen capture image is too large".to_string();
    let bytes_per_row = w.checked_mul(4).ok_or_else(too_big)?;
    let len = bytes_per_row.checked_mul(h).ok_or_else(too_big)?;
    let (Ok(width), Ok(height)) = (u32::try_from(w), u32::try_from(h)) else {
        return Err(too_big());
    };
    let mut rgba = vec![0u8; len];
    let space = CGColorSpace::with_name(Some(
        // SAFETY: an immutable CoreGraphics constant.
        unsafe { kCGColorSpaceSRGB },
    ))
    .or_else(CGColorSpace::new_device_rgb)
    .ok_or_else(|| "could not create a color space".to_string())?;
    // Byte order R,G,B,A in memory, premultiplied (bitmap contexts cannot be straight).
    let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    // SAFETY: `rgba` is a live buffer of exactly `bytes_per_row * h` bytes, which outlives
    // the context (dropped at the end of this function, before `rgba` is moved out).
    let ctx = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast::<c_void>(),
            w,
            h,
            8,
            bytes_per_row,
            Some(&space),
            info,
        )
    }
    .ok_or_else(|| "could not create a bitmap context".to_string())?;
    let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
    CGContext::draw_image(Some(&ctx), rect, Some(img));
    drop(ctx);
    unpremultiply(&mut rgba);
    Ok(Image {
        width,
        height,
        rgba,
    })
}

/// Converts premultiplied RGBA8 to straight alpha in place.
fn unpremultiply(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        if a == 0 || a == 255 {
            continue;
        }
        for c in &mut px[..3] {
            *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unusable_visible_frame_falls_back_to_frame() {
        let frame = Rect { x: 0.0, y: 0.0, w: 1440.0, h: 900.0 };
        let vis = Rect { x: 0.0, y: 80.0, w: 1440.0, h: 795.0 };
        assert_eq!(usable_visible_frame(vis, frame), vis);
        for bad in [
            Rect { w: 0.0, ..vis },
            Rect { h: -1.0, ..vis },
            Rect { x: f32::NAN, ..vis },
        ] {
            assert_eq!(usable_visible_frame(bad, frame), frame);
        }
    }

    #[test]
    fn unpremultiply_restores_straight_alpha() {
        let mut px = vec![100, 50, 0, 255, 64, 32, 0, 128, 9, 9, 9, 0, 200, 0, 0, 100];
        unpremultiply(&mut px);
        assert_eq!(&px[0..4], &[100, 50, 0, 255]); // opaque: unchanged
        assert_eq!(&px[4..8], &[128, 64, 0, 128]);
        assert_eq!(&px[8..12], &[9, 9, 9, 0]); // fully transparent: untouched, no div by 0
        assert_eq!(&px[12..16], &[255, 0, 0, 100]); // clamped
    }
}
