use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Dwm::DwmFlush,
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

#[derive(Default)]
struct State {
    users: usize,
    restore: Option<(String, PathBuf)>,
}

fn state() -> MutexGuard<'static, State> {
    static STATE: Mutex<State> = Mutex::new(State {
        users: 0,
        restore: None,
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
    if (owner == "1" || identity(list) == owner) && !visible(list) {
        set_visible(list, true)?;
    }
    fs::remove_file(marker)
}

pub(super) fn restore_previous(marker: &Path) {
    if let Ok(owner) = fs::read_to_string(marker)
        && let Err(error) = restore(&owner, marker)
    {
        tracing::warn!(%error, "Could not restore desktop icons from the last session");
    }
}

impl State {
    fn restore(&mut self) {
        if let Some((owner, marker)) = self.restore.as_ref() {
            if let Err(error) = restore(owner, marker) {
                tracing::warn!(%error, "Could not restore desktop icons");
                return;
            }
            self.restore = None;
        }
    }
}

pub(super) fn restore_on_quit() {
    state().restore();
}

pub struct HiddenIcons(());

impl HiddenIcons {
    pub fn acquire(marker: &Path) -> io::Result<Self> {
        let mut state = state();
        let list = icon_list().ok_or_else(|| io::Error::other("Desktop icon list not found"))?;
        if visible(list) {
            let owner = identity(list);
            fs::write(marker, &owner)?;
            state.restore = Some((owner, marker.to_owned()));
            if let Err(error) = set_visible(list, false) {
                state.restore();
                return Err(error);
            }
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
