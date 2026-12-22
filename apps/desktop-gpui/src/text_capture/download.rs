use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use gpui::{App, Global, WindowHandle};
use tokio::sync::{mpsc, oneshot};

use super::{
    download_view::{self, Action, DownloadView},
    model_files,
};

const READER: &str = "reader";
static SESSION: Mutex<Option<Reader>> = Mutex::new(None);
static DAMAGED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reader {
    Apple,
    Downloaded,
}

impl Reader {
    fn parse(value: Option<&str>) -> Option<Self> {
        match value {
            Some("apple") => Some(Self::Apple),
            Some("downloaded") => Some(Self::Downloaded),
            _ => None,
        }
    }

    fn remember(self) {
        let name = match self {
            Self::Apple => "apple",
            Self::Downloaded => "downloaded",
        };
        *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(self);
        DAMAGED.store(false, Ordering::Release);
        if !super::save(READER, name.into()) {
            tracing::warn!("Could not save the text reader preference");
        }
    }
}

fn choice() -> Option<Reader> {
    let session = *SESSION.lock().unwrap_or_else(|e| e.into_inner());
    session.or_else(|| {
        let values = crate::store::store_section(super::STORE_SECTION);
        Reader::parse(values.get(READER).and_then(|value| value.as_str()))
    })
}

pub(super) fn uses_model(language: Option<&str>) -> bool {
    language.is_none() && choice() == Some(Reader::Downloaded)
}

pub(super) fn damaged() {
    DAMAGED.store(true, Ordering::Release);
}

#[derive(Default)]
struct Dialog(Option<Request>);
impl Global for Dialog {}

struct Request {
    handle: WindowHandle<DownloadView>,
    permit: oneshot::Sender<()>,
    cancel: Arc<AtomicBool>,
    downloading: bool,
    verified_cache: bool,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        if let Some(request) = self.0.take() {
            request.cancel.store(true, Ordering::Release);
        }
    }
}

fn needs_choice(reader: Option<Reader>, damaged: bool, manage: bool) -> bool {
    manage || reader.is_none() || (reader == Some(Reader::Downloaded) && damaged)
}

fn replace_request(
    permit: &mut oneshot::Sender<()>,
    manage: bool,
) -> Option<oneshot::Receiver<()>> {
    if manage {
        return None;
    }
    let (next, wait) = oneshot::channel();
    *permit = next;
    Some(wait)
}

pub(super) fn manage(cx: &mut App) {
    drop(prompt(true, cx));
}

pub(super) fn prompt(manage: bool, cx: &mut App) -> Option<oneshot::Receiver<()>> {
    if let Some(handle) = cx.default_global::<Dialog>().0.as_ref().map(|r| r.handle) {
        if handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
        {
            let request = cx.default_global::<Dialog>().0.as_mut()?;
            return replace_request(&mut request.permit, manage);
        }
        if let Some(old) = cx.default_global::<Dialog>().0.take() {
            old.cancel.store(true, Ordering::Release);
        }
    }
    if !manage && super::Settings::load().language.is_some() {
        return None;
    }
    if !needs_choice(choice(), DAMAGED.load(Ordering::Acquire), manage) {
        return None;
    }
    let (permit, wait) = oneshot::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let id = cancel.clone();
    match download_view::open(cx, move |action, cx| act(&id, action, cx)) {
        Ok(handle) => {
            cx.default_global::<Dialog>().0 = Some(Request {
                handle,
                permit,
                cancel: cancel.clone(),
                downloading: false,
                verified_cache: false,
            });
            if manage || choice().is_none() {
                let cached = cx
                    .background_executor()
                    .spawn(async { model_files::load_verified(&model_files::model_dir()).is_ok() });
                cx.spawn(async move |cx| {
                    if cached.await {
                        cx.update(|cx| {
                            if let Some(request) = current(&cancel, cx)
                                && !request.downloading
                            {
                                request.verified_cache = true;
                                download_view::installed(handle, cx);
                            }
                        });
                    }
                })
                .detach();
            }
            Some(wait)
        }
        Err(error) => {
            tracing::warn!("Could not open the text reader chooser: {error}");
            None
        }
    }
}

