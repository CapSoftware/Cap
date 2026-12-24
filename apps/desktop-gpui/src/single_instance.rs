use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
pub(crate) mod stop_review;

#[cfg(windows)]
static INSTANCE_MUTEX: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
static INSTANCE_LOCK: std::sync::OnceLock<MacInstanceLock> = std::sync::OnceLock::new();

#[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
const MAX_FORWARDED_DEEP_LINK_BYTES: usize = 1024 * 1024;

#[cfg(any(windows, target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ForwardingEndpoint {
    pid: u32,
    port: u16,
    secret: u64,
}

#[cfg(any(windows, target_os = "macos", test))]
#[derive(Debug, PartialEq, Eq)]
enum ForwardedRequest {
    DeepLink(String),
    #[cfg(any(windows, target_os = "macos"))]
    Reopen,
}

#[cfg(any(windows, target_os = "macos"))]
const REOPEN_ACK: u8 = 1;

fn pidfile() -> PathBuf {
    crate::store::app_data_dir().join("cap-gpui.pid")
}

pub fn acquire() {
    let path = pidfile();
    #[cfg(target_os = "macos")]
    {
        let lock = match acquire_macos_instance(
            &path,
            std::env::args().skip(1),
            activate_macos_instance,
        ) {
            Ok(Some(lock)) => lock,
            Ok(None) => crate::startup::exit(0),
            Err(error) => {
                crate::startup::fail(format!("Could not acquire the Cap instance lock: {error}"))
            }
        };
        if INSTANCE_LOCK.set(lock).is_err() {
            crate::startup::fail("The Cap instance lock was initialized twice.");
        }
        if let Err(error) = publish_macos_pidfile(&path) {
            crate::startup::fail(format!(
                "Could not publish the Cap instance pidfile: {error}"
            ));
        }
    }
    #[cfg(windows)]
    let _launch_lock = acquire_windows_instance(&path);
    #[cfg(target_os = "linux")]
    let _launch_lock = match acquire_linux_instance(
        &path,
        |pid| forward_linux_reopen(&path, pid),
        crate::startup::confirm_quit_unresponsive,
    ) {
        Ok(LinuxLaunch::HandedOff | LinuxLaunch::Cancelled) => crate::startup::exit(0),
        Ok(LinuxLaunch::Start(lock)) => lock,
        Err(error) => crate::startup::fail(error),
    };
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        if let Err(error) = std::fs::write(&path, std::process::id().to_string()) {
            tracing::warn!(%error, "could not write the instance pidfile");
        }
    }

    #[cfg(target_os = "linux")]
    if let Err(error) = start_linux_reopen(&path) {
        crate::startup::fail(format!("Could not start Cap activation: {error}"));
    }

    #[cfg(target_os = "macos")]
    if let Err(error) = start_deep_link_forwarding(&path) {
        crate::startup::fail(format!("Could not start Cap deep-link forwarding: {error}"));
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug)]
enum LinuxLaunch {
    HandedOff,
    Cancelled,
    /// Held until this launch has published its pidfile and activation
    /// socket, so the next launch finds them instead of a stale pid.
    Start(std::fs::File),
}

/// Launches of one profile take turns through an exclusive lock, so two of
/// them can never both end the same hung copy and both carry on. Every pass
/// repeats the hand-off, so a copy that recovered or exited while the prompt
/// was open is never ended, and only the exact process the user confirmed is.
/// The pidfd is taken before the prompt, so however long the prompt stays up
/// a reused pid can never receive the signal. A launch that waits on the lock
/// while another launch shows the prompt then hands off to whichever copy
/// that prompt leaves running.
#[cfg(target_os = "linux")]
fn acquire_linux_instance(
    path: &Path,
    mut forward: impl FnMut(u32) -> std::io::Result<()>,
    mut confirm: impl FnMut() -> bool,
) -> Result<LinuxLaunch, String> {
    let lock = lock_linux_launch(path)
        .map_err(|error| format!("Could not acquire the Cap instance lock: {error}"))?;
    let mut confirmed: Option<(u32, LinuxProcess)> = None;
    let mut ended = None;
    loop {
        let Some(pid) = running_linux_instance(path) else {
            return Ok(LinuxLaunch::Start(lock));
        };
        match forward(pid) {
            Ok(()) => {
                tracing::info!(pid, "Requested the existing Cap GPUI controls");
                return Ok(LinuxLaunch::HandedOff);
            }
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                return Err(format!(
                    "Could not open Cap with these launch arguments: {error}"
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(format!(
                    "Cap is already running (process {pid}) and its activation queue is busy: {error}. Wait a moment, then open Cap again."
                ));
            }
            Err(error) => {
                tracing::warn!(pid, %error, "The running Cap GPUI did not answer the reopen request")
            }
        }
        let confirmed_pid = confirmed.as_ref().map(|(pid, _)| *pid);
        match takeover_step(pid, confirmed_pid, ended) {
            TakeoverStep::Ask => {
                let process = match LinuxProcess::open(pid as i32) {
                    Ok(process) => process,
                    Err(error) if error.raw_os_error() == Some(libc::ESRCH) => continue,
                    Err(error) => {
                        return Err(format!(
                            "Another copy of Cap (process {pid}) is running but isn't responding, and it could not be checked: {error}"
                        ));
                    }
                };
                if !is_cap_gpui(pid as i32) {
                    continue;
                }
                if !confirm() {
                    return Ok(LinuxLaunch::Cancelled);
                }
                confirmed = Some((pid, process));
            }
            TakeoverStep::End => {
                let Some((_, process)) = confirmed.take() else {
                    continue;
                };
                if !end_linux_instance(&process) {
                    return Err(format!(
                        "The copy of Cap that isn't responding (process {pid}) could not be quit."
                    ));
                }
                tracing::info!(pid, "ended the unresponsive Cap GPUI");
                ended = Some(pid);
            }
            TakeoverStep::GiveUp => {
                return Err(format!(
                    "The copy of Cap that isn't responding (process {pid}) could not be quit."
                ));
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn running_linux_instance(path: &Path) -> Option<u32> {
    let pid = std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<i32>()
        .ok()?;
    (pid > 0 && pid != std::process::id() as i32 && is_cap_gpui(pid)).then_some(pid as u32)
}

#[cfg(target_os = "linux")]
fn lock_linux_launch(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path.with_extension("lock"))?;
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(file);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(target_os = "linux")]
struct LinuxProcess(std::os::fd::OwnedFd);

#[cfg(target_os = "linux")]
impl LinuxProcess {
    fn open(pid: i32) -> std::io::Result<Self> {
        use std::os::fd::FromRawFd;

        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self(unsafe {
            std::os::fd::OwnedFd::from_raw_fd(fd as i32)
        }))
    }

    fn signal(&self, signal: libc::c_int) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;

        let sent = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.0.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if sent == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    fn exited_within(&self, timeout: std::time::Duration) -> bool {
        use std::os::fd::AsRawFd;

        let mut poll = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll, 1, timeout.as_millis() as libc::c_int) };
        ready > 0
    }
}

#[cfg(target_os = "linux")]
fn end_linux_instance(process: &LinuxProcess) -> bool {
    let limit = std::time::Duration::from_secs(3);
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        match process.signal(signal) {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return true,
            Err(_) => return false,
        }
        if process.exited_within(limit) {
            return true;
        }
    }
    false
}

/// Linux zombies retain their comm name but lose their exe link.
#[cfg(unix)]
fn is_cap_gpui(pid: i32) -> bool {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|path| is_cap_gpui_image(&path))
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;

        let mut buffer = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let length =
            unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
        length > 0
            && buffer
                .split(|byte| *byte == 0)
                .next()
                .is_some_and(|path| is_cap_gpui_image(Path::new(std::ffi::OsStr::from_bytes(path))))
    }
}

fn is_cap_gpui_image(path: &Path) -> bool {
    #[cfg(windows)]
    const IMAGE_NAMES: [&str; 2] = ["Cap.exe", "cap-gpui.exe"];
    #[cfg(not(windows))]
    const IMAGE_NAMES: [&str; 2] = ["Cap", "cap-gpui"];

    let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
        return false;
    };
    #[cfg(target_os = "linux")]
    let name = name.strip_suffix(" (deleted)").unwrap_or(name);
    IMAGE_NAMES
        .iter()
        .any(|image| name.eq_ignore_ascii_case(image))
}

#[cfg(target_os = "macos")]
struct MacInstanceLock {
    file: std::fs::File,
    owner_pid: libc::pid_t,
}

#[cfg(target_os = "macos")]
impl MacInstanceLock {
    fn acquire(path: &Path) -> std::io::Result<Option<Self>> {
        use std::os::{
            fd::AsRawFd,
            unix::fs::{MetadataExt, OpenOptionsExt},
        };

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
        {
            return Err(std::io::Error::other(
                "The Cap GPUI instance lock is not a private file",
            ));
        }
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            return if error.kind() == std::io::ErrorKind::WouldBlock {
                Ok(None)
            } else {
                Err(error)
            };
        }
        let current = path.symlink_metadata()?;
        if !current.is_file() || current.dev() != metadata.dev() || current.ino() != metadata.ino()
        {
            return Err(std::io::Error::other("The Cap GPUI instance lock changed"));
        }
        Ok(Some(Self {
            file,
            owner_pid: unsafe { libc::getpid() },
        }))
    }
}

#[cfg(target_os = "macos")]
impl Drop for MacInstanceLock {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;

        // A fork child must not unlock its parent's shared file description.
        if self.owner_pid == unsafe { libc::getpid() }
            && unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) } != 0
        {
            tracing::warn!(error = %std::io::Error::last_os_error(), "Could not release the Cap GPUI instance lock");
        }
    }
}

#[cfg(target_os = "macos")]
fn read_macos_instance_file(path: &Path) -> std::io::Result<String> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > 128 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Invalid Cap GPUI instance metadata",
        ));
    }
    let mut bytes = Vec::new();
    file.take(129).read_to_end(&mut bytes)?;
    if bytes.len() > 128 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Cap GPUI instance metadata changed",
        ));
    }
    String::from_utf8(bytes).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Invalid Cap GPUI instance metadata encoding",
        )
    })
}

#[cfg(target_os = "macos")]
fn macos_instance_pid(path: &Path) -> std::io::Result<Option<u32>> {
    let raw = match read_macos_instance_file(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(raw
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|pid| *pid > 0 && *pid != std::process::id() as i32 && is_cap_gpui(*pid))
        .map(|pid| pid as u32))
}

#[cfg(target_os = "macos")]
fn acquire_macos_instance(
    path: &Path,
    arguments: impl Iterator<Item = String>,
    activate: impl FnOnce(u32),
) -> std::io::Result<Option<MacInstanceLock>> {
    let lock = MacInstanceLock::acquire(&path.with_extension("lock"))?;
    let mut incumbent = macos_instance_pid(path)?;
    if lock.is_none() {
        for _ in 0..40 {
            if incumbent.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            incumbent = macos_instance_pid(path)?;
        }
    }
    if let Some(pid) = incumbent {
        if let Err(error) = forward_macos_deep_links(path, pid, arguments) {
            tracing::warn!(pid, %error, "Could not forward to Cap GPUI; the existing instance remains unchanged");
        }
        if macos_instance_pid(path)? == Some(pid) {
            activate(pid);
        }
        return Ok(None);
    }
    if lock.is_none() {
        tracing::warn!("Cap GPUI is still starting; the existing instance remains unchanged");
    }
    Ok(lock)
}

#[cfg(target_os = "macos")]
fn publish_macos_pidfile(path: &Path) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};

    let temporary_path = path.with_extension(format!("pid.{}.tmp", crate::store::new_uuid_v4()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary_path)?;
    let result = write!(file, "{}", std::process::id())
        .and_then(|()| std::fs::rename(&temporary_path, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary_path);
    }
    result
}

#[cfg(target_os = "macos")]
fn forward_macos_deep_links(
    path: &Path,
    pid: u32,
    arguments: impl Iterator<Item = String>,
) -> std::io::Result<()> {
    let urls = arguments
        .filter(|argument| is_forwardable_deep_link(argument))
        .take(33)
        .collect::<Vec<_>>();
    if urls.len() > 32 {
        return Err(std::io::Error::other("Too many forwarded Cap deep links"));
    }
    let started = std::time::Instant::now();
    let timeout = std::time::Duration::from_secs(2);
    let endpoint = loop {
        if let Some(endpoint) = read_macos_forwarding_endpoint(&path.with_extension("ipc"), pid)? {
            break endpoint;
        }
        let remaining = forwarding_time_remaining(started, timeout)?;
        std::thread::sleep(remaining.min(std::time::Duration::from_millis(50)));
    };
    for url in urls
        .iter()
        .map(|url| Some(url.as_str()))
        .chain(urls.is_empty().then_some(None))
    {
        if macos_instance_pid(path)? != Some(pid) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "The Cap GPUI instance changed before forwarding",
            ));
        }
        send_macos_forwarded_request(endpoint, url, started, timeout)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn read_macos_forwarding_endpoint(
    path: &Path,
    pid: u32,
) -> std::io::Result<Option<ForwardingEndpoint>> {
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };

    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.len() > 128
        || metadata.nlink() != 1
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Cap GPUI endpoint is not private owner metadata",
        ));
    }
    let mut contents = String::new();
    file.take(129).read_to_string(&mut contents)?;
    if contents.len() > 128 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Cap GPUI endpoint changed",
        ));
    }
    Ok(parse_forwarding_endpoint(&contents).filter(|endpoint| endpoint.pid == pid))
}

#[cfg(target_os = "macos")]
fn forwarding_time_remaining(
    started: std::time::Instant,
    timeout: std::time::Duration,
) -> std::io::Result<std::time::Duration> {
    timeout
        .checked_sub(started.elapsed())
        .filter(|remaining| !remaining.is_zero())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "Cap GPUI forwarding timed out",
            )
        })
}

#[cfg(target_os = "macos")]
fn send_macos_forwarded_request(
    endpoint: ForwardingEndpoint,
    url: Option<&str>,
    started: std::time::Instant,
    timeout: std::time::Duration,
) -> std::io::Result<()> {
    use std::io::{Read, Write};

    let address = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, endpoint.port));
    let mut stream = std::net::TcpStream::connect_timeout(
        &address,
        forwarding_time_remaining(started, timeout)?,
    )?;
    stream.set_nonblocking(true)?;
    let bytes = url.unwrap_or_default().as_bytes();
    let mut payload = Vec::with_capacity(12 + bytes.len());
    payload.extend_from_slice(&endpoint.secret.to_be_bytes());
    payload.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    payload.extend_from_slice(bytes);
    let mut pending = payload.as_slice();
    while !pending.is_empty() {
        let remaining = forwarding_time_remaining(started, timeout)?;
        match stream.write(pending) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "Cap GPUI closed its forwarding connection",
                ));
            }
            Ok(written) => pending = &pending[written..],
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(remaining.min(std::time::Duration::from_millis(5)))
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    if url.is_none() {
        let mut acknowledgment = [0_u8; 1];
        loop {
            let remaining = forwarding_time_remaining(started, timeout)?;
            match stream.read(&mut acknowledgment) {
                Ok(1) if acknowledgment[0] == REOPEN_ACK => break,
                Ok(_) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "Cap GPUI did not acknowledge the reopen request",
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(remaining.min(std::time::Duration::from_millis(5)))
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn acknowledge_reopen(
    writer: &mut impl std::io::Write,
    enqueue: impl FnOnce() -> bool,
) -> std::io::Result<()> {
    if !enqueue() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "Cap GPUI could not queue the reopen request",
        ));
    }
    writer.write_all(&[REOPEN_ACK])
}

#[cfg(target_os = "macos")]
fn activate_macos_instance(pid: u32) {
    use objc2::{class, msg_send, runtime::AnyObject};

    unsafe {
        let instance: *mut AnyObject = msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid as i32];
        if !instance.is_null() {
            let _: bool = msg_send![instance, activateWithOptions: 1_usize << 1];
        }
    }
}

#[cfg(target_os = "linux")]
const LINUX_REOPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[cfg(target_os = "linux")]
const LINUX_REOPEN_ACK: u8 = 1;

#[cfg(target_os = "linux")]
const LINUX_REOPEN_BUSY: u8 = 2;

#[cfg(target_os = "linux")]
const LINUX_REOPEN_BACKLOG_BUSY: u8 = 3;

#[cfg(target_os = "linux")]
const MAX_LINUX_REOPEN_ACTIONS: usize = 32;

#[cfg(target_os = "linux")]
type LinuxReopenActions = Vec<crate::deeplink::UrlAction>;

#[cfg(target_os = "linux")]
#[derive(Debug, Default, PartialEq)]
struct LinuxReopenBatch {
    actions: LinuxReopenActions,
    token: Option<String>,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Default, PartialEq)]
