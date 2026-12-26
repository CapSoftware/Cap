use std::sync::atomic::{AtomicUsize, Ordering};

static EXPORTS_RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Held for as long as an export runs, so background work in the same
/// process (hover analysis) can step aside instead of slowing the export.
pub struct ExportActivity {
    _user_activity: Option<UserActivity>,
}

impl ExportActivity {
    pub fn begin() -> Self {
        Self::begin_video(false)
    }

    pub fn begin_video(estimating: bool) -> Self {
        EXPORTS_RUNNING.fetch_add(1, Ordering::AcqRel);
        Self {
            _user_activity: (!estimating).then(UserActivity::begin),
        }
    }

    pub fn any_running() -> bool {
        EXPORTS_RUNNING.load(Ordering::Acquire) > 0
    }
}

impl Drop for ExportActivity {
    fn drop(&mut self) {
        EXPORTS_RUNNING.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Held while the user waits for work, so macOS runs it at full speed and
/// does not go to sleep while another app is in front.
pub struct UserActivity {
    #[cfg(target_os = "macos")]
    _app_nap: std::sync::Arc<macos::AppNapDisabled>,
}

impl UserActivity {
    pub fn begin() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            _app_nap: macos::AppNapDisabled::shared(),
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        ffi::CStr,
        sync::{Arc, Mutex, PoisonError, Weak},
    };

    use objc2::{
        class, msg_send,
        rc::{Retained, autoreleasepool},
        runtime::AnyObject,
    };

    const NS_ACTIVITY_USER_INITIATED: u64 = 0x00FF_FFFF;
    pub const REASON: &CStr = c"Cap is exporting";

    pub struct AppNapDisabled(Retained<AnyObject>);

    // SAFETY: NSProcessInfo is thread-safe, and the token is only passed back to it.
    unsafe impl Send for AppNapDisabled {}
    unsafe impl Sync for AppNapDisabled {}

    impl AppNapDisabled {
        pub fn shared() -> Arc<Self> {
            static CURRENT: Mutex<Weak<AppNapDisabled>> = Mutex::new(Weak::new());
            let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(activity) = current.upgrade() {
                return activity;
            }
            let activity = Arc::new(Self::new());
            *current = Arc::downgrade(&activity);
            activity
        }

        fn new() -> Self {
            autoreleasepool(|_| unsafe {
                let info: Retained<AnyObject> = msg_send![class!(NSProcessInfo), processInfo];
                let reason: Retained<AnyObject> =
                    msg_send![class!(NSString), stringWithUTF8String: REASON.as_ptr()];
                Self(msg_send![
                    &*info,
                    beginActivityWithOptions: NS_ACTIVITY_USER_INITIATED,
                    reason: &*reason,
                ])
            })
        }
    }

    impl Drop for AppNapDisabled {
        fn drop(&mut self) {
            autoreleasepool(|_| unsafe {
                let info: Retained<AnyObject> = msg_send![class!(NSProcessInfo), processInfo];
                let _: () = msg_send![&*info, endActivity: &*self.0];
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_while_any_export_is_held() {
        let before = ExportActivity::any_running();
        let estimate = ExportActivity::begin_video(true);
        assert!(ExportActivity::any_running());
        #[cfg(target_os = "macos")]
        assert_eq!(app_nap_holds(), 0);
        let first = {
            let _preparing = UserActivity::begin();
            ExportActivity::begin_video(false)
        };
        #[cfg(target_os = "macos")]
        assert_eq!(app_nap_holds(), 1);
        let second = ExportActivity::begin();
        #[cfg(target_os = "macos")]
        assert_eq!(app_nap_holds(), 1);
        drop(first);

        #[cfg(target_os = "macos")]
        assert_eq!(app_nap_holds(), 1);
        drop(second);
        assert!(ExportActivity::any_running());
        #[cfg(target_os = "macos")]
        assert_eq!(app_nap_holds(), 0);
        drop(estimate);
        assert_eq!(ExportActivity::any_running(), before);
        #[cfg(target_os = "macos")]
        assert_eq!(app_nap_holds(), 0);
    }

    #[cfg(target_os = "macos")]
    fn app_nap_holds() -> usize {
        let output = std::process::Command::new("/usr/bin/pmset")
            .args(["-g", "assertions"])
            .output()
            .unwrap();
        let process = format!("pid {}(", std::process::id());
        let reason = macos::REASON.to_str().unwrap();
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.contains(&process) && line.contains(reason))
            .count()
    }
}
