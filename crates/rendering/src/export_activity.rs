use std::sync::atomic::{AtomicUsize, Ordering};

static EXPORTS_RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Held for as long as an export runs, so background work in the same
/// process (hover analysis) can step aside instead of slowing the export.
pub struct ExportActivity {
    _user_activity: UserActivity,
}

impl ExportActivity {
    pub fn begin() -> Self {
        EXPORTS_RUNNING.fetch_add(1, Ordering::AcqRel);
        Self {
            _user_activity: UserActivity::begin(),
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
    _app_nap: macos::AppNapDisabled,
}

impl UserActivity {
    pub fn begin() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            _app_nap: macos::AppNapDisabled::new(),
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::CStr;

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
        pub fn new() -> Self {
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
        let preparing = UserActivity::begin();
        assert_eq!(ExportActivity::any_running(), before);
        #[cfg(target_os = "macos")]
        assert_eq!(app_nap_holds(), 1);
        drop(preparing);
        let first = ExportActivity::begin();
        let second = ExportActivity::begin();
        assert!(ExportActivity::any_running());
        #[cfg(target_os = "macos")]
        assert_eq!(app_nap_holds(), 2);
        drop(first);
        assert!(ExportActivity::any_running());
        #[cfg(target_os = "macos")]
        assert_eq!(app_nap_holds(), 1);
        drop(second);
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