struct LinuxReopenRequest {
    actions: LinuxReopenActions,
    /// Sign-in links, for the sign-in in progress ([`crate::auth`]).
    sign_in: Vec<String>,
    /// The launcher's activation token (`CAPACTV1` frames).
    token: Option<String>,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct LinuxInstanceIdentity {
    pid: u32,
    started: u64,
    boot: [u8; 36],
}

#[cfg(target_os = "linux")]
fn linux_instance_identity(pid: u32) -> std::io::Result<LinuxInstanceIdentity> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let fields = stat
        .rsplit_once(") ")
        .map(|(_, fields)| fields.split_whitespace().collect::<Vec<_>>())
        .ok_or_else(|| std::io::Error::other("Invalid instance process identity"))?;
    if fields
        .first()
        .is_none_or(|state| matches!(*state, "Z" | "X"))
    {
        return Err(std::io::Error::other("The instance is no longer running"));
    }
    let started = fields
        .get(19)
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| std::io::Error::other("Invalid instance start identity"))?;
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let boot = boot
        .trim()
        .as_bytes()
        .try_into()
        .map_err(|_| std::io::Error::other("Invalid boot identity"))?;
    Ok(LinuxInstanceIdentity { pid, started, boot })
}

#[cfg(target_os = "linux")]
fn linux_reopen_address(
    path: &Path,
    owner: LinuxInstanceIdentity,
) -> std::io::Result<std::os::unix::net::SocketAddr> {
    use std::{
        hash::{Hash, Hasher},
        os::linux::net::SocketAddrExt,
    };
    let directory = path
        .parent()
        .ok_or_else(|| std::io::Error::other("The instance directory is missing"))?
        .canonicalize()?;
    // Only what every launch of this user's Cap sees alike. A terminal and
    // GNOME's app grid pass different session variables (DISPLAY,
    // XDG_SESSION_ID), and hashing those sent a relaunch to a socket nobody
    // listened on. The owner's pid, start time and boot id already make the
    // name unique, and the peer credentials check keeps it to this user.
    let mut scope = std::collections::hash_map::DefaultHasher::new();
    directory.hash(&mut scope);
    owner.hash(&mut scope);
    std::os::unix::net::SocketAddr::from_abstract_name(format!(
        "cap-gpui-reopen-{:016x}",
        scope.finish()
    ))
}

#[cfg(target_os = "linux")]
fn linux_reopen_payload(owner: LinuxInstanceIdentity) -> [u8; 56] {
    let mut bytes = [0; 56];
    bytes[..8].copy_from_slice(b"CAPREOP1");
    bytes[8..12].copy_from_slice(&owner.pid.to_be_bytes());
    bytes[12..20].copy_from_slice(&owner.started.to_be_bytes());
    bytes[20..].copy_from_slice(&owner.boot);
    bytes
}

#[cfg(target_os = "linux")]
fn write_linux_reopen_actions(
    writer: &mut impl std::io::Write,
    owner: LinuxInstanceIdentity,
    actions: &[u8],
) -> std::io::Result<()> {
    if actions.len() > MAX_FORWARDED_DEEP_LINK_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Too many forwarded Cap action bytes",
        ));
    }
    let mut header = linux_reopen_payload(owner);
    if !actions.is_empty() {
        header[..8].copy_from_slice(b"CAPREOP2");
    }
    writer.write_all(&header)?;
    if !actions.is_empty() {
        writer.write_all(&(actions.len() as u32).to_be_bytes())?;
        writer.write_all(actions)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn parse_linux_reopen_action(raw: &str) -> std::io::Result<crate::deeplink::UrlAction> {
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Invalid forwarded Cap action URL",
        )
    };
    if raw.len() > MAX_FORWARDED_DEEP_LINK_BYTES {
        return Err(invalid());
    }
    if let Some(path) = crate::deeplink::image_file_url(raw) {
        return Ok(crate::deeplink::UrlAction::OpenImage(path));
    }
    if !(raw.starts_with("cap-desktop://") || raw.starts_with("cap://")) {
        return Err(invalid());
    }
    crate::deeplink::parse_raw_url(raw).map_err(|_| invalid())
}

/// A sign-in link the browser opens, which a relaunch hands to the running
/// instance's sign-in as the URL event does on macOS. The sign-in checks the
/// rest and drops anything it did not ask for.
#[cfg(target_os = "linux")]
fn linux_reopen_sign_in_link(raw: &str) -> bool {
    raw.len() <= MAX_FORWARDED_DEEP_LINK_BYTES
        && (raw.starts_with("cap-desktop://") || raw.starts_with("cap://"))
        && reqwest::Url::parse(raw).is_ok_and(|url| {
            matches!(
                crate::deeplink::parse_url(&url),
                Err(crate::deeplink::ActionParseFromUrlError::NotAction)
            ) && url
                .query_pairs()
                .any(|(key, _)| key == "api_key" || key == "token")
        })
}

#[cfg(target_os = "linux")]
fn linux_reopen_action_payload(
    arguments: impl IntoIterator<Item = String>,
) -> std::io::Result<Vec<u8>> {
    let mut payload = Vec::new();
    for (count, argument) in arguments
        .into_iter()
        .filter(|argument| {
            parse_linux_reopen_action(argument).is_ok() || linux_reopen_sign_in_link(argument)
        })
        .enumerate()
    {
        if count == MAX_LINUX_REOPEN_ACTIONS
            || argument.len() > MAX_FORWARDED_DEEP_LINK_BYTES.saturating_sub(payload.len() + 4)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Too many forwarded Cap actions",
            ));
        }
        payload.extend_from_slice(&(argument.len() as u32).to_be_bytes());
        payload.extend_from_slice(argument.as_bytes());
    }
    Ok(payload)
}

#[cfg(target_os = "linux")]
fn read_linux_reopen_actions(
    reader: &mut impl std::io::Read,
    owner: LinuxInstanceIdentity,
) -> std::io::Result<LinuxReopenActions> {
    read_linux_reopen_request(reader, owner).map(|request| request.actions)
}

/// The longest activation token a relaunch forwards. Compositors issue short
/// opaque strings; anything this long is not one.
#[cfg(target_os = "linux")]
const MAX_ACTIVATION_TOKEN_BYTES: usize = 4096;

#[cfg(target_os = "linux")]
fn valid_activation_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_ACTIVATION_TOKEN_BYTES
        && token.chars().all(|c| c.is_ascii_graphic())
}

/// The relaunch's activation token, from the launcher that started it
/// (`XDG_ACTIVATION_TOKEN` on Wayland). Focus stealing prevention lets the
/// running instance raise its window with it.
#[cfg(target_os = "linux")]
fn launch_activation_token() -> Option<String> {
    std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .filter(|token| valid_activation_token(token))
}

/// A forwarded relaunch: its actions, its sign-in links and the activation
/// token it came with (`CAPACTV1` frames, which carry the token ahead of the
/// actions).
#[cfg(target_os = "linux")]
fn read_linux_reopen_request(
    reader: &mut impl std::io::Read,
    owner: LinuxInstanceIdentity,
) -> std::io::Result<LinuxReopenRequest> {
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Invalid forwarded Cap action payload",
        )
    };
    let mut request = [0; 56];
    reader.read_exact(&mut request)?;
    let mut header = linux_reopen_payload(owner);
    if request == header {
        return Ok(LinuxReopenRequest::default());
    }
    let mut activation = header;
    activation[..8].copy_from_slice(b"CAPACTV1");
    let mut token = None;
    if request == activation {
        let mut size = [0; 4];
        reader.read_exact(&mut size)?;
        let size = u32::from_be_bytes(size) as usize;
        if size > MAX_ACTIVATION_TOKEN_BYTES {
            return Err(invalid());
        }
        let mut raw = vec![0; size];
        reader.read_exact(&mut raw)?;
        let raw = String::from_utf8(raw).map_err(|_| invalid())?;
        if !valid_activation_token(&raw) {
            return Err(invalid());
        }
        token = Some(raw);
        request = header;
        request[..8].copy_from_slice(b"CAPREOP2");
    }
    header[..8].copy_from_slice(b"CAPREOP2");
    if request != header {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "The activation request belongs to another instance",
        ));
    }
    let mut size = [0; 4];
    reader.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    if size > MAX_FORWARDED_DEEP_LINK_BYTES {
        return Err(invalid());
    }
    let mut payload = vec![0; size];
    reader.read_exact(&mut payload)?;
    let mut remaining = payload.as_slice();
    let mut forwarded = LinuxReopenRequest {
        token,
        ..LinuxReopenRequest::default()
    };
    while !remaining.is_empty() {
        if forwarded.actions.len() + forwarded.sign_in.len() == MAX_LINUX_REOPEN_ACTIONS {
            return Err(invalid());
        }
        let (size, rest) = remaining.split_first_chunk::<4>().ok_or_else(invalid)?;
        let (raw, rest) = rest
            .split_at_checked(u32::from_be_bytes(*size) as usize)
            .ok_or_else(invalid)?;
        let raw = std::str::from_utf8(raw).map_err(|_| invalid())?;
        match parse_linux_reopen_action(raw) {
            Ok(action) => forwarded.actions.push(action),
            Err(_) if linux_reopen_sign_in_link(raw) => forwarded.sign_in.push(raw.to_owned()),
            Err(error) => return Err(error),
        }
        remaining = rest;
    }
    Ok(forwarded)
}

/// Writes a relaunch for the running instance, with the activation token
/// when there is one.
#[cfg(target_os = "linux")]
fn write_linux_reopen_request(
    writer: &mut impl std::io::Write,
    owner: LinuxInstanceIdentity,
    actions: &[u8],
    token: Option<&str>,
) -> std::io::Result<()> {
    let Some(token) = token.filter(|token| valid_activation_token(token)) else {
        return write_linux_reopen_actions(writer, owner, actions);
    };
    if actions.len() > MAX_FORWARDED_DEEP_LINK_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Too many forwarded Cap action bytes",
        ));
    }
    let mut header = linux_reopen_payload(owner);
    header[..8].copy_from_slice(b"CAPACTV1");
    writer.write_all(&header)?;
    writer.write_all(&(token.len() as u32).to_be_bytes())?;
    writer.write_all(token.as_bytes())?;
    writer.write_all(&(actions.len() as u32).to_be_bytes())?;
    writer.write_all(actions)
}

#[cfg(target_os = "linux")]
fn linux_peer(stream: &std::os::unix::net::UnixStream) -> std::io::Result<libc::ucred> {
    use std::os::fd::AsRawFd;
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::addr_of_mut!(credentials).cast(),
            std::ptr::addr_of_mut!(length),
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if length as usize != std::mem::size_of::<libc::ucred>()
        || credentials.uid != unsafe { libc::geteuid() }
        || credentials.pid <= 0
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "The activation peer is not in this user session",
        ));
    }
    Ok(credentials)
}

#[cfg(target_os = "linux")]
fn linux_reopen_channel() -> &'static (
    flume::Sender<LinuxReopenBatch>,
    flume::Receiver<LinuxReopenBatch>,
) {
    static CHANNEL: std::sync::OnceLock<(
        flume::Sender<LinuxReopenBatch>,
        flume::Receiver<LinuxReopenBatch>,
    )> = std::sync::OnceLock::new();
    CHANNEL.get_or_init(|| flume::bounded(1))
}

#[cfg(target_os = "linux")]
fn linux_reopen_peer_closed(stream: &std::os::unix::net::UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut byte = 0_u8;
    let received = unsafe {
        libc::recv(
            stream.as_raw_fd(),
            (&mut byte as *mut u8).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    received == 0
}

#[cfg(target_os = "linux")]
fn receive_linux_reopen(
    stream: &mut std::os::unix::net::UnixStream,
    owner: LinuxInstanceIdentity,
    requests: &flume::Sender<LinuxReopenBatch>,
    sign_in: impl Fn(&str),
) -> std::io::Result<()> {
    use std::io::Write;
    stream.set_read_timeout(Some(std::time::Duration::from_millis(250)))?;
    stream.set_write_timeout(Some(std::time::Duration::from_millis(250)))?;
    linux_peer(stream)?;
    let LinuxReopenRequest {
        actions,
        sign_in: links,
        token,
    } = read_linux_reopen_request(stream, owner)?;
    if linux_reopen_peer_closed(stream) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "The activation client closed before the request was handled",
        ));
    }
    // Before the actions are queued: a relaunch that is not acknowledged is
    // resent without its sign-in links, so they are never handed over twice.
    if !links.is_empty() {
        tracing::info!(
            count = links.len(),
            "passing forwarded sign-in links to the sign-in in progress"
        );
        for link in &links {
            sign_in(link);
        }
    }
    match requests.try_send(LinuxReopenBatch { actions, token }) {
        Ok(()) => {}
        Err(flume::TrySendError::Full(batch))
            if batch.actions.is_empty() && batch.token.is_none() =>
        {
            tracing::info!("coalescing a duplicate reopen request");
        }
        Err(flume::TrySendError::Full(batch)) => {
            match requests.send_timeout(batch, std::time::Duration::from_millis(250)) {
                Ok(()) => {}
                Err(flume::SendTimeoutError::Timeout(_)) => {
                    let _ = stream.write_all(&[LINUX_REOPEN_BUSY]);
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "The activation queue is busy",
                    ));
                }
                Err(flume::SendTimeoutError::Disconnected(_)) => {
                    return Err(std::io::Error::other("The activation handler has closed"));
                }
            }
        }
        Err(flume::TrySendError::Disconnected(_)) => {
            return Err(std::io::Error::other("The activation handler has closed"));
        }
    }
    stream.write_all(&[LINUX_REOPEN_ACK])
}

#[cfg(target_os = "linux")]
fn start_linux_reopen(path: &Path) -> std::io::Result<()> {
    let owner = linux_instance_identity(std::process::id())?;
    let address = linux_reopen_address(path, owner)?;
    let listener = std::os::unix::net::UnixListener::bind_addr(&address)?;
    let requests = linux_reopen_channel().0.clone();
    let (connections, incoming) = flume::bounded::<std::os::unix::net::UnixStream>(0);
    for index in 0..4 {
        let incoming = incoming.clone();
        let requests = requests.clone();
        std::thread::Builder::new()
            .name(format!("cap-gpui-activation-{index}"))
            .spawn(move || {
                while let Ok(mut stream) = incoming.recv() {
                    if let Err(error) = receive_linux_reopen(
                        &mut stream,
                        owner,
                        &requests,
                        crate::auth::submit_deep_link,
                    ) {
                        tracing::warn!(%error, "Rejected a Cap GPUI activation request");
                    }
                }
            })?;
    }
    drop(incoming);
    std::thread::Builder::new()
        .name("cap-gpui-activation".into())
        .spawn(move || {
            use std::io::{Read, Write};
            for connection in listener.incoming() {
                let mut stream = match connection {
                    Ok(stream) => stream,
                    Err(error) => {
                        tracing::warn!(%error, "Could not accept a Cap GPUI activation request");
                        continue;
                    }
                };
                if let Err(error) = linux_peer(&stream) {
                    tracing::warn!(%error, "Rejected a Cap GPUI activation peer");
                    continue;
                }
                match connections.try_send(stream) {
                    Ok(()) => {}
                    Err(flume::TrySendError::Full(mut stream)) => {
                        let _ =
                            stream.set_write_timeout(Some(std::time::Duration::from_millis(250)));
                        let _ = stream.write_all(&[LINUX_REOPEN_BACKLOG_BUSY]);
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(250)));
                        let mut drain = [0_u8; 4096];
                        while let Ok(read) = stream.read(&mut drain) {
                            if read == 0 {
                                break;
                            }
                        }
                        tracing::warn!("Rejected a Cap GPUI activation request: handlers are busy");
                    }
                    Err(flume::TrySendError::Disconnected(_)) => return,
                }
            }
        })?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn send_linux_reopen(
    address: std::os::unix::net::SocketAddr,
    owner: LinuxInstanceIdentity,
    actions: &[u8],
) -> std::io::Result<()> {
    send_linux_reopen_with_token(address, owner, actions, actions, None)
}

