//! Reading and writing the general pasteboard for the Clipboard miniapp, and the
//! pasteboard side of drag and drop.

use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, ProtocolObject};
use objc2::{sel, ClassType};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardAccessBehavior,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSObjectProtocol, NSString, NSURL};
use snapr_core::notch::{is_private_type, ClipKind};

/// False once macOS asks the user about (or denies) every programmatic clipboard read.
pub fn may_read(pb: &NSPasteboard) -> bool {
    // `accessBehavior` only exists on macOS 15.4 and later.
    if !pb.respondsToSelector(sel!(accessBehavior)) {
        return true;
    }
    let b = pb.accessBehavior();
    b != NSPasteboardAccessBehavior::Ask && b != NSPasteboardAccessBehavior::AlwaysDeny
}

/// The current contents, unless they are marked private or of no supported kind.
pub fn read(pb: &NSPasteboard) -> Option<ClipKind> {
    let types: Vec<String> = pb.types()?.iter().map(|t| t.to_string()).collect();
    if types.iter().any(|t| is_private_type(t)) {
        return None;
    }
    if types.iter().any(|t| t == "public.file-url") {
        let files = file_paths(pb);
        if !files.is_empty() {
            return Some(ClipKind::Files(files));
        }
    }
    // SAFETY: immutable framework constants.
    let (string, png, tiff) =
        unsafe { (NSPasteboardTypeString, NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
    if let Some(s) = pb.stringForType(string) {
        return Some(ClipKind::Text(s.to_string()));
    }
    if let Some(d) = pb.dataForType(png) {
        return Some(ClipKind::Image(d.to_vec()));
    }
    let rep = NSBitmapImageRep::imageRepWithData(&*pb.dataForType(tiff)?)?;
    png_of(&rep).map(ClipKind::Image)
}

pub fn png_of(rep: &NSBitmapImageRep) -> Option<Vec<u8>> {
    // SAFETY: an empty property dictionary is valid for every storage type.
    let d = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(d.to_vec())
}

/// Paths of the file URLs on `pb`.
pub fn file_paths(pb: &NSPasteboard) -> Vec<PathBuf> {
    let classes: Retained<NSArray<AnyClass>> = NSArray::from_slice(&[NSURL::class()]);
    // SAFETY: NSURL supports pasteboard reading; no options.
    let Some(objects) = (unsafe { pb.readObjectsForClasses_options(&classes, None) }) else {
        return Vec::new();
    };
    objects
        .iter()
        .filter_map(|o| o.downcast::<NSURL>().ok())
        .filter(|u| u.isFileURL())
        // Finder may hand out file reference URLs; resolve them to real paths.
        .filter_map(|u| u.filePathURL().unwrap_or(u).path())
        .map(|p| PathBuf::from(p.to_string()))
        .collect()
}

/// `path` spelled the way AppKit spells it (accents decomposed), so a file added from a
/// saved screenshot and the same file dropped from Finder compare equal.
pub fn normalized(path: &Path) -> PathBuf {
    file_url(path).path().map_or_else(|| path.to_path_buf(), |p| PathBuf::from(p.to_string()))
}

pub fn file_url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

type Writer = Retained<ProtocolObject<dyn NSPasteboardWriting>>;

pub fn file_writer(path: &Path) -> Writer {
    ProtocolObject::from_retained(file_url(path))
}

pub fn text_writer(text: &str) -> Writer {
    ProtocolObject::from_retained(NSString::from_str(text))
}

/// Replaces the pasteboard contents with `kind`.
pub fn write(pb: &NSPasteboard, kind: &ClipKind) -> bool {
    pb.clearContents();
    match kind {
        ClipKind::Text(t) => {
            // SAFETY: immutable framework constant.
            pb.setString_forType(&NSString::from_str(t), unsafe { NSPasteboardTypeString })
        }
        ClipKind::Image(b) => {
            // SAFETY: immutable framework constant.
            pb.setData_forType(Some(&NSData::with_bytes(b)), unsafe { NSPasteboardTypePNG })
        }
        ClipKind::Files(files) => {
            let urls: Vec<Writer> = files.iter().map(|f| file_writer(f)).collect();
            pb.writeObjects(&NSArray::from_retained_slice(&urls))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_app_kit::NSPasteboardType;

    /// A private pasteboard, so tests never touch the user's clipboard.
    fn with_pb(f: impl FnOnce(&NSPasteboard)) {
        let pb = NSPasteboard::pasteboardWithUniqueName();
        f(&pb);
        pb.clearContents();
    }

    #[test]
    fn text_image_and_files_round_trip() {
        let kinds = [
            ClipKind::Text("Tiếng Việt\n2".into()),
            ClipKind::Image(vec![0x89, b'P', b'N', b'G', 1, 2, 3]),
            ClipKind::Files(vec!["/tmp/a b.txt".into(), normalized(Path::new("/tmp/ế.png"))]),
        ];
        for kind in kinds {
            with_pb(|pb| {
                assert!(write(pb, &kind));
                assert_eq!(read(pb), Some(kind.clone()));
            });
        }
    }

    #[test]
    fn composed_and_decomposed_names_normalize_to_one_path() {
        let (composed, decomposed) = ("/tmp/\u{1EBF}.png", "/tmp/e\u{302}\u{301}.png");
        assert_eq!(normalized(Path::new(composed)), normalized(Path::new(decomposed)));
    }

    #[test]
    fn concealed_items_are_not_read() {
        with_pb(|pb| {
            write(pb, &ClipKind::Text("hunter2".into()));
            let ty: &NSPasteboardType = &NSString::from_str("org.nspasteboard.ConcealedType");
            pb.setString_forType(&NSString::from_str(""), ty);
            assert_eq!(read(pb), None);
        });
    }

    #[test]
    fn web_urls_are_not_files() {
        with_pb(|pb| {
            pb.clearContents();
            let url = NSURL::URLWithString(&NSString::from_str("https://example.com/a")).unwrap();
            pb.writeObjects(&NSArray::from_retained_slice(&[ProtocolObject::from_retained(url)]));
            assert!(file_paths(pb).is_empty());
        });
    }
}
