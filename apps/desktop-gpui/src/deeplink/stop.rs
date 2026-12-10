use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

use gpui::App;

#[cfg(not(target_os = "macos"))]
use crate::i18n::tr;
use crate::session::RecordingSession;

static PENDING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, PartialEq)]
pub(super) struct Request {
    received_at: Instant,
}

impl Request {
    pub(super) fn new() -> Option<Self> {
        let received_at = Instant::now();
        if PENDING.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(Self { received_at })
    }

    pub(super) fn confirm(self, cx: &mut App) {
        let session = RecordingSession::global(cx);
        let Some(ticket) = session.read(cx).link_stop_ticket(self.received_at) else {
            return;
        };
        cx.spawn(async move |cx| {
            let _pending = self;
            if !cx.update(|cx| session.read(cx).confirmation_is_current(&ticket)) {
                return;
            }
            #[cfg(target_os = "macos")]
            let approved = super::consent::confirm_stop(&ticket, cx).await;
            #[cfg(not(target_os = "macos"))]
            let approved = cx.background_executor().spawn(async { ask() }).await;
            if approved {
                cx.update(|cx| {
                    session.update(cx, |session, cx| {
                        if session.confirmation_is_current(&ticket) {
                            session.stop(cx);
                        }
                    });
                });
            }
        })
        .detach();
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        PENDING.store(false, Ordering::Release);
    }
}

#[cfg(target_os = "windows")]
fn ask() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
    };

    let wide = |s: &str| {
        s.encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>()
    };
    let title = wide(tr::main::link_stop::title());
    let message = wide(tr::main::link_stop::message());
    let response = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND,
        )
    };
    response == IDOK
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn ask() -> bool {
    crate::linux_dialog::show(&crate::linux_dialog::Request {
        title: tr::main::link_stop::title().to_string(),
        message: tr::main::link_stop::message().to_string(),
        accept: tr::main::link_stop::stop().to_string(),
        cancel: Some(tr::common::cancel().to_string()),
    })
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_links_do_not_queue_more_stop_prompts() {
        let first = Request::new().unwrap();
        assert!(Request::new().is_none());
        assert!(Request::new().is_none());
        drop(first);
        assert!(Request::new().is_some());
    }
}