#[cfg(target_os = "linux")]
fn send_linux_reopen_with_token(
    address: std::os::unix::net::SocketAddr,
    owner: LinuxInstanceIdentity,
    payload: &[u8],
    retry_payload: &[u8],
    token: Option<&str>,
) -> std::io::Result<()> {
    use std::io::Read;
    let started = std::time::Instant::now();
    let mut sending = payload;
    let mut busy = false;
    loop {
        let mut stream = loop {
            if linux_instance_identity(owner.pid)? != owner {
                return Err(std::io::Error::other("The activation owner changed"));
            }
            match std::os::unix::net::UnixStream::connect_addr(&address) {
                Ok(stream) => break stream,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                    ) && started.elapsed() < std::time::Duration::from_secs(1) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(error),
            }
        };
        stream.set_read_timeout(Some(std::time::Duration::from_millis(800)))?;
        stream.set_write_timeout(Some(std::time::Duration::from_millis(500)))?;
        if linux_peer(&stream)?.pid as u32 != owner.pid {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "The activation socket belongs to another process",
            ));
        }
        write_linux_reopen_request(&mut stream, owner, sending, token)?;
        let mut reply = [0];
        if let Err(error) = stream.read_exact(&mut reply) {
            let unanswered = matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            );
            if unanswered && busy {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "The activation queue is busy",
                ));
            }
            if unanswered {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "The activation owner did not answer",
                ));
            }
            return Err(error);
        }
        if reply == [LINUX_REOPEN_BUSY] || reply == [LINUX_REOPEN_BACKLOG_BUSY] {
            busy = true;
            if started.elapsed() < std::time::Duration::from_millis(900) {
                if reply == [LINUX_REOPEN_BUSY] {
                    sending = retry_payload;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
                continue;
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "The activation queue is busy",
            ));
        }
        if reply != [LINUX_REOPEN_ACK] || linux_instance_identity(owner.pid)? != owner {
            return Err(std::io::Error::other(
                "The activation owner did not acknowledge the request",
            ));
        }
        return Ok(());
    }
}

/// Whether the running Cap hung up without acknowledging: how an instance from
/// before activation tokens rejects their frame, and how a current one fails
/// before it queues anything. A timeout may come after the actions were
/// queued, so resending then could run them twice.
#[cfg(target_os = "linux")]
fn closed_without_queueing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::BrokenPipe
    )
}

/// Sends a relaunch to the running instance. An instance from before
/// activation tokens hangs up on a frame that carries one, and one from before
/// sign-in forwarding on a sign-in link; neither has queued anything then, so
/// each is sent again without it.
#[cfg(target_os = "linux")]
fn send_linux_relaunch(
    address: std::os::unix::net::SocketAddr,
    owner: LinuxInstanceIdentity,
    forwarded: &[u8],
    actions: &[u8],
    token: Option<&str>,
) -> std::io::Result<()> {
    let deliver = |payload: &[u8]| match send_linux_reopen_with_token(
        address.clone(),
        owner,
        payload,
        actions,
        token,
    ) {
        Err(error) if token.is_some() && closed_without_queueing(&error) => {
            tracing::info!(%error, "the running Cap refused the activation token; reopening without it");
            send_linux_reopen(address.clone(), owner, payload)
        }
        result => result,
    };
    match deliver(forwarded) {
        Err(error) if forwarded != actions && closed_without_queueing(&error) => {
            tracing::info!(%error, "the running Cap refused the sign-in link; reopening without it");
            deliver(actions)
        }
        result => result,
    }
}

#[cfg(target_os = "linux")]
fn forward_linux_reopen(path: &Path, pid: u32) -> std::io::Result<()> {
    let arguments = std::env::args()
        .skip(1)
        .map(crate::deeplink::launch_argument)
        .collect::<Vec<_>>();
    let forwarded = linux_reopen_action_payload(arguments.iter().cloned())?;
    let actions = linux_reopen_action_payload(
        arguments
            .into_iter()
            .filter(|argument| !linux_reopen_sign_in_link(argument)),
    )?;
    if forwarded != actions {
        tracing::info!("forwarding a sign-in link to the running Cap");
    }
    let owner = linux_instance_identity(pid)?;
    let address = linux_reopen_address(path, owner)?;
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("cap-gpui-reopen-request".into())
        .spawn(move || {
            let token = launch_activation_token();
            if token.is_some() {
                tracing::info!("forwarding the launcher's activation token");
            }
            let result =
                send_linux_relaunch(address, owner, &forwarded, &actions, token.as_deref());
            let _ = send.send(result);
        })?;
    receive.recv_timeout(LINUX_REOPEN_TIMEOUT).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "The activation request timed out",
        )
    })?
}

#[cfg(target_os = "linux")]
fn linux_reopen_allowed(
    phase: crate::session::Phase,
    mode: Option<crate::recording::RecordingMode>,
    cleanup_safe: bool,
) -> bool {
    cleanup_safe
        && (phase == crate::session::Phase::Idle
            || (matches!(phase, crate::session::Phase::Recording { .. })
                && mode == Some(crate::recording::RecordingMode::Studio)))
}

/// A hidden main window maps again a moment after it is shown, and an
/// activation sent before then has no window to raise; the compositor drops
/// repeats once the token is used.
#[cfg(target_os = "linux")]
fn raise_shown_window_with_token(token: String, cx: &mut gpui::App) {
    let windows = cx.global::<crate::app_windows::AppWindows>();
    // The reopen brings onboarding forward in place of the main window, which
    // stays hidden (and unmapped) until onboarding is done.
    let target: gpui::AnyWindowHandle = match windows.onboarding {
        Some(onboarding) => onboarding.into(),
        None => windows.main.into(),
    };
    crate::app_windows::raise_window_with_token(target, token, cx);
}

#[cfg(target_os = "linux")]
pub fn init_linux_reopen(cx: &mut gpui::App) {
    let requests = linux_reopen_channel().1.clone();
    cx.spawn(async move |cx| {
        while let Ok(batch) = requests.recv_async().await {
            cx.update(|cx| {
                let LinuxReopenBatch { actions, token } = batch;
                if !actions.is_empty() {
                    for action in actions {
                        crate::deeplink::submit_url_action_with_token(action, token.clone());
                    }
                    return;
                }
                let session = crate::session::RecordingSession::global(cx);
                let current = session.read(cx);
                if linux_reopen_allowed(current.phase, current.mode(), current.instant_cleanup_safe()) {
                    crate::app_windows::show_main_window(cx);
                    if let Some(token) = token {
                        tracing::info!("raising the reopened window with the relaunch's activation token");
                        raise_shown_window_with_token(token, cx);
                    }
                } else {
                    tracing::info!("Cap controls remain hidden while recording is changing state or cannot pause");
                }
            });
        }
    })
    .detach();
}

/// Held until this launch has published its pidfile and endpoint, so the next
/// launch finds them instead of a stale pid.
#[cfg(windows)]
fn acquire_windows_instance(path: &Path) -> WindowsLaunchLock {
    use std::hash::{Hash, Hasher};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
    };

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    let profile = format!("{:016x}", hasher.finish());
    let launch_lock = match lock_windows_launch(&format!("Local\\CapGpuiLaunch-{profile}")) {
        Ok(lock) => lock,
        Err(error) => {
            crate::startup::fail(format!("Could not acquire the Cap instance lock: {error}"))
        }
    };
    let name = format!("Local\\CapGpui-{profile}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();

    let mut confirmed = None;
    let mut ended = None;
    let mutex = loop {
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        let last_error = unsafe { GetLastError() };
        if mutex.is_null() {
            crate::startup::fail(format!(
                "Could not create the Cap instance mutex (Windows error {last_error})."
            ));
        }
        if last_error != ERROR_ALREADY_EXISTS {
            break mutex;
        }

        let handed_off = hand_off_to_windows_instance(path);
        let _ = unsafe { CloseHandle(mutex) };
        let pid = match handed_off {
            Ok(()) => crate::startup::exit(0),
            Err(Some(pid)) => pid,
            Err(None) => crate::startup::fail(
                "Another copy of Cap is running but could not be reached. End Cap in Task Manager, then open it again.",
            ),
        };
        match takeover_step(pid, confirmed, ended) {
            TakeoverStep::Ask => {
                tracing::warn!(pid, "the running Cap GPUI is not responding");
                if !crate::startup::confirm_quit_unresponsive() {
                    crate::startup::exit(0);
                }
                confirmed = Some(pid);
            }
            TakeoverStep::End => {
                match end_windows_process(pid) {
                    Ok(()) => tracing::info!(pid, "ended the unresponsive Cap GPUI"),
                    Err(error) => {
                        tracing::warn!(pid, %error, "could not end the unresponsive Cap GPUI")
                    }
                }
                ended = Some(pid);
            }
            TakeoverStep::GiveUp => crate::startup::fail(format!(
                "The copy of Cap that isn't responding (process {pid}) could not be quit. Restart your computer, then open Cap again."
            )),
        }
    };

    if INSTANCE_MUTEX.set(mutex as usize).is_err() {
        let _ = unsafe { CloseHandle(mutex) };
        crate::startup::fail("The Cap instance mutex was initialized twice.");
    }

    if let Err(error) = start_deep_link_forwarding(path) {
        crate::startup::fail(format!("Could not start Cap deep-link forwarding: {error}"));
    }
    launch_lock
}

/// Launches of one profile take turns through this lock, and only the holder
/// opens the instance mutex. A launch still checking on a frozen copy would
/// otherwise keep that mutex alive after another launch ended the copy, so
/// both would find it taken with nobody behind it and stop. A launch that
/// dies while holding the lock leaves it abandoned, which counts as free.
#[cfg(windows)]
struct WindowsLaunchLock(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for WindowsLaunchLock {
    fn drop(&mut self) {
        use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::ReleaseMutex};

        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn lock_windows_launch(name: &str) -> std::io::Result<WindowsLaunchLock> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0},
        System::Threading::{CreateMutexW, INFINITE, WaitForSingleObject},
    };

    let name = name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if mutex.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    match unsafe { WaitForSingleObject(mutex, INFINITE) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(WindowsLaunchLock(mutex)),
        _ => {
            let error = std::io::Error::last_os_error();
            let _ = unsafe { CloseHandle(mutex) };
            Err(error)
        }
    }
}

#[cfg(any(windows, target_os = "linux", test))]
#[derive(Debug, PartialEq, Eq)]
enum TakeoverStep {
    Ask,
    End,
    GiveUp,
}

/// Every pass re-takes the lock and repeats the hand-off, so a copy that
/// recovered or exited while the prompt was open is never ended, and only the
/// exact process the user confirmed is.
#[cfg(any(windows, target_os = "linux", test))]
fn takeover_step(pid: u32, confirmed: Option<u32>, ended: Option<u32>) -> TakeoverStep {
    if ended == Some(pid) {
        TakeoverStep::GiveUp
    } else if confirmed == Some(pid) {
        TakeoverStep::End
    } else {
        TakeoverStep::Ask
    }
}

/// How long a window may go without handling messages before it counts as
/// frozen: the same five seconds after which Windows itself marks a window
/// "Not Responding".
#[cfg(windows)]
const WINDOW_RESPONSE_TIMEOUT_MS: u32 = 5000;

/// `Err` carries the running instance's pid when one was identified. A
/// failed reopen means the instance's listener thread is stuck; activating
/// its window then showed nothing and the new launch exited without a trace.
/// The listener acknowledges from its own thread, so an acknowledged reopen
/// still needs a window that answers messages: a frozen main thread would
/// otherwise swallow the request just as silently. A Cap whose window answers
/// (including a build without the reopen endpoint) is activated as before.
#[cfg(windows)]
fn hand_off_to_windows_instance(path: &Path) -> Result<(), Option<u32>> {
    let mut identified = None;
    for _ in 0..40 {
        identified = windows_instance_pid(path);
        if identified.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let Some(pid) = identified else {
        return Err(None);
    };
    tracing::info!(pid, "Cap GPUI is already running; bringing it forward");
    if forward_windows_deep_links(path, pid) {
        activate_windows_instance(pid);
        return Ok(());
    }
    let reopened = reopen_windows_instance(path, pid)
        .inspect_err(|error| tracing::warn!(%error, "could not reopen the running Cap GPUI"))
        .is_ok();
    match windows_instance_window(pid) {
        Some(window) if windows_window_responds(window) => {
            if !reopened {
                activate_windows_window(window);
            }
            Ok(())
        }
        Some(_) => Err(Some(pid)),
        None if reopened => Ok(()),
        None => Err(Some(pid)),
    }
}

#[cfg(windows)]
fn windows_window_responds(window: windows_sys::Win32::Foundation::HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL,
    };

    let mut result = 0;
    unsafe {
        SendMessageTimeoutW(
            window,
            WM_NULL,
            0,
            0,
            SMTO_ABORTIFHUNG,
            WINDOW_RESPONSE_TIMEOUT_MS,
            &mut result,
        ) != 0
    }
}

#[cfg(windows)]
fn end_windows_process(pid: u32) -> std::io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
            WaitForSingleObject,
        },
    };

    let process = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid) };
    if process.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    if !windows_process_is_cap(pid) {
        let _ = unsafe { CloseHandle(process) };
        return Ok(());
    }
    let result = if unsafe { TerminateProcess(process, 1) } == 0 {
        Err(std::io::Error::last_os_error())
    } else if unsafe { WaitForSingleObject(process, 5000) } != WAIT_OBJECT_0 {
        Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "the process did not exit after being ended",
        ))
    } else {
        Ok(())
    };
    let _ = unsafe { CloseHandle(process) };
    result
}

#[cfg(any(windows, target_os = "macos"))]
fn start_deep_link_forwarding(path: &Path) -> std::io::Result<()> {
    use std::hash::BuildHasher;

    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let endpoint = ForwardingEndpoint {
        pid: std::process::id(),
        port: listener.local_addr()?.port(),
        secret: std::collections::hash_map::RandomState::new()
            .hash_one((std::process::id(), listener.local_addr()?.port())),
    };
    let endpoint_path = path.with_extension("ipc");
    let temporary_path =
        path.with_extension(format!("ipc.{}.{:016x}.tmp", endpoint.pid, endpoint.secret));

    if let Some(parent) = endpoint_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    write_forwarding_endpoint(&temporary_path, endpoint)?;
    if let Err(error) = publish_forwarding_endpoint(&temporary_path, &endpoint_path) {
        let _ = std::fs::remove_file(&temporary_path);
        return Err(error);
    }

    std::thread::Builder::new()
        .name("cap-gpui-deep-link".into())
        .spawn(move || {
            for connection in listener.incoming() {
                match connection {
                    Ok(mut stream) => {
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        match read_forwarded_request(&mut stream, endpoint.secret) {
                            Ok(ForwardedRequest::DeepLink(url)) => crate::deeplink::submit_deep_link(&url),
                            Ok(ForwardedRequest::Reopen) => {
                                let result = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)))
                                    .and_then(|()| acknowledge_reopen(&mut stream, crate::deeplink::submit_reopen));
                                if let Err(error) = result {
                                    tracing::warn!(%error, "could not acknowledge the Cap GPUI reopen request");
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, "rejected a forwarded Cap deep link");
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not accept a forwarded Cap deep link");
                    }
                }
            }
        })?;

    Ok(())
}

#[cfg(any(windows, target_os = "macos", test))]
fn write_forwarding_endpoint(path: &Path, endpoint: ForwardingEndpoint) -> std::io::Result<()> {
    use std::io::Write;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let mut file = options.open(path)?;
    write!(
        file,
        "{}:{}:{:016x}",
        endpoint.pid, endpoint.port, endpoint.secret
    )
}

#[cfg(all(unix, target_os = "macos"))]
fn publish_forwarding_endpoint(temporary_path: &Path, endpoint_path: &Path) -> std::io::Result<()> {
    std::fs::rename(temporary_path, endpoint_path)
}

#[cfg(windows)]
fn publish_forwarding_endpoint(temporary_path: &Path, endpoint_path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(endpoint_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    std::fs::rename(temporary_path, endpoint_path)
}

#[cfg(windows)]
fn forward_windows_deep_links(path: &Path, pid: u32) -> bool {
    use std::io::Write;

    let urls = std::env::args()
        .skip(1)
        .map(crate::deeplink::launch_argument)
        .filter(|argument| is_forwardable_deep_link(argument))
        .collect::<Vec<_>>();
    if urls.is_empty() {
        return false;
    }

    let Some(endpoint) = windows_forwarding_endpoint(path, pid) else {
        tracing::warn!("could not find the running Cap GPUI deep-link endpoint");
        return true;
    };

    for url in urls {
        let result = std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, endpoint.port))
            .and_then(|mut stream| {
                stream.set_write_timeout(Some(std::time::Duration::from_secs(2)))?;
                stream.write_all(&endpoint.secret.to_be_bytes())?;
                stream.write_all(&(url.len() as u32).to_be_bytes())?;
                stream.write_all(url.as_bytes())
            });
        if let Err(error) = result {
            tracing::warn!(%error, "could not forward a Cap deep link to the running instance");
        }
    }
    true
}

#[cfg(windows)]
fn windows_forwarding_endpoint(path: &Path, pid: u32) -> Option<ForwardingEndpoint> {
    let endpoint_path = path.with_extension("ipc");
    (0..40).find_map(|attempt| {
        let endpoint = std::fs::read_to_string(&endpoint_path)
            .ok()
            .and_then(|contents| parse_forwarding_endpoint(&contents))
            .filter(|endpoint| endpoint.pid == pid);
        if endpoint.is_none() && attempt < 39 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        endpoint
    })
}

