use objc2::{
    class, exception, msg_send,
    rc::{Retained, autoreleasepool},
};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSData;

pub(super) fn copy_link(link: &str) -> bool {
    exception::catch(|| {
        autoreleasepool(|_| {
            // The pasteboard service can return nil when access is denied, despite the SDK's nonnull type.
            let board: Option<Retained<NSPasteboard>> =
                unsafe { msg_send![class!(NSPasteboard), generalPasteboard] };
            write_link(board.as_deref(), link)
        })
    })
    .unwrap_or(false)
}

fn write_link(board: Option<&NSPasteboard>, link: &str) -> bool {
    let Some(board) = board else {
        return false;
    };
    let data = NSData::with_bytes(link.as_bytes());
    board.clearContents();
    board.setData_forType(Some(&data), unsafe { NSPasteboardTypeString })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_pasteboard_skips_automatic_copy() {
        assert!(!write_link(None, "http://127.0.0.1/s/synthetic"));
    }
}
