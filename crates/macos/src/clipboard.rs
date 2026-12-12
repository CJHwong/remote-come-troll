//! Read only an image representation on a local paste keystroke.
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardTypePNG,
    NSPasteboardTypeTIFF,
};
use objc2_foundation::NSDictionary;

pub fn clipboard_png() -> Result<Option<Vec<u8>>, String> {
    read_board(&NSPasteboard::generalPasteboard())
}

fn read_board(board: &NSPasteboard) -> Result<Option<Vec<u8>>, String> {
    // SAFETY: Both constants refer to AppKit's immutable pasteboard types.
    let (png, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
    let data = if let Some(data) = board.dataForType(png) {
        data
    } else if let Some(data) = board.dataForType(tiff) {
        let bitmap =
            NSBitmapImageRep::imageRepWithData(&data).ok_or("Unreadable clipboard image")?;
        // SAFETY: An empty dictionary has no untyped property values.
        unsafe {
            bitmap.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )
        }
        .ok_or("Could not convert clipboard image")?
    } else {
        return Ok(None);
    };
    if data.length() > rc_troll_server::images::MAX_SOURCE {
        return Err("Clipboard image exceeds 25 MiB.".into());
    }
    Ok(Some(data.to_vec()))
}

#[test]
fn reads_a_private_pasteboard_without_touching_the_users_clipboard() {
    let board = NSPasteboard::pasteboardWithUniqueName();
    assert!(read_board(&board).unwrap().is_none());
    let bytes = include_bytes!("../../../plugins/remote-come-troll/.claude-plugin/icon.png");
    let data = objc2_foundation::NSData::with_bytes(bytes);
    // SAFETY: This is AppKit's immutable PNG pasteboard type.
    assert!(board.setData_forType(Some(&data), unsafe { NSPasteboardTypePNG }));
    assert_eq!(
        read_board(&board).unwrap().as_deref(),
        Some(bytes.as_slice())
    );
    board.clearContents();
}