#[cfg(windows)]
fn reopen_windows_instance(path: &Path, pid: u32) -> std::io::Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    let endpoint = windows_forwarding_endpoint(path, pid).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "the running Cap GPUI has no forwarding endpoint",
        )
    })?;
    unsafe { AllowSetForegroundWindow(pid) };
    send_windows_reopen(endpoint)
}

#[cfg(windows)]
fn send_windows_reopen(endpoint: ForwardingEndpoint) -> std::io::Result<()> {
    use std::io::{Read, Write};

    let timeout = std::time::Duration::from_secs(2);
    let mut stream = std::net::TcpStream::connect_timeout(
        &(std::net::Ipv4Addr::LOCALHOST, endpoint.port).into(),
        timeout,
    )?;
    stream.set_write_timeout(Some(timeout))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.write_all(&endpoint.secret.to_be_bytes())?;
    stream.write_all(&0_u32.to_be_bytes())?;
    let mut acknowledgment = [0_u8; 1];
    stream.read_exact(&mut acknowledgment)?;
    if acknowledgment[0] != REOPEN_ACK {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Cap GPUI did not acknowledge the reopen request",
        ));
    }
    Ok(())
}

#[cfg(any(windows, target_os = "macos", test))]
fn parse_forwarding_endpoint(contents: &str) -> Option<ForwardingEndpoint> {
    let mut parts = contents.trim().split(':');
    let pid = parts.next()?.parse().ok()?;
    let port = parts.next()?.parse().ok()?;
    let secret = u64::from_str_radix(parts.next()?, 16).ok()?;
    (pid != 0 && port != 0 && parts.next().is_none()).then_some(ForwardingEndpoint {
        pid,
        port,
        secret,
    })
}

#[cfg(any(windows, target_os = "macos", test))]
fn is_forwardable_deep_link(url: &str) -> bool {
    !url.is_empty()
        && url.len() <= MAX_FORWARDED_DEEP_LINK_BYTES
        && (reqwest::Url::parse(url)
            .is_ok_and(|parsed| matches!(parsed.scheme(), "cap-desktop" | "cap"))
            || crate::deeplink::image_file_url(url).is_some())
}

#[cfg(any(windows, target_os = "macos", test))]
fn read_forwarded_request(
    reader: &mut impl std::io::Read,
    expected_secret: u64,
) -> std::io::Result<ForwardedRequest> {
    let mut secret = [0_u8; 8];
    reader.read_exact(&mut secret)?;
    if u64::from_be_bytes(secret) != expected_secret {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "incorrect forwarding secret",
        ));
    }

    let mut size = [0_u8; 4];
    reader.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    #[cfg(any(windows, target_os = "macos"))]
    if size == 0 {
        return Ok(ForwardedRequest::Reopen);
    }
    if size == 0 || size > MAX_FORWARDED_DEEP_LINK_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid forwarded deep-link size",
        ));
    }

    let mut bytes = vec![0_u8; size];
    reader.read_exact(&mut bytes)?;
    let url = String::from_utf8(bytes).map_err(|error| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, error.utf8_error())
    })?;
    if !is_forwardable_deep_link(&url) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid forwarded deep-link scheme",
        ));
    }

    Ok(ForwardedRequest::DeepLink(url))
}

/// The pidfile, else the pid in the deep-link endpoint beside it: both live in
/// this profile's app-data folder, the one the instance mutex is named after,
/// so neither can name a Cap running for another profile.
#[cfg(windows)]
fn windows_instance_pid(path: &Path) -> Option<u32> {
    let from_pidfile = std::fs::read_to_string(path)
        .ok()
        .and_then(|contents| contents.trim().parse().ok());
    let from_endpoint = || {
        std::fs::read_to_string(path.with_extension("ipc"))
            .ok()
            .and_then(|contents| parse_forwarding_endpoint(&contents))
            .map(|endpoint| endpoint.pid)
    };
    from_pidfile
        .filter(|pid| windows_process_is_cap(*pid))
        .or_else(|| from_endpoint().filter(|pid| windows_process_is_cap(*pid)))
}

#[cfg(windows)]
fn windows_process_is_cap(pid: u32) -> bool {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
    };

    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return false;
    }

    let mut image = [0_u16; 1024];
    let mut len = image.len() as u32;
    let found =
        unsafe { QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut len) } != 0;
    let _ = unsafe { CloseHandle(process) };
    found
        && is_cap_gpui_image(&PathBuf::from(std::ffi::OsString::from_wide(
            &image[..len as usize],
        )))
}

#[cfg(windows)]
fn activate_windows_instance(pid: u32) {
    if let Some(window) = windows_instance_window(pid) {
        activate_windows_window(window);
    }
}

#[cfg(windows)]
fn activate_windows_window(window: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SW_RESTORE, SetForegroundWindow, ShowWindow,
    };

    unsafe {
        ShowWindow(window, SW_RESTORE);
        SetForegroundWindow(window);
    }
}

#[cfg(windows)]
fn windows_instance_window(pid: u32) -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::{
        Foundation::{BOOL, HWND, LPARAM, TRUE},
        UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible},
    };

    struct Activation {
        pid: u32,
        visible: Option<HWND>,
        fallback: Option<HWND>,
    }

    unsafe extern "system" fn find_window(window: HWND, data: LPARAM) -> BOOL {
        let activation = unsafe { &mut *(data as *mut Activation) };
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(window, &mut owner) };
        if owner == activation.pid {
            if activation.fallback.is_none() {
                activation.fallback = Some(window);
            }
            if activation.visible.is_none() && unsafe { IsWindowVisible(window) } != 0 {
                activation.visible = Some(window);
            }
        }
        TRUE
    }

    let mut activation = Activation {
        pid,
        visible: None,
        fallback: None,
    };
    unsafe {
        EnumWindows(
            Some(find_window),
            std::ptr::addr_of_mut!(activation) as isize,
        );
    }

    activation.visible.or(activation.fallback)
}

#[cfg(test)]
mod tests {
    use super::{
        ForwardedRequest, ForwardingEndpoint, MAX_FORWARDED_DEEP_LINK_BYTES, is_cap_gpui_image,
        is_forwardable_deep_link, parse_forwarding_endpoint, read_forwarded_request,
    };
    use std::path::Path;