fn current<'a>(id: &Arc<AtomicBool>, cx: &'a mut App) -> Option<&'a mut Request> {
    cx.default_global::<Dialog>()
        .0
        .as_mut()
        .filter(|r| Arc::ptr_eq(&r.cancel, id))
}

fn finish(id: &Arc<AtomicBool>, reader: Option<Reader>, cx: &mut App) {
    if current(id, cx).is_none() {
        return;
    }
    let Some(request) = cx.default_global::<Dialog>().0.take() else {
        return;
    };
    request.cancel.store(true, Ordering::Release);
    if let Some(reader) = reader {
        if reader == Reader::Downloaded && !download_view::close(request.handle, cx) {
            return;
        }
        reader.remember();
        let _ = request.permit.send(());
    }
}

fn act(id: &Arc<AtomicBool>, action: Action, cx: &mut App) {
    match action {
        Action::Apple => finish(id, Some(Reader::Apple), cx),
        Action::Cancel => finish(id, None, cx),
        Action::Download => start_download(id, cx),
    }
}

fn start_download(id: &Arc<AtomicBool>, cx: &mut App) {
    let Some(request) = current(id, cx) else {
        return;
    };
    if std::mem::replace(&mut request.downloading, true) {
        return;
    }
    let handle = request.handle;
    let cached = std::mem::take(&mut request.verified_cache);
    let id = id.clone();
    let cancel = id.clone();
    let (send, mut receive) = mpsc::unbounded_channel();
    let job = gpui_tokio::Tokio::spawn(cx, async move {
        let dir = model_files::model_dir();
        if cached {
            return tokio::task::spawn_blocking(move || model_files::load_verified(&dir).map(drop))
                .await
                .map_err(|error| error.to_string())?;
        }
        let previous = std::sync::atomic::AtomicU8::new(u8::MAX);
        model_files::download(&dir, &cancel, |bytes| {
            let percent = (100 * bytes / model_files::TOTAL_BYTES).min(99) as u8;
            if previous.swap(percent, Ordering::Relaxed) != percent {
                let _ = send.send(percent);
            }
        })
        .await
    });
    cx.spawn(async move |cx| {
        while let Some(percent) = receive.recv().await {
            if id.load(Ordering::Acquire) {
                return;
            }
            cx.update(|cx| download_view::progress(handle, percent, cx));
        }
        let result = job.await;
        cx.update(|cx| {
            let Some(request) = current(&id, cx) else {
                return;
            };
            request.downloading = false;
            if matches!(result, Ok(Ok(()))) {
                finish(&id, Some(Reader::Downloaded), cx);
            } else {
                tracing::warn!("Could not install the optional text reader");
                download_view::failed(handle, cx);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_copy_resumes_once_and_settings_preserves_it() {
        let (mut permit, mut first) = oneshot::channel();
        let mut latest = replace_request(&mut permit, false).unwrap();
        assert!(replace_request(&mut permit, true).is_none());
        assert_eq!(first.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        permit.send(()).unwrap();
        assert_eq!(latest.try_recv(), Ok(()));
        assert_eq!(latest.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    }

    #[test]
    fn only_a_known_choice_skips_the_prompt() {
        for stored in [None, Some(""), Some("newer-setting")] {
            assert!(needs_choice(Reader::parse(stored), false, false));
        }
        for reader in [Reader::Apple, Reader::Downloaded] {
            assert!(!needs_choice(Some(reader), false, false));
            assert!(needs_choice(Some(reader), false, true));
        }
        assert!(!needs_choice(Some(Reader::Apple), true, false));
        assert!(needs_choice(Some(Reader::Downloaded), true, false));
    }
}
