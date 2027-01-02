use libc::qos_class_t::{QOS_CLASS_USER_INITIATED, QOS_CLASS_USER_INTERACTIVE};

#[derive(Clone, Copy, Debug)]
pub enum MacOsQosClass {
    UserInteractive,
    UserInitiated,
}

impl MacOsQosClass {
    fn as_raw(self) -> libc::qos_class_t {
        match self {
            Self::UserInteractive => QOS_CLASS_USER_INTERACTIVE,
            Self::UserInitiated => QOS_CLASS_USER_INITIATED,
        }
    }
}

pub fn set_current_thread_qos(qos_class: MacOsQosClass) -> i32 {
    unsafe { libc::pthread_set_qos_class_self_np(qos_class.as_raw(), 0) }
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut libc::mach_timebase_info) -> libc::kern_return_t;
}

/// Marks the current thread as a periodic real-time thread that needs
/// `computation` of CPU time in every `period`. The kernel then wakes it on
/// time instead of coalescing its timers, and demotes it again if it uses more
/// CPU than it asked for.
pub fn set_current_thread_time_constraint(
    period: std::time::Duration,
    computation: std::time::Duration,
) -> libc::kern_return_t {
    let mut timebase = libc::mach_timebase_info { numer: 0, denom: 0 };
    let result = unsafe { mach_timebase_info(&mut timebase) };
    if result != libc::KERN_SUCCESS {
        return result;
    }
    let to_abs = |duration: std::time::Duration| {
        let ticks = duration.as_nanos() * u128::from(timebase.denom) / u128::from(timebase.numer);
        u32::try_from(ticks).unwrap_or(u32::MAX)
    };
    let mut policy = libc::thread_time_constraint_policy {
        period: to_abs(period),
        computation: to_abs(computation.min(period)),
        constraint: to_abs(period),
        preemptible: 1,
    };
    unsafe {
        libc::thread_policy_set(
            libc::pthread_mach_thread_np(libc::pthread_self()),
            libc::THREAD_TIME_CONSTRAINT_POLICY as libc::thread_policy_flavor_t,
            (&mut policy as *mut libc::thread_time_constraint_policy).cast(),
            libc::THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    #[test]
    fn time_constraint_is_accepted_for_a_60_fps_thread() {
        let result = std::thread::spawn(|| {
            super::set_current_thread_time_constraint(
                Duration::from_secs(1) / 60,
                Duration::from_millis(2),
            )
        })
        .join()
        .unwrap();
        assert_eq!(result, libc::KERN_SUCCESS);
    }
}