    #[test]
    fn gpui_process_image_must_match_exactly() {
        #[cfg(windows)]
        let names = ["cap-gpui.exe", "Cap.exe"];
        #[cfg(not(windows))]
        let names = ["cap-gpui", "Cap"];

        for name in names {
            assert!(is_cap_gpui_image(Path::new(name)));
            assert!(is_cap_gpui_image(Path::new(&name.to_ascii_uppercase())));
        }
        assert!(!is_cap_gpui_image(Path::new("not-cap-gpui")));
        assert!(!is_cap_gpui_image(Path::new("cap-gpui-helper")));
        assert!(!is_cap_gpui_image(Path::new("Cap Helper")));
        assert!(!is_cap_gpui_image(Path::new("cap-cli")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_process_check_distinguishes_live_unlinked_and_exited_processes() {
        let directory = std::env::temp_dir().join(format!(
            "cap-gpui-process-test-{}",
            crate::store::new_uuid_v4()
        ));
        std::fs::create_dir(&directory).unwrap();
        let binary = directory.join("cap-gpui");
        std::fs::copy("/bin/sleep", &binary).unwrap();
        let mut child = spawn_copied_sleep(&binary);
        let pid = child.id() as i32;
        let started = std::time::Instant::now();
        // spawn can return before /proc stops exposing the child's pre-exec image.
        while !std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|path| path == binary)
            && started.elapsed() < std::time::Duration::from_secs(5)
        {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let live = super::is_cap_gpui(pid);
        std::fs::remove_file(&binary).unwrap();
        let unlinked = super::is_cap_gpui(pid);
        child.kill().unwrap();
        let started = std::time::Instant::now();
        let mut zombie = false;
        while started.elapsed() < std::time::Duration::from_secs(5) {
            zombie = std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(") ")
                    .is_some_and(|(_, state)| state.starts_with('Z'))
            });
            if zombie {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let exited = super::is_cap_gpui(pid);
        child.wait().unwrap();
        std::fs::remove_dir(directory).unwrap();

        assert!(live);
        assert!(unlinked);
        assert!(zombie);
        assert!(!exited);
        assert!(!super::is_cap_gpui(pid));
        assert!(!super::is_cap_gpui(std::process::id() as i32));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_acquire_child_probe() {
        if std::env::var_os("CAP_GPUI_ACQUIRE_CHILD_PROBE").is_none() {
            return;
        }
        super::acquire();
        let marker = crate::store::app_data_dir().join("acquire-returned");
        std::fs::write(marker, std::process::id().to_string()).unwrap();
    }

    /// Runs a fresh copy of `/bin/sleep` for 30 s. A test thread that forks
    /// while the copy's write descriptor is open holds it until its exec, and
    /// exec of the copy fails with ETXTBSY until then.
    #[cfg(target_os = "linux")]
    fn spawn_copied_sleep(binary: &Path) -> std::process::Child {
        let started = std::time::Instant::now();
        loop {
            match std::process::Command::new(binary).arg("30").spawn() {
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && started.elapsed() < std::time::Duration::from_secs(5) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                result => break result.unwrap(),
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) struct LinuxAcquireFixture {
        directory: std::path::PathBuf,
        pub(super) children: Vec<std::process::Child>,
    }

    #[cfg(target_os = "linux")]
    impl LinuxAcquireFixture {
        pub(super) fn new() -> Self {
            let directory = std::env::temp_dir().join(format!(
                "cap-gpui-acquire-test-{}",
                crate::store::new_uuid_v4()
            ));
            std::fs::create_dir(&directory).unwrap();
            Self {
                directory,
                children: Vec::new(),
            }
        }

        pub(super) fn start_incumbent(&mut self) -> u32 {
            let binary = self.directory.join("cap-gpui");
            std::fs::copy("/bin/sleep", &binary).unwrap();
            let child = spawn_copied_sleep(&binary);
            let pid = child.id();
            self.children.push(child);
            let started = std::time::Instant::now();
            while !std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|path| path == binary) {
                assert!(started.elapsed() < std::time::Duration::from_secs(5));
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            pid
        }

        fn launch_again(&mut self) -> u32 {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "single_instance::tests::linux_acquire_child_probe",
                    "--test-threads=1",
                ])
                .env("CAP_GPUI_ACQUIRE_CHILD_PROBE", "1")
                .env("CAP_GPUI_APP_DATA_DIR", &self.directory)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let pid = child.id();
            self.children.push(child);
            let child = self.children.last_mut().unwrap();
            let started = std::time::Instant::now();
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success());
                    return pid;
                }
                assert!(started.elapsed() < std::time::Duration::from_secs(5));
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for LinuxAcquireFixture {
        fn drop(&mut self) {
            for child in &mut self.children {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_initial_launch_owns_only_its_pidfile() {
        let mut fixture = LinuxAcquireFixture::new();
        let launched = fixture.launch_again().to_string();
        assert_eq!(
            std::fs::read_to_string(fixture.directory.join("cap-gpui.pid")).unwrap(),
            launched,
        );
        assert_eq!(
            std::fs::read_to_string(fixture.directory.join("acquire-returned")).unwrap(),
            launched,
        );
        let mut entries = std::fs::read_dir(&fixture.directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        entries.sort();
        // The launch lock stays on disk: removing it would let two launches
        // lock different files and both carry on.
        assert_eq!(
            entries,
            ["acquire-returned", "cap-gpui.lock", "cap-gpui.pid"]
        );
        let lock = std::fs::metadata(fixture.directory.join("cap-gpui.lock")).unwrap();
        assert_eq!(lock.len(), 0);
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&lock.permissions()) & 0o777,
            0o600
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_relaunch_preserves_live_and_unlinked_incumbent_pidfile() {
        use std::os::unix::fs::MetadataExt;

        let mut fixture = LinuxAcquireFixture::new();
        let incumbent = fixture.start_incumbent();
        let pidfile = fixture.directory.join("cap-gpui.pid");
        let original = incumbent.to_string();
        std::fs::write(&pidfile, &original).unwrap();
        let before = std::fs::metadata(&pidfile).unwrap();
        for unlinked in [false, true] {
            if unlinked {
                std::fs::remove_file(fixture.directory.join("cap-gpui")).unwrap();
            }
            fixture.launch_again();
            assert!(fixture.children[0].try_wait().unwrap().is_none());
            assert_eq!(std::fs::read_to_string(&pidfile).unwrap(), original);
            let after = std::fs::metadata(&pidfile).unwrap();
            assert_eq!(after.ino(), before.ino());
            assert_eq!(after.mtime(), before.mtime());
            assert_eq!(after.mtime_nsec(), before.mtime_nsec());
            assert_eq!(after.ctime(), before.ctime());
            assert_eq!(after.ctime_nsec(), before.ctime_nsec());
            assert!(!fixture.directory.join("acquire-returned").exists());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_relaunch_after_dead_or_stale_owner_starts_normally() {
        let mut fixture = LinuxAcquireFixture::new();
        let incumbent = fixture.start_incumbent();
        fixture.children[0].kill().unwrap();
        fixture.children[0].wait().unwrap();
        let pidfile = fixture.directory.join("cap-gpui.pid");
        for stale in [
            incumbent.to_string(),
            "not-a-pid".to_string(),
            "0".to_string(),
        ] {
            std::fs::write(&pidfile, stale).unwrap();
            let launched = fixture.launch_again().to_string();
            assert_eq!(std::fs::read_to_string(&pidfile).unwrap(), launched);
            assert_eq!(
                std::fs::read_to_string(fixture.directory.join("acquire-returned")).unwrap(),
                launched
            );
        }
    }

    #[test]
    fn forwarding_endpoint_requires_a_live_instance_shape() {
        assert_eq!(
            parse_forwarding_endpoint("4321:49152:0123456789abcdef"),
            Some(ForwardingEndpoint {
                pid: 4321,
                port: 49152,
                secret: 0x0123_4567_89ab_cdef,
            })
        );
        assert_eq!(parse_forwarding_endpoint("0:49152:0123"), None);
        assert_eq!(parse_forwarding_endpoint("4321:0:0123"), None);
        assert_eq!(parse_forwarding_endpoint("4321:49152:no-secret"), None);
        assert_eq!(parse_forwarding_endpoint("4321:49152:0123:extra"), None);
    }

    #[test]
    fn forwarded_deep_links_only_accept_cap_schemes() {
        assert!(is_forwardable_deep_link("cap-desktop://auth?token=test"));
        assert!(is_forwardable_deep_link("cap://action?value=test"));
        assert!(!is_forwardable_deep_link("https://cap.so"));
        assert!(!is_forwardable_deep_link("cap-desktop-evil://auth"));
        let image = if cfg!(windows) {
            "file:///C:/Shots/shot.png"
        } else {
            "file:///Shots/shot.png"
        };
        assert!(is_forwardable_deep_link(image));
        assert!(!is_forwardable_deep_link("file:///Shots/notes.txt"));
        assert!(!is_forwardable_deep_link("file://server/Shots/shot.png"));
        assert!(!is_forwardable_deep_link(&format!(
            "cap://action?value={}",
            "x".repeat(MAX_FORWARDED_DEEP_LINK_BYTES)
        )));
    }

    #[test]
    fn forwarded_project_actions_use_the_existing_deep_link_protocol() {
        let action = serde_json::json!({
            "open_editor": {
                "project_path": "/tmp/Recording With Spaces.cap"
            }
        });
        let url = reqwest::Url::parse_with_params(
            "cap-desktop://action",
            &[("value", action.to_string())],
        )
        .unwrap();

        assert!(is_forwardable_deep_link(url.as_str()));
        let secret = 0x0123_4567_89ab_cdef_u64;
        let mut payload = secret.to_be_bytes().to_vec();
        payload.extend_from_slice(&(url.as_str().len() as u32).to_be_bytes());
        payload.extend_from_slice(url.as_str().as_bytes());
        let authenticated = match read_forwarded_request(&mut payload.as_slice(), secret).unwrap() {
            ForwardedRequest::DeepLink(url) => url,
            #[cfg(any(windows, target_os = "macos"))]
            ForwardedRequest::Reopen => panic!("A project action must remain a deep link"),
        };
        let authenticated = reqwest::Url::parse(&authenticated).unwrap();
        assert!(matches!(
            crate::deeplink::DeepLinkAction::try_from(&authenticated),
            Ok(crate::deeplink::DeepLinkAction::OpenEditor { project_path })
                if project_path == Path::new("/tmp/Recording With Spaces.cap")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn forwarding_endpoint_is_private_and_never_follows_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = std::env::temp_dir().join(format!(
            "cap-gpui-forwarding-endpoint-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("endpoint.tmp");
        let endpoint = ForwardingEndpoint {
            pid: 4321,
            port: 49152,
            secret: 0x0123_4567_89ab_cdef,
        };

        super::write_forwarding_endpoint(&path, endpoint).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            parse_forwarding_endpoint(&std::fs::read_to_string(&path).unwrap()),
            Some(endpoint)
        );
        assert_eq!(
            super::write_forwarding_endpoint(&path, endpoint)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );

        let protected = root.join("protected");
        std::fs::write(&protected, "unchanged").unwrap();
        let link = root.join("endpoint-link.tmp");
        symlink(&protected, &link).unwrap();
        assert_eq!(
            super::write_forwarding_endpoint(&link, endpoint)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&protected).unwrap(), "unchanged");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_reopen_waits_for_the_running_instance_to_queue_it() {
        for queued in [true, false] {
            let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let endpoint = ForwardingEndpoint {
                pid: 123,
                port: listener.local_addr().unwrap().port(),
                secret: 456,
            };
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(
                    read_forwarded_request(&mut stream, endpoint.secret).unwrap(),
                    ForwardedRequest::Reopen
                );
                super::acknowledge_reopen(&mut stream, || queued).is_ok()
            });

            assert_eq!(super::send_windows_reopen(endpoint).is_ok(), queued);
            assert_eq!(server.join().unwrap(), queued);
        }
    }

    #[test]
    fn forwarded_deep_links_require_the_owner_secret_and_bounded_payload() {
        let secret = 0x0123_4567_89ab_cdef_u64;
        let url = "cap-desktop://auth?token=test";
        let mut payload = secret.to_be_bytes().to_vec();
        payload.extend_from_slice(&(url.len() as u32).to_be_bytes());
        payload.extend_from_slice(url.as_bytes());

        assert_eq!(
            read_forwarded_request(&mut payload.as_slice(), secret).unwrap(),
            ForwardedRequest::DeepLink(url.to_string())
        );
        assert_eq!(
            read_forwarded_request(&mut payload.as_slice(), secret + 1)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );

        let mut oversized = secret.to_be_bytes().to_vec();
        oversized.extend_from_slice(&((MAX_FORWARDED_DEEP_LINK_BYTES + 1) as u32).to_be_bytes());
        assert_eq!(
            read_forwarded_request(&mut oversized.as_slice(), secret)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidData
        );
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let mut empty = secret.to_be_bytes().to_vec();
            empty.extend_from_slice(&0_u32.to_be_bytes());
            assert_eq!(
                read_forwarded_request(&mut empty.as_slice(), secret)
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::InvalidData
            );
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;
    use std::{
        os::{
            fd::AsRawFd,
            unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
        },
        process::{Child, Command, Stdio},
        time::{Duration, Instant},
    };

    struct Fixture {
        directory: PathBuf,
        children: Vec<Child>,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = std::env::temp_dir().join(format!(
                "cap-gpui-macos-instance-{}",
                crate::store::new_uuid_v4()
            ));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .unwrap();
            Self {
                directory,
                children: Vec::new(),
            }
        }

        fn pidfile(&self) -> PathBuf {
            self.directory.join("cap-gpui.pid")
        }

        fn incumbent(&mut self) -> u32 {
            let binary = self.directory.join("cap-gpui");
            let source = self.directory.join("incumbent.c");
            let ready = self.directory.join("incumbent.ready");
            std::fs::write(
                &source,
                r#"#include <stdio.h>

int main(int argc, char **argv) {
    if (argc != 2) return 1;
    FILE *ready = fopen(argv[1], "wx");
    if (ready == NULL) return 2;
    if (fputs("ready", ready) == EOF) {
        fclose(ready);
        return 3;
    }
    if (fclose(ready) != 0) return 4;
    return getchar() == EOF ? 0 : 5;
}
"#,
            )
            .unwrap();
            let compiled = Command::new("/usr/bin/cc")
                .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
                .arg(&source)
                .arg("-o")
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                compiled.status.success(),
                "Could not compile instance fixture: {}",
                String::from_utf8_lossy(&compiled.stderr)
            );
            self.children.push(
                Command::new(binary)
                    .arg(&ready)
                    .stdin(Stdio::piped())
                    .spawn()
                    .unwrap(),
            );
            let child = self.children.last_mut().unwrap();
            let pid = child.id();
            wait_until(|| {
                assert_eq!(child.try_wait().unwrap(), None, "Instance fixture exited");
                std::fs::read(&ready).is_ok_and(|contents| contents == b"ready")
                    && is_cap_gpui(pid as i32)
            });
            pid
        }

        fn contender(&mut self, label: &str) {
            self.children.push(
                Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "single_instance::macos_tests::acquire_child_probe",
                        "--test-threads=1",
                    ])
                    .env("CAP_GPUI_MACOS_INSTANCE_PROBE", &self.directory)
                    .env("CAP_GPUI_MACOS_INSTANCE_LABEL", label)
                    .env("CAP_GPUI_APP_DATA_DIR", &self.directory)
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap(),
            );
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            for child in &mut self.children {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    fn wait_until(mut ready: impl FnMut() -> bool) {
        let started = Instant::now();
        while !ready() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "Instance fixture timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn identity(path: &Path) -> (u64, u64, Vec<u8>) {
        let metadata = path.symlink_metadata().unwrap();
        (metadata.dev(), metadata.ino(), std::fs::read(path).unwrap())
    }

    #[test]
    fn lock_is_private_exclusive_and_released_without_removing_metadata() {
        let fixture = Fixture::new();
        let path = fixture.pidfile().with_extension("lock");
        let first = MacInstanceLock::acquire(&path).unwrap().unwrap();
        assert_eq!(
            first.file.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        let flags = unsafe { libc::fcntl(first.file.as_raw_fd(), libc::F_GETFD) };
        assert!(flags >= 0);
        assert_ne!(flags & libc::FD_CLOEXEC, 0);
        assert!(MacInstanceLock::acquire(&path).unwrap().is_none());
        std::fs::write(fixture.pidfile(), "owner-pid").unwrap();
        std::fs::write(fixture.pidfile().with_extension("ipc"), "owner-endpoint").unwrap();
        let before = identity(&path);
        let pid_before = identity(&fixture.pidfile());
        let ipc_before = identity(&fixture.pidfile().with_extension("ipc"));
        let inherited = first.file.try_clone().unwrap();
        drop(first);
        let second = MacInstanceLock::acquire(&path).unwrap().unwrap();
        drop(inherited);
        assert!(MacInstanceLock::acquire(&path).unwrap().is_none());
        drop(second);
        assert_eq!(identity(&path), before);
        assert_eq!(identity(&fixture.pidfile()), pid_before);
        assert_eq!(
            identity(&fixture.pidfile().with_extension("ipc")),
            ipc_before
        );
    }

    #[test]
    fn lock_rejects_symlinks_and_hardlinks_without_touching_target() {
        let fixture = Fixture::new();
        let target = fixture.directory.join("protected");
        std::fs::write(&target, "unchanged").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let before = identity(&target);
        let path = fixture.pidfile().with_extension("lock");
        symlink(&target, &path).unwrap();
        assert!(MacInstanceLock::acquire(&path).is_err());
        assert_eq!(identity(&target), before);
        std::fs::remove_file(&path).unwrap();
        std::fs::hard_link(&target, &path).unwrap();
        assert!(MacInstanceLock::acquire(&path).is_err());
        assert_eq!(identity(&target), before);
    }

    #[test]
    fn live_legacy_instance_survives_failed_forwarding_without_metadata_changes() {
        let mut fixture = Fixture::new();
        let pid = fixture.incumbent();
        let path = fixture.pidfile();
        std::fs::write(&path, pid.to_string()).unwrap();
        // Nothing listens on port 1, and unlike a freed port, a parallel
        // test's server can never be handed it.
        let endpoint = ForwardingEndpoint {
            pid,
            port: 1,
            secret: 123,
        };
        write_forwarding_endpoint(&path.with_extension("ipc"), endpoint).unwrap();
        let before = identity(&path);
        let ipc_before = identity(&path.with_extension("ipc"));
        let mut activated = None;
        let result = acquire_macos_instance(
            &path,
            ["cap://action?value=\"stop_recording\"".into()].into_iter(),
            |pid| activated = Some(pid),
        )
        .unwrap();
        assert!(result.is_none());
        assert_eq!(activated, Some(pid));
        assert!(fixture.children[0].try_wait().unwrap().is_none());
        assert_eq!(identity(&path), before);
        assert_eq!(identity(&path.with_extension("ipc")), ipc_before);
        assert!(
            MacInstanceLock::acquire(&path.with_extension("lock"))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn busy_startup_waits_for_legacy_pid_without_claiming_its_files() {
        let mut fixture = Fixture::new();
        let pid = fixture.incumbent();
        let path = fixture.pidfile();
        let _owner = MacInstanceLock::acquire(&path.with_extension("lock"))
            .unwrap()
            .unwrap();
        let publishing_path = path.clone();
        let publisher = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            std::fs::write(publishing_path, pid.to_string()).unwrap();
        });
        let mut activated = None;
        let result = acquire_macos_instance(&path, std::iter::empty(), |pid| activated = Some(pid));
        publisher.join().unwrap();
        assert!(result.unwrap().is_none());
        assert_eq!(activated, Some(pid));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), pid.to_string());
        assert!(fixture.children[0].try_wait().unwrap().is_none());
        assert!(
            MacInstanceLock::acquire(&path.with_extension("lock"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn unreadable_owner_metadata_never_admits_a_duplicate() {
        let mut fixture = Fixture::new();
        let pid = fixture.incumbent();
        let path = fixture.pidfile();
        let owner = MacInstanceLock::acquire(&path.with_extension("lock"))
            .unwrap()
            .unwrap();
        std::fs::create_dir(&path).unwrap();
        let before = path.symlink_metadata().unwrap().ino();
        assert!(
            acquire_macos_instance(&path, std::iter::empty(), |_| panic!(
                "Unreadable PID must not activate"
            ))
            .is_err()
        );
        assert_eq!(path.symlink_metadata().unwrap().ino(), before);
        assert!(
            MacInstanceLock::acquire(&path.with_extension("lock"))
                .unwrap()
                .is_none()
        );
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, pid.to_string()).unwrap();
        let pid_before = identity(&path);
        let endpoint_path = path.with_extension("ipc");
        std::fs::create_dir(&endpoint_path).unwrap();
        let endpoint_before = endpoint_path.symlink_metadata().unwrap().ino();
        drop(owner);
        let mut activated = None;
        assert!(
            acquire_macos_instance(
                &path,
                ["cap-desktop://auth?token=fixture".into()].into_iter(),
                |pid| activated = Some(pid)
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(activated, Some(pid));
        assert!(fixture.children[0].try_wait().unwrap().is_none());
        assert_eq!(identity(&path), pid_before);
        assert_eq!(
            endpoint_path.symlink_metadata().unwrap().ino(),
            endpoint_before
        );
    }

    #[test]
    fn forwarding_refuses_a_different_pid_and_excessive_arguments() {
        let fixture = Fixture::new();
        let path = fixture.pidfile();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = ForwardingEndpoint {
            pid: 123,
            port: listener.local_addr().unwrap().port(),
            secret: 456,
        };
        write_forwarding_endpoint(&path.with_extension("ipc"), endpoint).unwrap();
        let before = identity(&path.with_extension("ipc"));
        let url = "cap-desktop://auth?token=fixture".to_string();
        let error = forward_macos_deep_links(&path, 789, [url.clone()].into_iter()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(forward_macos_deep_links(&path, 123, std::iter::repeat_n(url, 33)).is_err());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert_eq!(identity(&path.with_extension("ipc")), before);
    }

    #[test]
    fn reopen_authentication_precedes_dispatch_and_ack_requires_queue_success() {
        let secret = 123_u64;
        let mut payload = secret.to_be_bytes().to_vec();
        payload.extend_from_slice(&0_u32.to_be_bytes());
        assert_eq!(
            read_forwarded_request(&mut payload.as_slice(), secret).unwrap(),
            ForwardedRequest::Reopen
        );
        assert_eq!(
            read_forwarded_request(&mut payload.as_slice(), secret + 1)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        for length in [0, 7, 8, 11] {
            assert_eq!(
                read_forwarded_request(&mut &payload[..length], secret)
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::UnexpectedEof
            );
        }
        let mut reply = Vec::new();
        assert_eq!(
            acknowledge_reopen(&mut reply, || false).unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
        assert!(reply.is_empty());
        let (queued, requests) = flume::bounded(1);
        acknowledge_reopen(&mut reply, || queued.send(()).is_ok()).unwrap();
        assert_eq!(requests.try_recv(), Ok(()));
        assert_eq!(reply, [REOPEN_ACK]);
    }

    #[test]
    fn reopen_uses_real_tcp_and_waits_for_queue_acknowledgment() {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = ForwardingEndpoint {
            pid: 123,
            port: listener.local_addr().unwrap().port(),
            secret: 456,
        };
        let (queued, requests) = flume::bounded(1);
        let server = std::thread::spawn(move || {
            use std::io::Read;

            for reopen in [true, false] {
                let mut connection = None;
                wait_until(|| match listener.accept() {
                    Ok((stream, _)) => {
                        connection = Some(stream);
                        true
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
                    Err(error) => panic!("Reopen listener failed: {error}"),
                });
                let mut stream = connection.unwrap();
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                if reopen {
                    assert_eq!(
                        read_forwarded_request(&mut stream, endpoint.secret).unwrap(),
                        ForwardedRequest::Reopen
                    );
                    acknowledge_reopen(&mut stream, || queued.send(()).is_ok()).unwrap();
                } else {
                    let url = "cap-desktop://auth?token=fixture";
                    let mut expected = endpoint.secret.to_be_bytes().to_vec();
                    expected.extend_from_slice(&(url.len() as u32).to_be_bytes());
                    expected.extend_from_slice(url.as_bytes());
                    let mut received = Vec::new();
                    stream.read_to_end(&mut received).unwrap();
                    assert_eq!(received, expected);
                }
            }
            listener
        });
        let result =
            send_macos_forwarded_request(endpoint, None, Instant::now(), Duration::from_secs(2));
        let deep_link = send_macos_forwarded_request(
            endpoint,
            Some("cap-desktop://auth?token=fixture"),
            Instant::now(),
            Duration::from_secs(2),
        );
        let listener = server.join().unwrap();
        result.unwrap();
        deep_link.unwrap();
        assert_eq!(requests.try_recv(), Ok(()));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn reopen_without_ack_expires_without_changing_endpoint_metadata() {
        let fixture = Fixture::new();
        let path = fixture.pidfile().with_extension("ipc");
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = ForwardingEndpoint {
            pid: 123,
            port: listener.local_addr().unwrap().port(),
            secret: 456,
        };
        write_forwarding_endpoint(&path, endpoint).unwrap();
        let before = identity(&path);
        let result = send_macos_forwarded_request(
            endpoint,
            None,
            Instant::now(),
            Duration::from_millis(100),
        );
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(identity(&path), before);
        let expired = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        assert_eq!(
            send_macos_forwarded_request(endpoint, None, expired, Duration::from_secs(2))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn reopen_endpoint_requires_private_unlinked_owner_file() {
        let fixture = Fixture::new();
        let path = fixture.pidfile().with_extension("ipc");
        let endpoint = ForwardingEndpoint {
            pid: 123,
            port: 456,
            secret: 789,
        };
        write_forwarding_endpoint(&path, endpoint).unwrap();
        let before = identity(&path);
        assert_eq!(
            read_macos_forwarding_endpoint(&path, 123).unwrap(),
            Some(endpoint)
        );
        assert_eq!(read_macos_forwarding_endpoint(&path, 321).unwrap(), None);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            read_macos_forwarding_endpoint(&path, 123)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let linked = fixture.directory.join("linked.ipc");
        symlink(&path, &linked).unwrap();
        assert!(read_macos_forwarding_endpoint(&linked, 123).is_err());
        std::fs::remove_file(&linked).unwrap();
        std::fs::hard_link(&path, &linked).unwrap();
        assert!(read_macos_forwarding_endpoint(&path, 123).is_err());
        assert_eq!(identity(&path), before);
    }

    #[test]
    fn duplicate_forwards_auth_and_actions_with_the_existing_protocol() {
        let mut fixture = Fixture::new();
        let pid = fixture.incumbent();
        let path = fixture.pidfile();
        std::fs::write(&path, pid.to_string()).unwrap();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = ForwardingEndpoint {
            pid,
            port: listener.local_addr().unwrap().port(),
            secret: 123,
        };
        write_forwarding_endpoint(&path.with_extension("ipc"), endpoint).unwrap();
        let before = identity(&path.with_extension("ipc"));
        let receiver = std::thread::spawn(move || {
            let mut urls = Vec::new();
            wait_until(|| {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let ForwardedRequest::DeepLink(url) =
                            read_forwarded_request(&mut stream, endpoint.secret).unwrap()
                        else {
                            panic!("Forwarded URLs must not request reopening");
                        };
                        urls.push(url);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => panic!("Forwarding listener failed: {error}"),
                }
                urls.len() == 2
            });
            urls
        });
        let urls = [
            "cap-desktop://auth?token=fixture".to_string(),
            "cap://action?value=\"stop_recording\"".to_string(),
        ];
        let mut activated = None;
        let result = acquire_macos_instance(
            &path,
            std::iter::once("https://example.invalid".into()).chain(urls.clone()),
            |pid| activated = Some(pid),
        );
        let forwarded = receiver.join().unwrap();
        assert!(result.unwrap().is_none());
        assert_eq!(forwarded, urls);
        assert_eq!(activated, Some(pid));
        assert_eq!(identity(&path.with_extension("ipc")), before);
        assert!(fixture.children[0].try_wait().unwrap().is_none());
    }

    #[test]
    fn stale_owner_can_be_replaced_without_following_pidfile_symlink() {
        let fixture = Fixture::new();
        let path = fixture.pidfile();
        let target = fixture.directory.join("stale-pid");
        std::fs::write(&target, "not-a-pid").unwrap();
        let before = identity(&target);
        symlink(&target, &path).unwrap();
        let _owner = acquire_macos_instance(&path, std::iter::empty(), |_| {
            panic!("No incumbent should activate")
        })
        .unwrap()
        .unwrap();
        publish_macos_pidfile(&path).unwrap();
        assert!(!path.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
        assert_eq!(identity(&target), before);
    }

    #[test]
    fn oversized_and_fifo_metadata_fail_without_blocking_startup() {
        use std::os::unix::ffi::OsStrExt;

        let mut fixture = Fixture::new();
        let path = fixture.pidfile();
        std::fs::write(&path, [b'1'; 129]).unwrap();
        let before = identity(&path);
        assert!(
            acquire_macos_instance(&path, std::iter::empty(), |_| panic!(
                "Invalid metadata must not activate"
            ))
            .is_err()
        );
        assert_eq!(identity(&path), before);
        std::fs::remove_file(&path).unwrap();
        let fifo = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        fixture.contender("metadata");
        wait_until(|| fixture.children[0].try_wait().unwrap().is_some());
        assert!(fixture.children[0].wait().unwrap().success());
    }

    #[test]
    fn acquire_child_probe() {
        let Some(directory) = std::env::var_os("CAP_GPUI_MACOS_INSTANCE_PROBE").map(PathBuf::from)
        else {
            return;
        };
        let label = std::env::var("CAP_GPUI_MACOS_INSTANCE_LABEL").unwrap();
        assert!(matches!(label.as_str(), "a" | "b" | "metadata"));
        if label == "metadata" {
            assert!(read_macos_instance_file(&directory.join("cap-gpui.pid")).is_err());
            return;
        }
        std::fs::write(directory.join(format!("ready-{label}")), "ready").unwrap();
        wait_until(|| directory.join("go").exists());
        let path = directory.join("cap-gpui.pid");
        let owner = acquire_macos_instance(&path, std::iter::empty(), |_| {}).unwrap();
        if owner.is_some() {
            publish_macos_pidfile(&path).unwrap();
            start_deep_link_forwarding(&path).unwrap();
            std::fs::write(
                directory.join(format!("owner-{label}")),
                std::process::id().to_string(),
            )
            .unwrap();
            wait_until(|| directory.join("release").exists());
        } else {
            std::fs::write(
                directory.join(format!("duplicate-{label}")),
                std::process::id().to_string(),
            )
            .unwrap();
        }
    }

    #[test]
    fn concurrent_processes_publish_exactly_one_owner_and_preserve_its_metadata_on_exit() {
        let mut fixture = Fixture::new();
        fixture.contender("a");
        fixture.contender("b");
        wait_until(|| {
            ["a", "b"]
                .iter()
                .all(|label| fixture.directory.join(format!("ready-{label}")).exists())
        });
        std::fs::write(fixture.directory.join("go"), "go").unwrap();
        wait_until(|| {
            ["owner", "duplicate"].iter().all(|role| {
                ["a", "b"]
                    .iter()
                    .any(|label| fixture.directory.join(format!("{role}-{label}")).exists())
            })
        });
        let owners = ["a", "b"]
            .into_iter()
            .filter(|label| fixture.directory.join(format!("owner-{label}")).exists())
            .collect::<Vec<_>>();
        assert_eq!(owners.len(), 1);
        let owner = std::fs::read_to_string(fixture.directory.join(format!("owner-{}", owners[0])))
            .unwrap();
        let path = fixture.pidfile();
        let pid_before = identity(&path);
        let ipc_before = identity(&path.with_extension("ipc"));
        let lock_before = identity(&path.with_extension("lock"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), owner);
        assert_eq!(
            parse_forwarding_endpoint(
                &std::fs::read_to_string(path.with_extension("ipc")).unwrap()
            )
            .unwrap()
            .pid
            .to_string(),
            owner
        );
        assert!(
            MacInstanceLock::acquire(&path.with_extension("lock"))
                .unwrap()
                .is_none()
        );
        std::fs::write(fixture.directory.join("release"), "release").unwrap();
        for child in &mut fixture.children {
            wait_until(|| child.try_wait().unwrap().is_some());
            assert!(child.wait().unwrap().success());
        }
        assert_eq!(identity(&path), pid_before);
        assert_eq!(identity(&path.with_extension("ipc")), ipc_before);
        assert_eq!(identity(&path.with_extension("lock")), lock_before);
        let _replacement = acquire_macos_instance(&path, std::iter::empty(), |_| {
            panic!("Exited instance must not activate")
        })
        .unwrap()
        .unwrap();
        publish_macos_pidfile(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            std::process::id().to_string()
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_reopen_tests {
    use super::*;
    use crate::deeplink::{DeepLinkAction, ScreenshotUrlAction, UrlAction};
    use std::io::{Read, Write};
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{UnixListener, UnixStream},
    };

    fn packet(owner: LinuxInstanceIdentity, payload: &[u8]) -> Vec<u8> {
        let mut packet = Vec::new();
        write_linux_reopen_actions(&mut packet, owner, payload).unwrap();
        packet
    }

    fn action_url(action: &DeepLinkAction) -> String {
        reqwest::Url::parse_with_params(
            "cap-desktop://action",
            &[("value", serde_json::to_string(action).unwrap())],
        )
        .unwrap()
        .to_string()
    }

    fn raw_action_payload(raw: &[u8]) -> Vec<u8> {
        let mut payload = (raw.len() as u32).to_be_bytes().to_vec();
        payload.extend_from_slice(raw);
        payload
    }

    #[test]
    fn a_forwarded_action_batch_keeps_its_activation_token() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let payload =
            linux_reopen_action_payload([action_url(&DeepLinkAction::OpenSettings { page: None })])
                .unwrap();
        let (requests, received) = flume::bounded(1);
        let (mut server, mut client) = UnixStream::pair().unwrap();
        let mut frame = Vec::new();
        write_linux_reopen_request(&mut frame, owner, &payload, Some("launcher-token")).unwrap();
        client.write_all(&frame).unwrap();
        receive_linux_reopen(&mut server, owner, &requests, |_| {}).unwrap();
        let mut reply = [0];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply, [1]);
        assert_eq!(
            received.recv().unwrap(),
            LinuxReopenBatch {
                actions: vec![DeepLinkAction::OpenSettings { page: None }.into()],
                token: Some("launcher-token".into()),
            }
        );
    }

    #[test]
    fn a_full_queue_plain_reopen_keeps_both_activation_tokens() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let (requests, received) = flume::bounded(1);
        requests
            .send(LinuxReopenBatch {
                actions: Vec::new(),
                token: Some("first".into()),
            })
            .unwrap();
        let worker = std::thread::spawn(move || {
            let (mut server, mut client) = UnixStream::pair().unwrap();
            let mut frame = Vec::new();
            write_linux_reopen_request(&mut frame, owner, &[], Some("second")).unwrap();
            client.write_all(&frame).unwrap();
            let result = receive_linux_reopen(&mut server, owner, &requests, |_| {});
            let mut reply = [0];
            let reply_result = client.read_exact(&mut reply);
            (result, reply_result, reply)
        });
        assert_eq!(
            received.recv().unwrap(),
            LinuxReopenBatch {
                actions: Vec::new(),
                token: Some("first".into()),
            }
        );
        let (result, reply_result, reply) = worker.join().unwrap();
        result.unwrap();
        reply_result.unwrap();
        assert_eq!(reply, [1]);
        assert_eq!(
            received.recv().unwrap(),
            LinuxReopenBatch {
                actions: Vec::new(),
                token: Some("second".into()),
            }
        );
        assert!(received.is_empty());
    }

    #[test]
    fn a_silent_owner_read_timeout_is_reported_as_unresponsive() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let address = std::os::unix::net::SocketAddr::from_abstract_name(format!(
            "cap-gpui-silent-owner-{}",
            crate::store::new_uuid_v4()
        ))
        .unwrap();
        let listener = UnixListener::bind_addr(&address).unwrap();
        let (release, released) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut frame = [0_u8; 56];
            stream.read_exact(&mut frame).unwrap();
            let _ = released.recv();
        });
        let error = send_linux_reopen_with_token(address, owner, &[], &[], Some("launcher-token"))
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        release.send(()).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn a_closed_client_does_not_queue_its_stale_request() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let payload =
            linux_reopen_action_payload([action_url(&DeepLinkAction::OpenSettings { page: None })])
                .unwrap();
        let (requests, received) = flume::bounded(1);
        let (mut server, mut client) = UnixStream::pair().unwrap();
        client.write_all(&packet(owner, &payload)).unwrap();
        drop(client);
        let error = receive_linux_reopen(&mut server, owner, &requests, |_| {}).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        assert!(received.is_empty());
    }

    #[test]
    fn a_busy_queue_keeps_the_activation_token_on_retry() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let address = std::os::unix::net::SocketAddr::from_abstract_name(format!(
            "cap-gpui-busy-retry-{}",
            crate::store::new_uuid_v4()
        ))
        .unwrap();
        let listener = UnixListener::bind_addr(&address).unwrap();
        let (requests, received) = flume::bounded(1);
        requests
            .send(LinuxReopenBatch {
                actions: Vec::new(),
                token: None,
            })
            .unwrap();
        let worker_received = received.clone();
        let worker = std::thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            let busy = receive_linux_reopen(&mut first, owner, &requests, |_| {});
            assert_eq!(busy.unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
            assert_eq!(worker_received.recv().unwrap().token, None);
            let (mut second, _) = listener.accept().unwrap();
            receive_linux_reopen(&mut second, owner, &requests, |_| {})
        });
        send_linux_reopen_with_token(address, owner, &[], &[], Some("launcher-token")).unwrap();
        worker.join().unwrap().unwrap();
        assert_eq!(
            received.recv().unwrap(),
            LinuxReopenBatch {
                actions: Vec::new(),
                token: Some("launcher-token".into()),
            }
        );
    }

    #[test]
    fn a_backlog_busy_reply_keeps_the_sign_in_link_for_retry() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let address = std::os::unix::net::SocketAddr::from_abstract_name(format!(
            "cap-gpui-backlog-busy-{}",
            crate::store::new_uuid_v4()
        ))
        .unwrap();
        let listener = UnixListener::bind_addr(&address).unwrap();
        let link = "cap-desktop://signin?type=api_key&api_key=key-1&user_id=user-1&state=abc";
        let forwarded = linux_reopen_action_payload([link.to_string()]).unwrap();
        let actions = linux_reopen_action_payload(std::iter::empty::<String>()).unwrap();
        let (requests, received) = flume::bounded(1);
        let (sign_in_tx, sign_in_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            first.write_all(&[LINUX_REOPEN_BACKLOG_BUSY]).unwrap();
            first
                .set_read_timeout(Some(std::time::Duration::from_millis(250)))
                .unwrap();
            let mut drain = [0_u8; 4096];
            while let Ok(read) = first.read(&mut drain) {
                if read == 0 {
                    break;
                }
            }
            let (mut second, _) = listener.accept().unwrap();
            receive_linux_reopen(&mut second, owner, &requests, |link| {
                let _ = sign_in_tx.send(link.to_owned());
            })
        });
        send_linux_relaunch(address, owner, &forwarded, &actions, Some("launcher-token")).unwrap();
        worker.join().unwrap().unwrap();
        assert_eq!(sign_in_rx.recv().unwrap(), link);
        assert!(sign_in_rx.try_recv().is_err());
        assert_eq!(
            received.recv().unwrap(),
            LinuxReopenBatch {
                actions: Vec::new(),
                token: Some("launcher-token".into()),
            }
        );
    }

    #[test]
    fn only_a_hang_up_resends_the_request_without_its_token() {
        use std::io::{Read, Write};
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let reply = |server: Box<dyn FnOnce(std::os::unix::net::UnixStream) + Send>| {
            let (mut client, server_end) = std::os::unix::net::UnixStream::pair().unwrap();
            client
                .set_read_timeout(Some(std::time::Duration::from_millis(200)))
                .unwrap();
            let serving = std::thread::spawn(move || server(server_end));
            write_linux_reopen_request(&mut client, owner, &[], Some("token")).unwrap();
            let mut ack = [0];
            let error = client.read_exact(&mut ack).unwrap_err();
            serving.join().unwrap();
            error
        };

        // An instance from before activation tokens reads the frame, fails to
        // parse it and hangs up.
        let rejected = reply(Box::new(|mut stream| {
            let mut frame = [0; 8];
            stream.read_exact(&mut frame).unwrap();
            drop(stream);
        }));
        assert!(closed_without_queueing(&rejected), "{rejected:?}");

        // One that queued the actions but has not acknowledged them yet.
        let slow = reply(Box::new(|mut stream| {
            let mut frame = [0; 8];
            stream.read_exact(&mut frame).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(400));
            let _ = stream.write_all(&[1]);
        }));
        assert!(!closed_without_queueing(&slow), "{slow:?}");
    }

    /// A relaunch from a launcher brings an activation token, which the
    /// running instance needs to raise its window past focus stealing
    /// prevention. Without one the frame stays the legacy one.
    #[test]
    fn a_relaunch_forwards_its_activation_token_with_its_actions() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let mut plain = Vec::new();
        write_linux_reopen_request(&mut plain, owner, &[], None).unwrap();
        assert_eq!(plain, linux_reopen_payload(owner));

        let mut bare = Vec::new();
        write_linux_reopen_request(
            &mut bare,
            owner,
            &[],
            Some("gnome-shell/Cap/1234-5-host_TIME7"),
        )
        .unwrap();
        assert_eq!(&bare[..8], b"CAPACTV1");
        assert_eq!(
            read_linux_reopen_request(&mut bare.as_slice(), owner).unwrap(),
            LinuxReopenRequest {
                token: Some("gnome-shell/Cap/1234-5-host_TIME7".to_string()),
                ..LinuxReopenRequest::default()
            }
        );

        let payload =
            linux_reopen_action_payload([action_url(&DeepLinkAction::StopRecording)]).unwrap();
        let mut with_actions = Vec::new();
        write_linux_reopen_request(&mut with_actions, owner, &payload, Some("token")).unwrap();
        assert_eq!(
            read_linux_reopen_request(&mut with_actions.as_slice(), owner).unwrap(),
            LinuxReopenRequest {
                actions: vec![DeepLinkAction::StopRecording.into()],
                sign_in: Vec::new(),
                token: Some("token".to_string()),
            }
        );

        // A token with spaces or control characters is not a compositor's.
        let mut odd = Vec::new();
        write_linux_reopen_request(&mut odd, owner, &[], Some("two words")).unwrap();
        assert_eq!(odd, linux_reopen_payload(owner));
        let mut forged = linux_reopen_payload(owner).to_vec();
        forged[..8].copy_from_slice(b"CAPACTV1");
        forged.extend_from_slice(&3u32.to_be_bytes());
        forged.extend_from_slice(b"a\nb");
        forged.extend_from_slice(&0u32.to_be_bytes());
        assert!(read_linux_reopen_request(&mut forged.as_slice(), owner).is_err());

        // Another instance's frame is refused, token or not.
        let other = LinuxInstanceIdentity {
            pid: owner.pid.wrapping_add(1),
            ..owner
        };
        let mut foreign = Vec::new();
        write_linux_reopen_request(&mut foreign, other, &[], Some("token")).unwrap();
        assert!(read_linux_reopen_request(&mut foreign.as_slice(), owner).is_err());
    }

    #[test]
    fn duplicate_launch_during_startup_is_authenticated_and_coalesced() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let (requests, received) = flume::bounded(1);
        for _ in 0..3 {
            let (mut server, mut client) = UnixStream::pair().unwrap();
            client.write_all(&packet(owner, &[])).unwrap();
            receive_linux_reopen(&mut server, owner, &requests, |_| {}).unwrap();
            let mut reply = [0];
            client.read_exact(&mut reply).unwrap();
            assert_eq!(reply, [1]);
        }
        assert_eq!(received.len(), 1);
        assert!(received.recv().unwrap().actions.is_empty());
    }

    #[test]
    fn plain_relaunch_keeps_its_legacy_frame_and_actions_require_the_new_version() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let plain = packet(owner, &[]);
        assert_eq!(plain, linux_reopen_payload(owner));
        assert!(
            read_linux_reopen_actions(&mut plain.as_slice(), owner)
                .unwrap()
                .is_empty()
        );
        let payload =
            linux_reopen_action_payload([action_url(&DeepLinkAction::StopRecording)]).unwrap();
        let mut framed = packet(owner, &payload);
        assert_eq!(&framed[..8], b"CAPREOP2");
        framed[..8].copy_from_slice(b"CAPREOP3");
        assert_eq!(
            read_linux_reopen_actions(&mut framed.as_slice(), owner)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn client_requires_the_current_owner_acknowledgement() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let address = std::os::unix::net::SocketAddr::from_abstract_name(format!(
            "cap-gpui-owner-ack-{}",
            crate::store::new_uuid_v4()
        ))
        .unwrap();
        let listener = UnixListener::bind_addr(&address).unwrap();
        let (requests, received) = flume::bounded(1);
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            receive_linux_reopen(&mut stream, owner, &requests, |_| {})
        });
        send_linux_reopen(address, owner, &[]).unwrap();
        worker.join().unwrap().unwrap();
        assert!(received.recv().unwrap().actions.is_empty());
    }

    #[test]
    fn editor_and_settings_actions_remain_ordered_until_initialization() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let expected = vec![
            DeepLinkAction::OpenEditor {
                project_path: "/tmp/recording.cap".into(),
            },
            DeepLinkAction::OpenSettings {
                page: Some("general".into()),
            },
        ];
        let payload = linux_reopen_action_payload(expected.iter().map(action_url)).unwrap();
        let (requests, received) = flume::bounded(1);
        let (mut server, mut client) = UnixStream::pair().unwrap();
        client.write_all(&packet(owner, &payload)).unwrap();
        receive_linux_reopen(&mut server, owner, &requests, |_| {}).unwrap();
        let mut reply = [0];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply, [1]);
        assert_eq!(received.len(), 1);
        assert_eq!(
            received.recv().unwrap().actions,
            expected
                .into_iter()
                .map(UrlAction::from)
                .collect::<Vec<_>>()
        );
    }

    /// A screenshot URL that launches a second Cap reaches the running one,
    /// in order with action URLs, and never a URL outside the list.
    #[test]
    fn screenshot_urls_are_forwarded_to_the_running_instance() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let payload = linux_reopen_action_payload([
            "cap-desktop://screenshot/area".to_string(),
            "cap://screenshot/pin-last".to_string(),
            "cap-desktop://screenshot/record".to_string(),
            action_url(&DeepLinkAction::StopRecording),
        ])
        .unwrap();
        assert_eq!(
            read_linux_reopen_actions(&mut packet(owner, &payload).as_slice(), owner).unwrap(),
            vec![
                UrlAction::Screenshot(ScreenshotUrlAction::Shot(
                    crate::screenshot_entry::ShotAction::Area
                )),
                UrlAction::Screenshot(ScreenshotUrlAction::PinLast),
                DeepLinkAction::StopRecording.into(),
            ]
        );
    }

    #[test]
    fn action_queue_saturation_never_acknowledges_dropped_actions() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let payload =
            linux_reopen_action_payload([action_url(&DeepLinkAction::StopRecording)]).unwrap();
        let (requests, received) = flume::bounded(1);
        requests.send(LinuxReopenBatch::default()).unwrap();
        let (mut server, mut client) = UnixStream::pair().unwrap();
        client.write_all(&packet(owner, &payload)).unwrap();
        let error = receive_linux_reopen(&mut server, owner, &requests, |_| {}).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
        let mut reply = [0];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply, [LINUX_REOPEN_BUSY]);
        drop(server);
        let mut trailing = [0];
        assert!(client.read_exact(&mut trailing).is_err());
        assert!(received.recv().unwrap().actions.is_empty());
        assert!(received.is_empty());
    }

    #[test]
    fn action_payload_bounds_apply_before_reading_or_accumulating_more_urls() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let url = action_url(&DeepLinkAction::OpenSettings { page: None });
        let payload =
            linux_reopen_action_payload(vec![url.clone(); MAX_LINUX_REOPEN_ACTIONS]).unwrap();
        assert_eq!(
            read_linux_reopen_actions(&mut packet(owner, &payload).as_slice(), owner)
                .unwrap()
                .len(),
            MAX_LINUX_REOPEN_ACTIONS
        );
        assert!(
            linux_reopen_action_payload(vec![url.clone(); MAX_LINUX_REOPEN_ACTIONS + 1]).is_err()
        );
        let payload = raw_action_payload(url.as_bytes()).repeat(MAX_LINUX_REOPEN_ACTIONS + 1);
        assert!(read_linux_reopen_actions(&mut packet(owner, &payload).as_slice(), owner).is_err());
        let mut oversized = linux_reopen_payload(owner).to_vec();
        oversized[..8].copy_from_slice(b"CAPREOP2");
        oversized.extend_from_slice(&((MAX_FORWARDED_DEEP_LINK_BYTES + 1) as u32).to_be_bytes());
        let mut oversized = std::io::Cursor::new(oversized);
        assert_eq!(
            read_linux_reopen_actions(&mut oversized, owner)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidData
        );
        assert_eq!(oversized.position(), 60);
        let mut written = Vec::new();
        assert!(
            write_linux_reopen_actions(
                &mut written,
                owner,
                &vec![0; MAX_FORWARDED_DEEP_LINK_BYTES + 1],
            )
            .is_err()
        );
        assert!(written.is_empty());
        let oversized = format!(
            "cap://action?value={}",
            "x".repeat(MAX_FORWARDED_DEEP_LINK_BYTES)
        );
        assert!(linux_reopen_action_payload([oversized]).unwrap().is_empty());
        let large = action_url(&DeepLinkAction::OpenSettings {
            page: Some("x".repeat(MAX_FORWARDED_DEEP_LINK_BYTES / 2)),
        });
        assert!(linux_reopen_action_payload([large.clone(), large]).is_err());
    }

    #[test]
    fn malformed_action_packets_never_reach_the_app_or_expose_the_url() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let (requests, received) = flume::bounded(1);
        for raw in [
            b"".as_slice(),
            b"not a URL",
            b"https://action?value=%22stop_recording%22",
            b"cap://auth?private-secret",
            b"cap://action?value=private-secret",
            b"cap://action?value=%22private-secret%22",
            b"cap://action?value=%FF\xff",
        ] {
            let (mut server, mut client) = UnixStream::pair().unwrap();
            client
                .write_all(&packet(owner, &raw_action_payload(raw)))
                .unwrap();
            let error = receive_linux_reopen(&mut server, owner, &requests, |_| {}).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(!error.to_string().contains("private-secret"));
            assert!(received.is_empty());
        }
    }

    #[test]
    fn an_image_in_the_arguments_is_forwarded_as_a_file_open() {
        let path = "/Shots/My Shot.png";
        let argument = crate::deeplink::launch_argument(path.into());
        assert_eq!(
            parse_linux_reopen_action(&argument).unwrap(),
            UrlAction::OpenImage(path.into())
        );
        assert!(!linux_reopen_action_payload([argument]).unwrap().is_empty());
        assert!(
            linux_reopen_action_payload(
                ["/Shots/notes.txt".into(), "Shots/shot.png".into()]
                    .map(crate::deeplink::launch_argument)
            )
            .unwrap()
            .is_empty()
        );
    }

    /// The browser opens a sign-in link with a second Cap, which hands it to
    /// the sign-in in the running one, as the URL event does on macOS. The
    /// relaunch still reopens Cap as before.
    #[test]
    fn a_relaunch_hands_its_sign_in_link_to_the_running_instance() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        for link in [
            "cap-desktop://signin?type=api_key&api_key=key-1&user_id=user-1&state=abc",
            "cap://signin?type=token&token=token-1&user_id=user-1&expires=1&state=abc",
            "cap://auth?token=private-secret",
        ] {
            assert!(linux_reopen_sign_in_link(link), "{link}");
            let payload =
                linux_reopen_action_payload([link.to_string(), "--foreground".into()]).unwrap();
            assert!(!payload.is_empty(), "{link} was not forwarded");
            let (requests, received) = flume::bounded(1);
            let (mut server, mut client) = UnixStream::pair().unwrap();
            client.write_all(&packet(owner, &payload)).unwrap();
            let links = std::sync::Mutex::new(Vec::new());
            receive_linux_reopen(&mut server, owner, &requests, |link| {
                links.lock().unwrap().push(link.to_string())
            })
            .unwrap();
            let mut reply = [0];
            client.read_exact(&mut reply).unwrap();
            assert_eq!(reply, [1]);
            assert_eq!(links.into_inner().unwrap(), vec![link.to_string()]);
            assert!(received.recv().unwrap().actions.is_empty());
        }
    }

    /// Only a link that carries credentials and is not an action goes to the
    /// sign-in; actions still run as actions.
    #[test]
    fn only_links_with_credentials_go_to_the_sign_in() {
        for raw in [
            "cap-desktop://signin",
            "cap-desktop://signin?user_id=user-1&state=abc",
            "cap-desktop://signin?apikey=key-1&user_id=user-1",
            "https://cap.so/signin?api_key=key-1&user_id=user-1",
            "file:///signin?api_key=key-1",
            "cap://action?api_key=key-1&user_id=user-1",
            "cap://action?value=%22stop_recording%22&token=token-1",
            "cap://settings?token=token-1",
        ] {
            assert!(!linux_reopen_sign_in_link(raw), "{raw}");
        }
        let oversized = format!(
            "cap-desktop://signin?api_key={}",
            "x".repeat(MAX_FORWARDED_DEEP_LINK_BYTES)
        );
        assert!(!linux_reopen_sign_in_link(&oversized));
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let action = "cap://action?value=%22stop_recording%22&token=token-1".to_string();
        let payload = linux_reopen_action_payload([action]).unwrap();
        assert_eq!(
            read_linux_reopen_request(&mut packet(owner, &payload).as_slice(), owner).unwrap(),
            LinuxReopenRequest {
                actions: vec![DeepLinkAction::StopRecording.into()],
                ..LinuxReopenRequest::default()
            }
        );
    }

    /// A Cap from before sign-in forwarding hangs up on a sign-in link. The
    /// relaunch then reopens it without the link, as it did before.
    #[test]
    fn an_older_instance_is_reopened_without_the_sign_in_link() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let address = std::os::unix::net::SocketAddr::from_abstract_name(format!(
            "cap-gpui-sign-in-fallback-{}",
            crate::store::new_uuid_v4()
        ))
        .unwrap();
        let listener = UnixListener::bind_addr(&address).unwrap();
        let (requests, received) = flume::bounded(1);
        let worker = std::thread::spawn(move || {
            let (mut older, _) = listener.accept().unwrap();
            let request = read_linux_reopen_request(&mut older, owner).unwrap();
            assert_eq!(request.sign_in.len(), 1);
            drop(older);
            let (mut stream, _) = listener.accept().unwrap();
            receive_linux_reopen(&mut stream, owner, &requests, |_| {
                panic!("the resent relaunch must not carry the sign-in link")
            })
        });
        let link = "cap-desktop://signin?type=api_key&api_key=key-1&user_id=user-1&state=abc";
        let forwarded = linux_reopen_action_payload([link.to_string()]).unwrap();
        send_linux_relaunch(address, owner, &forwarded, &[], None).unwrap();
        worker.join().unwrap().unwrap();
        assert!(received.recv().unwrap().actions.is_empty());
    }

