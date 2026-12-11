use std::{
    fs,
    io::{self, Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio},
    sync::{Arc, Mutex, MutexGuard},
};

use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Dwm::DwmFlush,
    System::Threading::CREATE_NO_WINDOW,
    UI::WindowsAndMessaging::{
        FindWindowExW, FindWindowW, GetWindowThreadProcessId, IsWindowVisible, SW_HIDE, SW_SHOWNA,
        ShowWindow,
    },
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `SHELLDLL_DefView` lives under `Progman`, or under one of the
/// `WorkerW` windows once the wallpaper has animated.
fn icon_list() -> Option<HWND> {
    let progman = wide("Progman");
    let worker = wide("WorkerW");
    let defview = wide("SHELLDLL_DefView");
    let listview = wide("SysListView32");
    unsafe {
        let mut view = std::ptr::null_mut();
        let progman_window = FindWindowW(progman.as_ptr(), std::ptr::null());
        if !progman_window.is_null() {
            view = FindWindowExW(
                progman_window,
                std::ptr::null_mut(),
                defview.as_ptr(),
                std::ptr::null(),
            );
        }
        let mut after = std::ptr::null_mut();
        while view.is_null() {
            after = FindWindowExW(
                std::ptr::null_mut(),
                after,
                worker.as_ptr(),
                std::ptr::null(),
            );
            if after.is_null() {
                return None;
            }
            view = FindWindowExW(
                after,
                std::ptr::null_mut(),
                defview.as_ptr(),
                std::ptr::null(),
            );
        }
        let list = FindWindowExW(
            view,
            std::ptr::null_mut(),
            listview.as_ptr(),
            std::ptr::null(),
        );
        (!list.is_null()).then_some(list)
    }
}

pub const WATCH_ARG: &str = "--watch-desktop-icons";

struct State {
    users: usize,
    restore: Option<(String, PathBuf)>,
    watcher: Option<ChildStdin>,
}

fn state() -> MutexGuard<'static, State> {
    static STATE: Mutex<State> = Mutex::new(State {
        users: 0,
        restore: None,
        watcher: None,
    });
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn identity(list: HWND) -> String {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(list, &mut pid) };
    format!("{pid}:{}", list as usize)
}

fn visible(list: HWND) -> bool {
    unsafe { IsWindowVisible(list) != 0 }
}

fn set_visible(list: HWND, show: bool) -> io::Result<()> {
    unsafe { ShowWindow(list, if show { SW_SHOWNA } else { SW_HIDE }) };
    if visible(list) != show {
        return Err(io::Error::other(
            "Explorer could not change desktop icon visibility",
        ));
    }
    unsafe { DwmFlush() };
    Ok(())
}

fn restore(owner: &str, marker: &Path) -> io::Result<()> {
    let list = icon_list().ok_or_else(|| io::Error::other("Desktop icon list not found"))?;
    if (owner == "1"
        || owner
            .split_once('/')
            .is_some_and(|(_, id)| id == identity(list)))
        && !visible(list)
    {
        set_visible(list, true)?;
    }
    if fs::read_to_string(marker).is_ok_and(|current| current == owner) {
        fs::remove_file(marker)?;
    }
    Ok(())
}

pub(super) fn restore_previous(marker: &Path) {
    let state = state();
    if state.users == 0
        && let Ok(owner) = fs::read_to_string(marker)
        && let Err(error) = restore(&owner, marker)
    {
        tracing::warn!(%error, "Could not restore desktop icons from the last session");
    }
}

pub(super) fn wait_for_parent(marker: &Path) {
    let mut input = io::stdin().lock();
    let mut pid = [0; 4];
    if input.read_exact(&mut pid).is_ok()
        && input.read_exact(&mut [0]).is_err()
        && let Ok(owner) = fs::read_to_string(marker)
        && owner.starts_with(&format!("{}/", u32::from_le_bytes(pid)))
    {
        let _ = restore(&owner, marker);
    }
}

impl State {
    fn watch(&mut self) -> io::Result<()> {
        if self.watcher.is_none() {
            let mut child = Command::new(std::env::current_exe()?);
            #[cfg(not(test))]
            child.arg(WATCH_ARG);
            #[cfg(test)]
            child.args([
                "--exact",
                "desktop_icons::windows::tests::watch_parent",
                "--ignored",
            ]);
            let mut pipe = child
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?
                .stdin
                .ok_or_else(|| io::Error::other("No desktop icon recovery pipe"))?;
            pipe.write_all(&std::process::id().to_le_bytes())?;
            self.watcher = Some(pipe);
        }
        Ok(())
    }

    fn hide(&mut self, marker: &Path, recording: bool) -> io::Result<()> {
        let list = icon_list().ok_or_else(|| io::Error::other("Desktop icon list not found"))?;
        let shown = visible(list);
        if recording && (shown || self.restore.is_some()) {
            self.watch()?;
        }
        if shown {
            let owner = format!("{}/{}", std::process::id(), identity(list));
            if let Err(error) = fs::write(marker, &owner) {
                if recording {
                    return Err(error);
                }
                tracing::warn!(%error, "Could not write desktop icon recovery marker");
            }
            self.restore = Some((owner, marker.to_owned()));
            set_visible(list, false)?;
        }
        Ok(())
    }

    fn restore(&mut self) {
        if let Some((owner, marker)) = self.restore.as_ref() {
            if let Err(error) = restore(owner, marker) {
                tracing::warn!(%error, "Could not restore desktop icons");
                return;
            }
            self.restore = None;
        }
        if let Some(mut watcher) = self.watcher.take() {
            let _ = watcher.write_all(&[1]);
        }
    }
}

pub(super) fn restore_on_quit() {
    state().restore();
}

pub struct HiddenIcons(());

impl HiddenIcons {
    pub fn acquire(marker: &Path) -> io::Result<Self> {
        Self::acquire_for(marker, false)
    }

    fn acquire_for(marker: &Path, recording: bool) -> io::Result<Self> {
        let mut state = state();
        if let Err(error) = state.hide(marker, recording) {
            if state.users == 0 {
                state.restore();
            }
            return Err(error);
        }
        state.users += 1;
        Ok(Self(()))
    }
}

impl Drop for HiddenIcons {
    fn drop(&mut self) {
        let mut state = state();
        state.users -= 1;
        if state.users == 0 {
            state.restore();
        }
    }
}

#[derive(Clone)]
pub struct RecordingIcons(Arc<Mutex<Option<HiddenIcons>>>);

impl RecordingIcons {
    pub fn acquire(marker: &Path) -> io::Result<Self> {
        let icons = HiddenIcons::acquire_for(marker, true)?;
        Ok(Self(Arc::new(Mutex::new(Some(icons)))))
    }

    pub fn check_before_resume(&self, marker: &Path) -> io::Result<()> {
        let icons = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if icons.is_some() {
            state().hide(marker, true)?;
        }
        Ok(())
    }

    pub fn release(&self) {
        drop(
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take(),
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "recovery helper for the desktop icon recording test"]
    fn watch_parent() {
        super::wait_for_parent(&super::super::marker_path());
    }
}