    #[test]
    fn argv_filter_preserves_supported_schemes_and_excludes_invalid_actions() {
        assert!(
            linux_reopen_action_payload(["--foreground".into()])
                .unwrap()
                .is_empty()
        );
        for scheme in ["cap", "cap-desktop"] {
            let raw = format!("{scheme}://action?value=%22stop_recording%22");
            assert_eq!(
                parse_linux_reopen_action(&raw).unwrap(),
                DeepLinkAction::StopRecording.into()
            );
            assert!(!linux_reopen_action_payload([raw]).unwrap().is_empty());
            assert_eq!(
                parse_linux_reopen_action(&format!("{scheme}://editor/new")).unwrap(),
                UrlAction::Command(crate::url_commands::Command::NewEditor)
            );
            for raw in [
                format!("{scheme}://editor/new/"),
                format!("{scheme}://editor/other/../new"),
                format!("{scheme}://editor/%2e%2e/editor/new"),
            ] {
                assert!(parse_linux_reopen_action(&raw).is_err(), "{raw}");
                assert!(linux_reopen_action_payload([raw]).unwrap().is_empty());
            }
        }
        for raw in [
            "cap://auth?private-secret",
            "cap://action?value=private-secret",
        ] {
            assert!(
                linux_reopen_action_payload([raw.into()])
                    .unwrap()
                    .is_empty()
            );
        }
        let valid = action_url(&DeepLinkAction::OpenSettings { page: None });
        let mixed = linux_reopen_action_payload([
            "cap://action?value=private-secret".into(),
            valid.clone(),
        ])
        .unwrap();
        assert_eq!(mixed, linux_reopen_action_payload([valid]).unwrap());
    }

    #[test]
    fn truncated_action_packets_never_reach_the_app() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let (requests, received) = flume::bounded(1);
        let payload =
            linux_reopen_action_payload([action_url(&DeepLinkAction::StopRecording)]).unwrap();
        let complete = packet(owner, &payload);
        for size in [56, 58, complete.len() - 1] {
            let (mut server, mut client) = UnixStream::pair().unwrap();
            client.write_all(&complete[..size]).unwrap();
            client.shutdown(std::net::Shutdown::Write).unwrap();
            assert!(receive_linux_reopen(&mut server, owner, &requests, |_| {}).is_err());
            assert!(received.is_empty());
        }
        for malformed in [vec![0; 3], 10_u32.to_be_bytes().to_vec()] {
            assert!(
                read_linux_reopen_actions(&mut packet(owner, &malformed).as_slice(), owner)
                    .is_err()
            );
        }
    }

    #[test]
    fn stale_pid_start_and_boot_requests_never_reach_the_app() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let mut stale_pid = owner;
        stale_pid.pid = stale_pid.pid.wrapping_add(1);
        let mut stale_start = owner;
        stale_start.started = stale_start.started.wrapping_add(1);
        let mut stale_boot = owner;
        stale_boot.boot[0] ^= 1;
        let payload =
            linux_reopen_action_payload([action_url(&DeepLinkAction::StopRecording)]).unwrap();
        let (requests, received) = flume::bounded(1);
        for stale in [stale_pid, stale_start, stale_boot] {
            let (mut server, mut client) = UnixStream::pair().unwrap();
            client.write_all(&packet(stale, &payload)).unwrap();
            let error = receive_linux_reopen(&mut server, owner, &requests, |_| {}).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(received.is_empty());
        }
    }

    #[test]
    fn truncated_request_never_reaches_the_app() {
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let (requests, received) = flume::bounded(1);
        let (mut server, mut client) = UnixStream::pair().unwrap();
        client
            .write_all(&linux_reopen_payload(owner)[..55])
            .unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(receive_linux_reopen(&mut server, owner, &requests, |_| {}).is_err());
        assert!(received.is_empty());
    }

    #[test]
    fn kernel_credentials_identify_the_actual_peer() {
        let (server, _client) = UnixStream::pair().unwrap();
        let peer = linux_peer(&server).unwrap();
        assert_eq!(peer.pid as u32, std::process::id());
        assert_eq!(peer.uid, unsafe { libc::geteuid() });
    }

    #[test]
    fn client_refuses_a_socket_served_by_another_process() {
        let mut fixture = super::tests::LinuxAcquireFixture::new();
        let pid = fixture.start_incumbent();
        let owner = linux_instance_identity(pid).unwrap();
        let address = std::os::unix::net::SocketAddr::from_abstract_name(format!(
            "cap-gpui-wrong-peer-{}",
            crate::store::new_uuid_v4()
        ))
        .unwrap();
        let _listener = UnixListener::bind_addr(&address).unwrap();
        let error = send_linux_reopen(address, owner, &[]).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(fixture.children[0].try_wait().unwrap().is_none());
    }

    /// A terminal launch and an app-grid launch carry different session
    /// variables; both must find the same running instance.
    #[test]
    fn launches_with_different_session_variables_find_the_same_instance() {
        const CHILD: &str = "CAP_REOPEN_ADDRESS_CHILD";
        const OWNER: &str = "CAP_REOPEN_ADDRESS_OWNER";
        let name = |address: std::os::unix::net::SocketAddr| {
            String::from_utf8_lossy(address.as_abstract_name().unwrap()).into_owned()
        };
        if let Some(directory) = std::env::var_os(CHILD) {
            let owner: u32 = std::env::var(OWNER).unwrap().parse().unwrap();
            let owner = linux_instance_identity(owner).unwrap();
            let path = std::path::Path::new(&directory).join("cap-gpui.pid");
            println!(
                "ADDRESS {}",
                name(linux_reopen_address(&path, owner).unwrap())
            );
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let here =
            name(linux_reopen_address(&directory.path().join("cap-gpui.pid"), owner).unwrap());
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "single_instance::linux_reopen_tests::launches_with_different_session_variables_find_the_same_instance",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, directory.path())
            .env(OWNER, std::process::id().to_string())
            .env_remove("DISPLAY")
            .env_remove("XDG_SESSION_ID")
            .env("WAYLAND_DISPLAY", "wayland-9")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/0/elsewhere")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains(&format!("ADDRESS {here}")), "{stdout}");
    }

    #[test]
    fn long_instance_directories_use_no_filesystem_socket() {
        let directory = std::env::temp_dir()
            .join(format!(
                "cap-gpui-reopen-scope-{}",
                crate::store::new_uuid_v4()
            ))
            .join("a".repeat(150));
        std::fs::create_dir_all(&directory).unwrap();
        let owner = linux_instance_identity(std::process::id()).unwrap();
        let address = linux_reopen_address(&directory.join("cap-gpui.pid"), owner).unwrap();
        assert!(address.as_pathname().is_none());
        assert!(address.as_abstract_name().unwrap().len() < 107);
        assert!(std::fs::read_dir(&directory).unwrap().next().is_none());
        std::fs::remove_dir(&directory).unwrap();
        std::fs::remove_dir(directory.parent().unwrap()).unwrap();
    }

    #[test]
    fn reopen_never_finalizes_instant_or_an_unconfirmed_transition() {
        use crate::{recording::RecordingMode, session::Phase};
        for phase in [
            Phase::Idle,
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            for mode in [
                None,
                Some(RecordingMode::Studio),
                Some(RecordingMode::Instant),
            ] {
                assert!(!linux_reopen_allowed(phase, mode, false));
                let expected = phase == Phase::Idle
                    || (matches!(phase, Phase::Recording { .. })
                        && mode == Some(RecordingMode::Studio));
                assert_eq!(linux_reopen_allowed(phase, mode, true), expected);
            }
        }
    }
}

#[cfg(all(test, windows))]
mod windows_takeover_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A stand-in for a running Cap: `ping.exe` copied to `Cap.exe`, so its
    /// image name is Cap's while it runs headless for as long as a test needs.
    struct FakeCap {
        directory: tempfile::TempDir,
        child: std::process::Child,
    }

    impl FakeCap {
        fn start() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let system = std::env::var_os("SystemRoot").unwrap();
            let image = directory.path().join("Cap.exe");
            std::fs::copy(
                PathBuf::from(system).join("System32").join("PING.EXE"),
                &image,
            )
            .unwrap();
            let child = std::process::Command::new(&image)
                .args(["-n", "60", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            Self { directory, child }
        }

        fn pid(&self) -> u32 {
            self.child.id()
        }

        fn pidfile(&self) -> PathBuf {
            let path = self.directory.path().join("cap-gpui.pid");
            std::fs::write(&path, self.pid().to_string()).unwrap();
            path
        }
    }

    impl Drop for FakeCap {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn exited(child: &mut std::process::Child) -> bool {
        child.try_wait().unwrap().is_some()
    }

    #[test]
    fn a_pidfile_naming_a_process_that_is_not_cap_identifies_no_instance() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cap-gpui.pid");
        std::fs::write(&path, std::process::id().to_string()).unwrap();
        assert_eq!(windows_instance_pid(&path), None);

        let mut gone = std::process::Command::new("cmd")
            .args(["/C", "exit"])
            .spawn()
            .unwrap();
        let gone_pid = gone.id();
        gone.wait().unwrap();
        std::fs::write(&path, gone_pid.to_string()).unwrap();
        assert_eq!(windows_instance_pid(&path), None);

        std::fs::write(&path, "not a pid").unwrap();
        assert_eq!(windows_instance_pid(&path), None);
    }

    #[test]
    fn a_held_lock_with_no_identifiable_instance_is_reported() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cap-gpui.pid");
        std::fs::write(&path, std::process::id().to_string()).unwrap();
        let started = Instant::now();
        assert_eq!(hand_off_to_windows_instance(&path), Err(None));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn an_instance_that_never_answers_reopen_is_reported_instead_of_silently_activated() {
        let fake = FakeCap::start();
        let path = fake.pidfile();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        write_forwarding_endpoint(
            &path.with_extension("ipc"),
            ForwardingEndpoint {
                pid: fake.pid(),
                port: listener.local_addr().unwrap().port(),
                secret: 7,
            },
        )
        .unwrap();
        let started = Instant::now();
        assert_eq!(hand_off_to_windows_instance(&path), Err(Some(fake.pid())));
        assert!(started.elapsed() < Duration::from_secs(8));
        drop(listener);
    }

    #[test]
    fn an_instance_without_a_reopen_endpoint_or_window_is_reported() {
        let fake = FakeCap::start();
        let path = fake.pidfile();
        assert_eq!(hand_off_to_windows_instance(&path), Err(Some(fake.pid())));
    }

    #[test]
    fn an_instance_that_acknowledges_reopen_is_handed_off() {
        use std::io::{Read, Write};

        let fake = FakeCap::start();
        let path = fake.pidfile();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let secret = 0x5eed;
        write_forwarding_endpoint(
            &path.with_extension("ipc"),
            ForwardingEndpoint {
                pid: fake.pid(),
                port: listener.local_addr().unwrap().port(),
                secret,
            },
        )
        .unwrap();
        let responder = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut header = [0_u8; 12];
            stream.read_exact(&mut header).unwrap();
            assert_eq!(&header[..8], &u64::to_be_bytes(secret));
            assert_eq!(&header[8..], &0_u32.to_be_bytes());
            stream.write_all(&[REOPEN_ACK]).unwrap();
        });
        assert_eq!(hand_off_to_windows_instance(&path), Ok(()));
        responder.join().unwrap();
    }

    #[test]
    fn the_endpoint_identifies_an_instance_whose_pidfile_is_missing() {
        let fake = FakeCap::start();
        let path = fake.directory.path().join("cap-gpui.pid");
        assert_eq!(windows_instance_pid(&path), None);
        write_forwarding_endpoint(
            &path.with_extension("ipc"),
            ForwardingEndpoint {
                pid: fake.pid(),
                port: 1,
                secret: 1,
            },
        )
        .unwrap();
        assert_eq!(windows_instance_pid(&path), Some(fake.pid()));
        std::fs::write(&path, std::process::id().to_string()).unwrap();
        assert_eq!(windows_instance_pid(&path), Some(fake.pid()));
    }

    #[test]
    fn ending_an_unresponsive_instance_waits_for_it_to_exit() {
        let mut fake = FakeCap::start();
        assert!(windows_process_is_cap(fake.pid()));
        end_windows_process(fake.pid()).unwrap();
        assert!(exited(&mut fake.child));
        assert!(!windows_process_is_cap(fake.pid()));
    }

    fn launch_lock_name() -> String {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        format!(
            "Local\\CapGpuiLaunchTest-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    }

    #[test]
    fn a_second_launch_waits_until_the_first_releases_the_lock() {
        let name = launch_lock_name();
        let first = lock_windows_launch(&name).unwrap();
        let (acquired, waiting) = std::sync::mpsc::channel();
        let second = std::thread::spawn({
            let name = name.clone();
            move || {
                let lock = lock_windows_launch(&name).unwrap();
                acquired.send(()).unwrap();
                drop(lock);
            }
        });
        assert!(waiting.recv_timeout(Duration::from_millis(300)).is_err());
        drop(first);
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        second.join().unwrap();
    }

    #[test]
    fn a_launch_that_died_holding_the_lock_does_not_block_the_next() {
        let name = launch_lock_name();
        std::thread::spawn({
            let name = name.clone();
            move || std::mem::forget(lock_windows_launch(&name).unwrap())
        })
        .join()
        .unwrap();
        let (acquired, waiting) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let lock = lock_windows_launch(&name).unwrap();
            acquired.send(()).unwrap();
            drop(lock);
        });
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn a_launch_of_another_profile_never_waits() {
        let held = lock_windows_launch(&launch_lock_name()).unwrap();
        let other = launch_lock_name();
        let (acquired, waiting) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let lock = lock_windows_launch(&other).unwrap();
            acquired.send(()).unwrap();
            drop(lock);
        });
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(held);
    }

    #[test]
    fn ending_never_touches_a_process_that_is_not_cap() {
        let mut other = std::process::Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        end_windows_process(other.id()).unwrap();
        assert!(!exited(&mut other));
        other.kill().unwrap();
        other.wait().unwrap();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_takeover_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_hung_instance_is_ended_with_sigterm() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let process = LinuxProcess::open(child.id() as i32).unwrap();
        let started = Instant::now();
        assert!(end_linux_instance(&process));
        assert!(started.elapsed() < Duration::from_secs(3));
        child.wait().unwrap();
    }

    #[test]
    fn an_instance_that_ignores_sigterm_is_killed() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "trap '' TERM; while :; do sleep 1; done"])
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let process = LinuxProcess::open(child.id() as i32).unwrap();
        let started = Instant::now();
        assert!(end_linux_instance(&process));
        assert!(started.elapsed() >= Duration::from_secs(3));
        assert!(started.elapsed() < Duration::from_secs(6));
        child.wait().unwrap();
    }

    /// The pidfd keeps naming the original process: once it has exited, no
    /// signal can reach whatever later receives its pid.
    #[test]
    fn a_process_that_exits_during_the_prompt_is_never_signalled_again() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let process = LinuxProcess::open(child.id() as i32).unwrap();
        child.wait().unwrap();
        let error = process.signal(libc::SIGTERM).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
        assert!(end_linux_instance(&process));
    }

    /// A copy of `sleep` named like Cap, so `is_cap_gpui` accepts it.
    struct FakeCap(std::process::Child);

    impl FakeCap {
        fn start(directory: &Path, name: &str) -> Self {
            let image = directory.join(name).join("cap-gpui");
            std::fs::create_dir_all(image.parent().unwrap()).unwrap();
            std::fs::copy("/bin/sleep", &image).unwrap();
            // A test forking on another thread while the copy was open for
            // writing holds that descriptor until its exec, and exec fails
            // with ETXTBSY until then.
            let started = Instant::now();
            let child = loop {
                match std::process::Command::new(&image).arg("60").spawn() {
                    Ok(child) => break child,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                            && started.elapsed() < Duration::from_secs(5) =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("could not start the fake Cap: {error}"),
                }
            };
            let fake = Self(child);
            while !is_cap_gpui(fake.pid() as i32) {
                assert!(started.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(10));
            }
            fake
        }

        fn pid(&self) -> u32 {
            self.0.id()
        }

        fn running(&mut self) -> bool {
            self.0.try_wait().unwrap().is_none()
        }
    }

    impl Drop for FakeCap {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn unanswered(_: u32) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "no answer",
        ))
    }

    #[test]
    fn an_instance_that_already_exited_starts_a_new_one_without_asking() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cap-gpui.pid");
        let mut child = std::process::Command::new("true").spawn().unwrap();
        std::fs::write(&path, child.id().to_string()).unwrap();
        child.wait().unwrap();
        let launch = acquire_linux_instance(&path, unanswered, || panic!("asked")).unwrap();
        assert!(matches!(launch, LinuxLaunch::Start(_)));
    }

    #[test]
    fn a_responsive_instance_is_handed_off_without_asking() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cap-gpui.pid");
        let mut running = FakeCap::start(directory.path(), "running");
        std::fs::write(&path, running.pid().to_string()).unwrap();
        let launch = acquire_linux_instance(&path, |_| Ok(()), || panic!("asked")).unwrap();
        assert!(matches!(launch, LinuxLaunch::HandedOff));
        assert!(running.running());
    }

    #[test]
    fn a_cancelled_prompt_leaves_the_hung_instance_running() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cap-gpui.pid");
        let mut hung = FakeCap::start(directory.path(), "hung");
        std::fs::write(&path, hung.pid().to_string()).unwrap();
        let launch = acquire_linux_instance(&path, unanswered, || false).unwrap();
        assert!(matches!(launch, LinuxLaunch::Cancelled));
        assert!(hung.running());
    }

    #[test]
    fn invalid_launch_arguments_are_reported_without_quitting() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cap-gpui.pid");
        let mut running = FakeCap::start(directory.path(), "running");
        std::fs::write(&path, running.pid().to_string()).unwrap();
        let launch = acquire_linux_instance(
            &path,
            |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Too many forwarded Cap actions",
                ))
            },
            || panic!("asked"),
        );
        assert!(launch.is_err());
        assert!(running.running());
    }

    #[test]
    fn a_busy_instance_is_not_offered_for_quitting() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cap-gpui.pid");
        let mut busy = FakeCap::start(directory.path(), "busy");
        std::fs::write(&path, busy.pid().to_string()).unwrap();
        let launch = acquire_linux_instance(
            &path,
            |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "The activation queue is busy",
                ))
            },
            || panic!("asked"),
        );
        assert!(launch.is_err());
        assert!(busy.running());
    }

    #[test]
    fn a_confirmed_hung_instance_is_ended_and_this_launch_starts() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cap-gpui.pid");
        let mut hung = FakeCap::start(directory.path(), "hung");
        std::fs::write(&path, hung.pid().to_string()).unwrap();
        let mut asked = 0;
        let launch = acquire_linux_instance(&path, unanswered, || {
            asked += 1;
            true
        })
        .unwrap();
        assert!(matches!(launch, LinuxLaunch::Start(_)));
        assert_eq!(asked, 1);
        assert!(!hung.running());
    }

    /// The user confirms after the copy has started answering again: it is
    /// handed the launch instead of being ended.
    #[test]
    fn an_instance_that_recovers_during_the_prompt_is_kept() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cap-gpui.pid");
        let mut recovered = FakeCap::start(directory.path(), "recovered");
        std::fs::write(&path, recovered.pid().to_string()).unwrap();
        let answers = std::cell::Cell::new(false);
        let launch = acquire_linux_instance(
            &path,
            |pid| {
                if answers.get() {
                    Ok(())
                } else {
                    unanswered(pid)
                }
            },
            || {
                answers.set(true);
                true
            },
        );
        assert!(matches!(launch.unwrap(), LinuxLaunch::HandedOff));
        assert!(recovered.running());
    }

    /// Two launches meet the same hung copy. The second waits while the first
    /// holds the prompt, then hands off to the copy the first one started
    /// instead of starting a second one.
    #[test]
    fn a_second_launch_hands_off_to_the_copy_the_first_one_started() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cap-gpui.pid");
        let mut hung = FakeCap::start(directory.path(), "hung");
        let replacement = FakeCap::start(directory.path(), "replacement");
        std::fs::write(&path, hung.pid().to_string()).unwrap();

        let LinuxLaunch::Start(lock) = acquire_linux_instance(&path, unanswered, || true).unwrap()
        else {
            panic!("the first launch did not start");
        };
        assert!(!hung.running());

        let (sender, receiver) = std::sync::mpsc::channel();
        let second = {
            let path = path.clone();
            std::thread::spawn(move || {
                let launch = acquire_linux_instance(
                    &path,
                    |pid| {
                        sender.send(pid).unwrap();
                        Ok(())
                    },
                    || panic!("the second launch asked"),
                );
                matches!(launch, Ok(LinuxLaunch::HandedOff))
            })
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(!second.is_finished());
        std::fs::write(&path, replacement.pid().to_string()).unwrap();
        drop(lock);

        assert!(second.join().unwrap());
        assert_eq!(receiver.recv().unwrap(), replacement.pid());
    }
}

#[cfg(test)]
mod takeover_step_tests {
    use super::*;

    #[test]
    fn only_the_confirmed_process_is_ended_and_only_once() {
        assert_eq!(takeover_step(7, None, None), TakeoverStep::Ask);
        assert_eq!(takeover_step(7, Some(7), None), TakeoverStep::End);
        assert_eq!(takeover_step(8, Some(7), None), TakeoverStep::Ask);
        assert_eq!(takeover_step(7, Some(7), Some(7)), TakeoverStep::GiveUp);
        assert_eq!(takeover_step(8, Some(8), Some(7)), TakeoverStep::End);
    }
}
