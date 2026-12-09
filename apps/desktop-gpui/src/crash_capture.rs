//! Leaves evidence for every way this process can end, in files the Feedback
//! page's log upload already carries.
//!
//! 0.6.1 had none of it: the log file goes through a non-blocking queue, so a
//! panic's last lines died with the process, and a fault, an abort or a stack
//! overflow wrote nothing at all. Users saw Cap vanish during an export and
//! their uploaded logs ended mid-operation. This module adds:
//!
//! - a panic hook that writes the message, location, thread and backtrace
//!   straight to [`CRASH_FILE`] before anything else can fail;
//! - fatal signal handlers (Unix) and an unhandled-exception filter plus a
//!   stack-overflow handler (Windows) that append one line with what killed
//!   the process, using only calls that are safe at that point;
//! - stderr redirected into [`STDERR_FILE`] when no terminal is attached, which
//!   is where Rust reports a stack overflow and native libraries complain;
//! - a session marker, so the next launch logs that the previous one ended
//!   without a clean quit (a kill, an out-of-memory kill, or a crash no
//!   handler could see), whether camera background blur was running when it
//!   did, and which hardware video encoders were live.

use std::{
    fs::{File, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};

/// Appended to; read by `cap_utils::log_upload` under the log prefix.
pub const CRASH_FILE: &str = "cap-gpui.log.crashes";
/// Rewritten per session; the previous session's copy is kept beside it.
pub const STDERR_FILE: &str = "cap-gpui.log.stderr";
const PREVIOUS_STDERR_FILE: &str = "cap-gpui.log.stderr-previous";
const SESSION_FILE: &str = "cap-gpui.session";
/// A crash loop must not fill the disk.
const MAX_CRASH_FILE_BYTES: u64 = 512 * 1024;
/// A native library that keeps complaining must not either; the upload only
/// carries the tail.
const MAX_STDERR_FILE_BYTES: u64 = 8 * 1024 * 1024;

static CRASH_LOG: OnceLock<File> = OnceLock::new();
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// How the previous session ended, when it did not quit cleanly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UncleanEnd {
    /// A camera background blur session was alive, or ended within
    /// [`BLUR_DISARM_LINGER`], when the process died.
    pub blur_active: bool,
    /// Hardware video encoders that were open, or being opened, when the
    /// process died (FFmpeg names).
    pub hardware_encoders: Vec<String>,
    /// What the fault handler wrote, if the session died in a native crash it
    /// saw.
    pub native_crash: Option<NativeCrash>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeCrash {
    /// The faulting module's file name (Windows only); `None` when the
    /// address was in no loaded module or the platform does not record one.
    pub module: Option<String>,
}

#[cfg(any(test, all(debug_assertions, target_os = "linux")))]
pub(crate) fn trigger_test_fault() -> ! {
    // A Rust null dereference is undefined behavior. The faulting instruction must
    // live in Cap for module attribution, even inside the Linux signal handler.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    unsafe {
        std::arch::asm!("mov {0}, [{0}]", inout(reg) 0usize => _, options(nostack));
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        std::arch::asm!("ldr {0}, [{0}]", inout(reg) 0usize => _, options(nostack));
    }
    std::process::abort()
}

/// Call once, right after logging starts and before any other thread work.
/// The session itself starts in [`begin_session`].
pub fn install(logs_dir: &Path) {
    let _ = std::fs::create_dir_all(logs_dir);
    let crash_path = logs_dir.join(CRASH_FILE);
    if std::fs::metadata(&crash_path).is_ok_and(|metadata| metadata.len() > MAX_CRASH_FILE_BYTES) {
        let _ = std::fs::rename(&crash_path, logs_dir.join(format!("{CRASH_FILE}-previous")));
    }
    match OpenOptions::new()
        .create(true)
        .append(true)
        .open(&crash_path)
    {
        Ok(file) => {
            let _ = CRASH_LOG.set(file);
        }
        Err(error) => tracing::warn!(%error, "could not open the crash record file"),
    }
    install_panic_hook();
    native::install();
}

/// Call once this process holds the single-instance lock: a second launch
/// hands off and exits before it can touch the running instance's marker or
/// stderr file, so whatever marker is left belongs to a session that is gone.
pub fn begin_session(logs_dir: &Path) -> Option<UncleanEnd> {
    let previous = report_previous_session(logs_dir);
    capture_stderr(logs_dir);
    previous.map(|(marker, crash_log)| UncleanEnd {
        blur_active: marker_has_blur(&marker),
        hardware_encoders: marker_hardware_encoders(&marker),
        native_crash: previous_native_crash(&crash_log),
    })
}

pub fn mark_clean_exit() {
    if let Some(session) = lock_session().take() {
        let _ = std::fs::remove_file(&session.path);
    }
}

/// How long the marker keeps saying blur is active after the last blur
/// session ends. D3D12, DirectML and driver faults have been seen ending the
/// process tens of seconds after blur teardown, and disarming at once would
/// miss exactly those (the Tauri app's crash sentinel uses the same window).
const BLUR_DISARM_LINGER: Duration = Duration::from_secs(120);

/// Marks a camera background blur session as alive, for
/// `cap_camera_effects::set_blur_session_observer`. Nestable.
pub fn enter_blur_session() {
    if let Some(session) = lock_session().as_mut() {
        session.enter_blur();
    }
}

/// Ends one blur session; the marker disarms once [`BLUR_DISARM_LINGER`]
/// passes with no blur session alive.
pub fn exit_blur_session() {
    let Some(generation) = lock_session().as_mut().and_then(Session::exit_blur) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("cap-blur-disarm".into())
        .spawn(move || {
            std::thread::sleep(BLUR_DISARM_LINGER);
            if let Some(session) = lock_session().as_mut() {
                session.disarm_blur(generation);
            }
        });
}

/// Marks a hardware video encoder as live, for
/// `cap_enc_ffmpeg::hardware_crash::set_hardware_encoder_observer`. Nestable.
pub fn enter_hardware_encoder(name: &str) {
    if let Some(session) = lock_session().as_mut() {
        session.enter_encoder(name);
    }
}

pub fn exit_hardware_encoder(name: &str) {
    if let Some(session) = lock_session().as_mut() {
        session.exit_encoder(name);
    }
}

fn lock_session() -> std::sync::MutexGuard<'static, Option<Session>> {
    SESSION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Session {
    path: PathBuf,
    header: String,
    blur_depth: u32,
    /// Bumped on every enter and exit, so a scheduled disarm can tell that
    /// blur ran again after it was scheduled.
    blur_generation: u64,
    blur_armed: bool,
    /// Live hardware encoders and how many of each.
    encoders: Vec<(String, u32)>,
}

impl Session {
    fn create(path: PathBuf, header: String) -> Option<Self> {
        let session = Self {
            path,
            header,
            blur_depth: 0,
            blur_generation: 0,
            blur_armed: false,
            encoders: Vec::new(),
        };
        session.write().then_some(session)
    }

    fn write(&self) -> bool {
        let blur = if self.blur_armed { " blur=1" } else { "" };
        let encoders = if self.encoders.is_empty() {
            String::new()
        } else {
            let names: Vec<&str> = self
                .encoders
                .iter()
                .map(|(name, _)| name.as_str())
                .collect();
            format!(" hwenc={}", names.join(","))
        };
        std::fs::write(&self.path, format!("{}{blur}{encoders}\n", self.header)).is_ok()
    }

    fn enter_encoder(&mut self, name: &str) {
        match self.encoders.iter_mut().find(|(live, _)| live == name) {
            Some((_, count)) => *count += 1,
            None => {
                self.encoders.push((name.to_owned(), 1));
                self.write();
            }
        }
    }

    fn exit_encoder(&mut self, name: &str) {
        let Some(index) = self.encoders.iter().position(|(live, _)| live == name) else {
            return;
        };
        self.encoders[index].1 -= 1;
        if self.encoders[index].1 == 0 {
            self.encoders.remove(index);
            self.write();
        }
    }

    fn enter_blur(&mut self) {
        self.blur_depth += 1;
        self.blur_generation = self.blur_generation.wrapping_add(1);
        if !self.blur_armed {
            self.blur_armed = true;
            self.write();
        }
    }

    fn exit_blur(&mut self) -> Option<u64> {
        self.blur_depth = self.blur_depth.saturating_sub(1);
        self.blur_generation = self.blur_generation.wrapping_add(1);
        (self.blur_depth == 0 && self.blur_armed).then_some(self.blur_generation)
    }

    fn disarm_blur(&mut self, generation: u64) {
        if self.blur_generation == generation && self.blur_depth == 0 && self.blur_armed {
            self.blur_armed = false;
            self.write();
        }
    }
}

fn marker_has_blur(marker: &str) -> bool {
    marker.split_whitespace().any(|field| field == "blur=1")
}

fn marker_hardware_encoders(marker: &str) -> Vec<String> {
    marker
        .split_whitespace()
        .filter_map(|field| field.strip_prefix("hwenc="))
        .flat_map(|names| names.split(','))
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The crash the previous session's fault handler recorded, if any: the last
/// native crash line after the last "previous session ended" line, which the
/// launch after every unclean end writes.
fn previous_native_crash(crash_log: &str) -> Option<NativeCrash> {
    let since_last_report = crash_log
        .rfind(PREVIOUS_SESSION_ENDED)
        .and_then(|index| crash_log[index..].find('\n').map(|end| index + end))
        .map_or(crash_log, |end| &crash_log[end..]);
    let line = since_last_report
        .lines()
        .map(str::trim)
        .rfind(|line| line.starts_with("native crash:"))?;
    let module = line
        .rsplit_once(" in ")
        .and_then(|(_, module)| module.split_once("+0x"))
        .map(|(module, _)| module.to_owned())
        .filter(|module| !module.is_empty());
    Some(NativeCrash { module })
}

/// The previous session's crash lines, from the record and the copy
/// [`install`] set aside if the record had grown past its limit.
fn read_crash_log(logs_dir: &Path) -> String {
    const TAIL: u64 = 64 * 1024;
    let tail = |path: PathBuf| {
        use std::io::{Read as _, Seek as _, SeekFrom};
        let mut bytes = Vec::new();
        if let Ok(mut file) = File::open(path) {
            let length = file.metadata().map_or(0, |metadata| metadata.len());
            let _ = file.seek(SeekFrom::Start(length.saturating_sub(TAIL)));
            let _ = file.take(TAIL).read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    };
    tail(logs_dir.join(format!("{CRASH_FILE}-previous"))) + &tail(logs_dir.join(CRASH_FILE))
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn record(text: &str) {
    if let Some(mut file) = CRASH_LOG.get() {
        let _ = file.write_all(text.as_bytes());
    }
}

/// Written straight to the crash record: a failed launch exits before the
/// tracing queue drains.
pub fn record_startup_failure(error: &str) {
    record(&format!("{} startup failed: {error}\n", now()));
}

const PREVIOUS_SESSION_ENDED: &str = "previous session ended without a clean quit";

/// The previous session's marker and, when there is one, the crash record
/// as it stood before this launch reported it.
fn report_previous_session(logs_dir: &Path) -> Option<(String, String)> {
    let marker = logs_dir.join(SESSION_FILE);
    let previous = previous_session(std::fs::read_to_string(&marker).ok().as_deref())
        .map(|previous| (previous, read_crash_log(logs_dir)));
    if let Some((previous, _)) = &previous {
        tracing::error!(previous = %previous, "the previous Cap session ended without a clean quit");
        record(&format!("{} {PREVIOUS_SESSION_ENDED}: {previous}\n", now()));
    }
    let header = format!(
        "pid={} started={} version={}",
        std::process::id(),
        now(),
        env!("CARGO_PKG_VERSION")
    );
    *lock_session() = Session::create(marker, header);
    previous
}

/// The marker a session left behind, which only a clean quit removes.
fn previous_session(marker: Option<&str>) -> Option<String> {
    marker
        .map(str::trim)
        .filter(|marker| !marker.is_empty())
        .map(str::to_owned)
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|location| {
                format!(
                    "{}:{}:{}",
                    location.file(),
                    location.line(),
                    location.column()
                )
            })
            .unwrap_or_else(|| "<unknown>".into());
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|message| (*message).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".into());
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("<unnamed>").to_owned();
        let backtrace = std::backtrace::Backtrace::force_capture();
        // The file first: the tracing queue may never drain if this panic
        // takes the process down.
        record(&format!(
            "{} panic thread={thread} at {location}: {message}\n{backtrace}\n",
            now()
        ));
        tracing::error!(%thread, %location, %message, "panic");
        crate::startup::report_panic(&message, &location);
        previous(info);
    }));
}

/// When nothing reads stderr (launched from a dock, a desktop file or
/// Explorer), send it to a file the log upload includes.
fn capture_stderr(logs_dir: &Path) {
    use std::io::IsTerminal as _;
    if std::io::stderr().is_terminal() {
        return;
    }
    let path = logs_dir.join(STDERR_FILE);
    if path.exists() {
        let _ = std::fs::rename(&path, logs_dir.join(PREVIOUS_STDERR_FILE));
    }
    // Append mode, so writes land at the end again after a trim.
    let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    native::redirect_stderr(file);
    let _ = std::thread::Builder::new()
        .name("cap-stderr-limit".into())
        .spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(30));
                trim_if_over(&path, MAX_STDERR_FILE_BYTES);
            }
        });
}

fn trim_if_over(path: &Path, max: u64) -> bool {
    if !std::fs::metadata(path).is_ok_and(|metadata| metadata.len() > max) {
        return false;
    }
    OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.set_len(0))
        .is_ok()
}

#[cfg(unix)]
mod native {
    use std::{
        fs::File,
        mem::MaybeUninit,
        os::fd::{AsRawFd as _, IntoRawFd as _},
        sync::atomic::{AtomicI32, Ordering},
    };

    const SIGNALS: [libc::c_int; 6] = [
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGILL,
        libc::SIGFPE,
        libc::SIGABRT,
        libc::SIGTRAP,
    ];

    static CRASH_FD: AtomicI32 = AtomicI32::new(-1);
    static mut PREVIOUS: [MaybeUninit<libc::sigaction>; 6] = [const { MaybeUninit::uninit() }; 6];

    pub fn install() {
        let Some(file) = super::CRASH_LOG.get() else {
            return;
        };
        CRASH_FD.store(file.as_raw_fd(), Ordering::Release);
        for (index, signal) in SIGNALS.into_iter().enumerate() {
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = handler
                    as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void)
                    as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                let previous = (&raw mut PREVIOUS[index]).cast::<libc::sigaction>();
                libc::sigaction(signal, &action, previous);
            }
        }
    }

    pub fn redirect_stderr(file: File) {
        let fd = file.into_raw_fd();
        unsafe {
            libc::dup2(fd, libc::STDERR_FILENO);
            libc::close(fd);
        }
    }

    /// Async-signal-safe: fixed buffers and `write(2)` only. Restores the
    /// previous action (Rust's own stack-overflow reporter for SIGSEGV and
    /// SIGBUS) and returns, so the fault repeats into it, or re-raises an
    /// asynchronous signal like SIGABRT.
    extern "C" fn handler(
        signal: libc::c_int,
        info: *mut libc::siginfo_t,
        _context: *mut libc::c_void,
    ) {
        let mut line = Line::new();
        line.push(b"native crash: signal ");
        line.push_decimal(signal as u64);
        line.push(b" (");
        line.push(name(signal));
        line.push(b") fault address 0x");
        let address = if info.is_null() {
            0
        } else {
            fault_address(info)
        };
        line.push_hex(address);
        line.push(b" pid ");
        line.push_decimal(std::process::id() as u64);
        line.push(b"\n");
        let fd = CRASH_FD.load(Ordering::Acquire);
        if fd >= 0 {
            unsafe { libc::write(fd, line.bytes.as_ptr().cast(), line.len) };
        }
        unsafe {
            libc::write(libc::STDERR_FILENO, line.bytes.as_ptr().cast(), line.len);
            #[cfg(target_os = "linux")]
            faulting_module::write_line(_context, fd);
            if let Some(index) = SIGNALS.iter().position(|candidate| *candidate == signal) {
                let previous = (&raw const PREVIOUS[index]).cast::<libc::sigaction>();
                libc::sigaction(signal, previous, std::ptr::null_mut());
            }
            if signal == libc::SIGABRT || signal == libc::SIGTRAP {
                libc::raise(signal);
            }
        }
    }

    /// Linux: a second crash line naming the file the faulting instruction is
    /// in (`native crash: pc 0x... in libva.so.2+0x...`), so the next launch
    /// can blame a hardware video library or driver as Windows does from its
    /// exception record. The signal line is already written when this runs, so
    /// a failure here, a fault included, leaves the record as it was.
    ///
    /// Async-signal-safe: `open`, `read`, `close` and `write` only, integer
    /// formatting into fixed buffers, no allocation and no locks. The one
    /// read buffer is static and taken by the first crashing thread only. At
    /// most [`MAX_MAPS_BYTES`] of `/proc/self/maps` are read.
    #[cfg(target_os = "linux")]
    pub(super) mod faulting_module {
        use std::{
            ffi::CStr,
            sync::atomic::{AtomicBool, Ordering},
        };

        use super::Line;

        pub(super) const MAX_MAPS_BYTES: usize = 4 << 20;
        const NAME_BYTES: usize = 96;
        const READ_BYTES: usize = 4096;

        static TAKEN: AtomicBool = AtomicBool::new(false);
        static mut READ_BUFFER: [u8; READ_BYTES] = [0; READ_BYTES];

        /// Tests only: fault inside the lookup, as a broken `/proc` or a bug
        /// here would.
        #[cfg(test)]
        pub(in crate::crash_capture) static FAULT_IN_LOOKUP: AtomicBool = AtomicBool::new(false);

        pub(super) fn write_line(context: *mut libc::c_void, fd: libc::c_int) {
            let pc = program_counter(context);
            if pc == 0 || TAKEN.swap(true, Ordering::AcqRel) {
                return;
            }
            // SAFETY: `TAKEN` hands the buffer to one thread for the rest of
            // the process.
            let buffer = unsafe { &mut *(&raw mut READ_BUFFER) };
            let (Some(found), _) = find(c"/proc/self/maps", pc, buffer) else {
                return;
            };
            let mut line = Line::new();
            line.push(b"native crash: pc 0x");
            line.push_hex(pc);
            line.push(b" in ");
            line.push(found.name());
            line.push(b"+0x");
            line.push_hex(found.offset);
            line.push(b"\n");
            unsafe {
                if fd >= 0 {
                    libc::write(fd, line.bytes.as_ptr().cast(), line.len);
                }
                libc::write(libc::STDERR_FILENO, line.bytes.as_ptr().cast(), line.len);
            }
        }

        fn program_counter(context: *mut libc::c_void) -> u64 {
            if context.is_null() {
                return 0;
            }
            pc_of(unsafe { &*context.cast::<libc::ucontext_t>() })
        }

        #[cfg(target_arch = "x86_64")]
        fn pc_of(context: &libc::ucontext_t) -> u64 {
            context.uc_mcontext.gregs[libc::REG_RIP as usize] as u64
        }

        #[cfg(target_arch = "aarch64")]
        fn pc_of(context: &libc::ucontext_t) -> u64 {
            context.uc_mcontext.pc
        }

        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        fn pc_of(_: &libc::ucontext_t) -> u64 {
            0
        }

        /// The mapping holding `pc` in the maps file at `path`, and how many
        /// bytes were read to find it (never more than [`MAX_MAPS_BYTES`]).
        pub(super) fn find(path: &CStr, pc: u64, buffer: &mut [u8]) -> (Option<Found>, usize) {
            let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
            if fd < 0 {
                return (None, 0);
            }
            let mut scan = Scan::new(pc);
            let mut total = 0;
            let mut found = None;
            while total < MAX_MAPS_BYTES {
                let want = buffer.len().min(MAX_MAPS_BYTES - total);
                let count = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), want) };
                if count <= 0 {
                    break;
                }
                #[cfg(test)]
                if FAULT_IN_LOOKUP.load(Ordering::Relaxed) {
                    crate::crash_capture::trigger_test_fault()
                }
                let count = count as usize;
                total += count;
                found = scan.feed(&buffer[..count.min(buffer.len())]);
                if found.is_some() {
                    break;
                }
            }
            unsafe { libc::close(fd) };
            (found, total)
        }

        pub(super) struct Found {
            name: [u8; NAME_BYTES],
            name_len: usize,
            /// Offset of `pc` in the mapped file.
            pub(super) offset: u64,
        }

        impl Found {
            pub(super) fn name(&self) -> &[u8] {
                &self.name[..self.name_len]
            }
        }

        /// Reads `/proc/<pid>/maps` lines a byte at a time, keeping only the
        /// numbers and the path's last component (cut to [`NAME_BYTES`]).
        pub(super) struct Scan {
            pc: u64,
            field: u8,
            start: u64,
            end: u64,
            file_offset: u64,
            path_started: bool,
            is_file: bool,
            name: [u8; NAME_BYTES],
            name_len: usize,
        }

        impl Scan {
            pub(super) fn new(pc: u64) -> Self {
                Self {
                    pc,
                    field: 0,
                    start: 0,
                    end: 0,
                    file_offset: 0,
                    path_started: false,
                    is_file: false,
                    name: [0; NAME_BYTES],
                    name_len: 0,
                }
            }

            pub(super) fn feed(&mut self, bytes: &[u8]) -> Option<Found> {
                for &byte in bytes {
                    if byte == b'\n' {
                        let hit = self.is_file
                            && self.name_len > 0
                            && self.start <= self.pc
                            && self.pc < self.end;
                        if hit {
                            return Some(Found {
                                name: self.name,
                                name_len: self.name_len,
                                offset: (self.pc - self.start).wrapping_add(self.file_offset),
                            });
                        }
                        *self = Self::new(self.pc);
                        continue;
                    }
                    // start-end perms offset dev inode   path
                    match (self.field, byte) {
                        (0, b'-') => self.field = 1,
                        (0, _) => self.start = hex(self.start, byte),
                        (1, b' ') => self.field = 2,
                        (1, _) => self.end = hex(self.end, byte),
                        (2, b' ') => self.field = 3,
                        (3, b' ') => self.field = 4,
                        (3, _) => self.file_offset = hex(self.file_offset, byte),
                        (4, b' ') => self.field = 5,
                        (5, b' ') => self.field = 6,
                        (6, b' ') if !self.path_started => {}
                        (6, _) if !self.path_started => {
                            self.path_started = true;
                            self.is_file = byte == b'/';
                        }
                        (6, b'/') => self.name_len = 0,
                        (6, _) => {
                            if self.name_len < NAME_BYTES {
                                self.name[self.name_len] = byte;
                                self.name_len += 1;
                            }
                        }
                        _ => {}
                    }
                }
                None
            }
        }

        fn hex(value: u64, digit: u8) -> u64 {
            let nibble = match digit {
                b'0'..=b'9' => digit - b'0',
                b'a'..=b'f' => digit - b'a' + 10,
                b'A'..=b'F' => digit - b'A' + 10,
                _ => return value,
            };
            (value << 4) | u64::from(nibble)
        }

        #[cfg(test)]
        mod tests {
            use super::{MAX_MAPS_BYTES, Scan, find};

            const MAPS: &str = "\
55d0c0000000-55d0c0200000 r-xp 00001000 fd:01 1234                       /opt/Cap/cap-gpui
7f0000000000-7f0000021000 rw-p 00000000 00:00 0 
7f1000000000-7f1000080000 r-xp 00012000 fd:01 99    /usr/lib/x86_64-linux-gnu/libva.so.2.2000.0
7f2000000000-7f2000400000 r-xp 00000000 fd:01 98    /usr/lib/x86_64-linux-gnu/dri/iHD_drv_video.so (deleted)
7ffd00000000-7ffd00021000 rw-p 00000000 00:00 0                          [stack]
";

            fn name_at(pc: u64, chunk: usize) -> Option<(String, u64)> {
                let mut scan = Scan::new(pc);
                MAPS.as_bytes()
                    .chunks(chunk)
                    .find_map(|bytes| scan.feed(bytes))
                    .map(|found| {
                        (
                            String::from_utf8_lossy(found.name()).into_owned(),
                            found.offset,
                        )
                    })
            }

            #[test]
            fn maps_lines_name_the_file_and_offset_at_any_read_size() {
                for chunk in [1, 2, 7, 64, 4096] {
                    assert_eq!(
                        name_at(0x7f1000000010, chunk),
                        Some(("libva.so.2.2000.0".into(), 0x12010)),
                        "{chunk}"
                    );
                    assert_eq!(
                        name_at(0x55d0c01fffff, chunk),
                        Some(("cap-gpui".into(), 0x200fff))
                    );
                    assert_eq!(
                        name_at(0x7f2000000000, chunk),
                        Some(("iHD_drv_video.so (deleted)".into(), 0))
                    );
                    // Anonymous memory, the stack, and no mapping at all.
                    assert_eq!(name_at(0x7f0000000100, chunk), None);
                    assert_eq!(name_at(0x7ffd00000100, chunk), None);
                    assert_eq!(name_at(0x10, chunk), None);
                    // The end address is outside the mapping.
                    assert_eq!(name_at(0x7f1000080000, chunk), None);
                }
            }

            #[test]
            fn a_long_path_keeps_the_start_of_its_file_name() {
                let long = format!(
                    "7f00-7fff r-xp 00000000 fd:01 1 /{}/{}\n",
                    "d".repeat(4000),
                    "x".repeat(300)
                );
                let mut scan = Scan::new(0x7f10);
                let found = scan.feed(long.as_bytes()).unwrap();
                assert_eq!(found.name(), "x".repeat(96).as_bytes());
            }

            #[test]
            fn the_maps_read_is_bounded() {
                let mut buffer = [0u8; 4096];
                // An endless file stops at the limit.
                let (found, read) = find(c"/dev/zero", 0x1000, &mut buffer);
                assert!(found.is_none());
                assert_eq!(read, MAX_MAPS_BYTES);
                let (found, read) = find(c"/nonexistent/maps", 0x1000, &mut buffer);
                assert!(found.is_none());
                assert_eq!(read, 0);
            }

            #[test]
            fn this_process_maps_name_its_own_code() {
                let mut buffer = [0u8; 4096];
                let pc = this_process_maps_name_its_own_code as usize as u64;
                let (found, read) = find(c"/proc/self/maps", pc, &mut buffer);
                assert!(read > 0 && read <= MAX_MAPS_BYTES);
                let own = std::env::current_exe().unwrap();
                let own = own.file_name().unwrap().to_string_lossy().into_owned();
                let name = String::from_utf8_lossy(found.unwrap().name()).into_owned();
                assert_eq!(name, own[..own.len().min(96)]);
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn fault_address(info: *mut libc::siginfo_t) -> u64 {
        unsafe { (*info).si_addr() as usize as u64 }
    }

    #[cfg(target_os = "macos")]
    fn fault_address(info: *mut libc::siginfo_t) -> u64 {
        unsafe { (*info).si_addr as usize as u64 }
    }

    fn name(signal: libc::c_int) -> &'static [u8] {
        match signal {
            libc::SIGSEGV => b"SIGSEGV",
            libc::SIGBUS => b"SIGBUS",
            libc::SIGILL => b"SIGILL",
            libc::SIGFPE => b"SIGFPE",
            libc::SIGABRT => b"SIGABRT",
            libc::SIGTRAP => b"SIGTRAP",
            _ => b"signal",
        }
    }

    struct Line {
        bytes: [u8; 160],
        len: usize,
    }

    impl Line {
        fn new() -> Self {
            Self {
                bytes: [0; 160],
                len: 0,
            }
        }

        fn push(&mut self, text: &[u8]) {
            let room = self.bytes.len() - self.len;
            let count = text.len().min(room);
            self.bytes[self.len..self.len + count].copy_from_slice(&text[..count]);
            self.len += count;
        }

        fn push_decimal(&mut self, mut value: u64) {
            let mut digits = [0u8; 20];
            let mut count = 0;
            loop {
                digits[count] = b'0' + (value % 10) as u8;
                count += 1;
                value /= 10;
                if value == 0 {
                    break;
                }
            }
            digits[..count].reverse();
            self.push(&digits[..count]);
        }

        fn push_hex(&mut self, value: u64) {
            let mut digits = [0u8; 16];
            for (index, digit) in digits.iter_mut().enumerate() {
                let nibble = ((value >> ((15 - index) * 4)) & 0xF) as u8;
                *digit = if nibble < 10 {
                    b'0' + nibble
                } else {
                    b'a' + nibble - 10
                };
            }
            self.push(&digits);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::Line;

        #[test]
        fn crash_line_formats_without_allocating() {
            let mut line = Line::new();
            line.push(b"signal ");
            line.push_decimal(11);
            line.push(b" at 0x");
            line.push_hex(0xdead_beef);
            assert_eq!(&line.bytes[..line.len], b"signal 11 at 0x00000000deadbeef");
            line.push(&[b'x'; 400]);
            assert_eq!(line.len, line.bytes.len());
        }
    }
}

#[cfg(windows)]
mod native {
    use std::{
        fs::File,
        os::windows::io::{AsRawHandle as _, IntoRawHandle as _},
        sync::atomic::{AtomicPtr, Ordering},
    };
    use windows_sys::Win32::{
        Foundation::{EXCEPTION_STACK_OVERFLOW, HANDLE, HMODULE},
        Storage::FileSystem::WriteFile,
        System::{
            Console::{STD_ERROR_HANDLE, SetStdHandle},
            Diagnostics::Debug::{
                AddVectoredExceptionHandler, EXCEPTION_POINTERS, SetUnhandledExceptionFilter,
            },
            LibraryLoader::{
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameA,
                GetModuleHandleExA,
            },
        },
    };

    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    static CRASH_HANDLE: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    /// The filter installed before ours, which still gets the exception.
    static PREVIOUS_FILTER: std::sync::OnceLock<
        windows_sys::Win32::System::Diagnostics::Debug::LPTOP_LEVEL_EXCEPTION_FILTER,
    > = std::sync::OnceLock::new();

    pub fn install() {
        let Some(file) = super::CRASH_LOG.get() else {
            return;
        };
        CRASH_HANDLE.store(file.as_raw_handle(), Ordering::Release);
        unsafe {
            let _ = PREVIOUS_FILTER.set(SetUnhandledExceptionFilter(Some(unhandled)));
            // First in line, so the overflow is written before Rust's own
            // handler prints its message and aborts.
            AddVectoredExceptionHandler(1, Some(stack_overflow));
        }
    }

    unsafe extern "C" {
        fn _open_osfhandle(handle: isize, flags: i32) -> i32;
        fn _dup2(from: i32, to: i32) -> i32;
    }

    const O_APPEND: i32 = 0x0008;

    /// Rust and `GetStdHandle` callers follow the standard handle; native
    /// libraries writing `fprintf(stderr, ...)` go through the C runtime's
    /// descriptor 2, which needs its own redirect.
    pub fn redirect_stderr(file: File) {
        if let Ok(crt) = file.try_clone() {
            unsafe {
                let descriptor = _open_osfhandle(crt.into_raw_handle() as isize, O_APPEND);
                if descriptor >= 0 {
                    _dup2(descriptor, 2);
                }
            }
        }
        unsafe {
            SetStdHandle(STD_ERROR_HANDLE, file.into_raw_handle() as HANDLE);
        }
    }

    unsafe extern "system" fn unhandled(pointers: *const EXCEPTION_POINTERS) -> i32 {
        write_exception(b"native crash: unhandled exception 0x", pointers);
        match PREVIOUS_FILTER.get().copied().flatten() {
            Some(previous) => unsafe { previous(pointers) },
            None => EXCEPTION_CONTINUE_SEARCH,
        }
    }

    unsafe extern "system" fn stack_overflow(pointers: *mut EXCEPTION_POINTERS) -> i32 {
        let code = unsafe { pointers.as_ref().and_then(|p| p.ExceptionRecord.as_ref()) }
            .map(|record| record.ExceptionCode);
        if code == Some(EXCEPTION_STACK_OVERFLOW) {
            write_exception(b"native crash: stack overflow 0x", pointers);
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    /// Fixed buffers only; the faulting thread may have almost no stack left.
    fn write_exception(prefix: &[u8], pointers: *const EXCEPTION_POINTERS) {
        fn push(text: &[u8], line: &mut [u8; 400], len: &mut usize) {
            let count = text.len().min(line.len() - *len);
            line[*len..*len + count].copy_from_slice(&text[..count]);
            *len += count;
        }
        let mut line = [0u8; 400];
        let mut len = 0;
        push(prefix, &mut line, &mut len);
        let record = unsafe { pointers.as_ref().and_then(|p| p.ExceptionRecord.as_ref()) };
        let (code, address) = record
            .map(|record| {
                (
                    record.ExceptionCode as u32 as u64,
                    record.ExceptionAddress as usize,
                )
            })
            .unwrap_or((0, 0));
        push(&hex(code, 8)[..8], &mut line, &mut len);
        push(b" at 0x", &mut line, &mut len);
        push(&hex(address as u64, 16)[..16], &mut line, &mut len);
        let mut module: HMODULE = std::ptr::null_mut();
        let found = address != 0
            && unsafe {
                GetModuleHandleExA(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                        | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    address as *const u8,
                    &mut module,
                )
            } != 0;
        if found {
            let mut name = [0u8; 260];
            let name_len =
                unsafe { GetModuleFileNameA(module, name.as_mut_ptr(), name.len() as u32) }
                    as usize;
            let base = name[..name_len]
                .iter()
                .rposition(|byte| *byte == b'\\')
                .map_or(0, |index| index + 1);
            push(b" in ", &mut line, &mut len);
            push(&name[base..name_len], &mut line, &mut len);
            push(b"+0x", &mut line, &mut len);
            push(
                &hex((address - module as usize) as u64, 8)[..8],
                &mut line,
                &mut len,
            );
        }
        push(b"\r\n", &mut line, &mut len);
        let handle = CRASH_HANDLE.load(Ordering::Acquire);
        if !handle.is_null() {
            let mut written = 0u32;
            unsafe {
                WriteFile(
                    handle,
                    line.as_ptr(),
                    len as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
        }
    }

    fn hex(value: u64, width: usize) -> [u8; 16] {
        let mut digits = [b'0'; 16];
        for index in 0..16 {
            let nibble = ((value >> ((15 - index) * 4)) & 0xF) as u8;
            digits[index] = if nibble < 10 {
                b'0' + nibble
            } else {
                b'a' + nibble - 10
            };
        }
        let mut out = [0u8; 16];
        out[..width].copy_from_slice(&digits[16 - width..]);
        out
    }
}

#[cfg(test)]
mod marker_tests {
    use super::{
        NativeCrash, Session, marker_hardware_encoders, marker_has_blur, previous_native_crash,
        previous_session, trim_if_over,
    };
    use std::io::Write as _;

    #[test]
    fn any_marker_left_behind_is_an_unclean_end() {
        let marker = "pid=41 started=2026-10-25T00:00:00.000Z version=0.6.1";
        assert_eq!(previous_session(None), None);
        assert_eq!(previous_session(Some(" \n")), None);
        assert_eq!(previous_session(Some(marker)), Some(marker.into()));
        assert_eq!(
            previous_session(Some(&format!("{marker}\n"))),
            Some(marker.into())
        );
    }

    #[test]
    fn the_marker_says_blur_while_a_session_lives_and_until_the_linger_passes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(super::SESSION_FILE);
        let header = "pid=41 started=2026-10-25T00:00:00.000Z version=0.6.1".to_string();
        let mut session = Session::create(path.clone(), header).unwrap();
        let blur = || marker_has_blur(&std::fs::read_to_string(&path).unwrap());
        assert!(!blur());

        // The camera preview and the editor overlap.
        session.enter_blur();
        session.enter_blur();
        assert!(blur());
        assert_eq!(session.exit_blur(), None);
        let generation = session
            .exit_blur()
            .expect("the last session schedules a disarm");
        assert!(blur(), "stays armed through the linger");

        // Blur started again before the disarm ran: the stale disarm does nothing.
        session.enter_blur();
        session.disarm_blur(generation);
        assert!(blur());
        let generation = session.exit_blur().unwrap();
        session.disarm_blur(generation);
        assert!(!blur());
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with("pid=41 started=")
        );
    }

    #[test]
    fn only_an_armed_marker_reads_as_blur() {
        assert!(marker_has_blur("pid=1 started=x version=0.6.2 blur=1"));
        assert!(!marker_has_blur("pid=1 started=x version=0.6.2"));
        assert!(!marker_has_blur("pid=1 started=x version=0.6.2 blur=10"));
    }

    #[test]
    fn the_marker_names_live_hardware_encoders_until_they_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(super::SESSION_FILE);
        let header = "pid=41 started=2026-10-25T00:00:00.000Z version=0.6.2".to_string();
        let mut session = Session::create(path.clone(), header).unwrap();
        let live = || marker_hardware_encoders(&std::fs::read_to_string(&path).unwrap());
        assert!(live().is_empty());

        // Screen and camera on Media Foundation, then NVENC's self-test.
        session.enter_encoder("h264_mf");
        session.enter_encoder("h264_mf");
        session.enter_encoder("h264_nvenc");
        assert_eq!(live(), ["h264_mf", "h264_nvenc"]);
        session.exit_encoder("h264_nvenc");
        session.exit_encoder("h264_mf");
        assert_eq!(live(), ["h264_mf"]);
        session.enter_blur();
        assert!(marker_has_blur(&std::fs::read_to_string(&path).unwrap()));
        assert_eq!(live(), ["h264_mf"]);
        session.exit_encoder("h264_mf");
        session.exit_encoder("h264_mf");
        assert!(live().is_empty());
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with("pid=41 started=")
        );
    }

    #[test]
    fn only_the_previous_sessions_native_crash_is_read() {
        let intel = "native crash: unhandled exception 0xc0000005 at 0x00007ffda598ccd0 in mfx_mft_h264ve_64.dll+0x0013ccd0\r\n";
        let reported = "2026-11-01T14:54:57.910Z previous session ended without a clean quit: pid=13204 started=2026-11-01T14:53:29.189Z version=0.6.2\n";
        let mfx = Some(NativeCrash {
            module: Some("mfx_mft_h264ve_64.dll".into()),
        });

        assert_eq!(previous_native_crash(""), None);
        assert_eq!(previous_native_crash(intel), mfx);
        // Already reported by the launch after it: not this session's.
        assert_eq!(previous_native_crash(&format!("{intel}{reported}")), None);
        assert_eq!(
            previous_native_crash(&format!("{intel}{reported}{intel}")),
            mfx
        );
        // A panic is not a native crash; a fault outside any module has none.
        assert_eq!(
            previous_native_crash(&format!(
                "{reported}2026-11-01T15:00:00.000Z panic thread=main at x.rs:1:1: boom\n"
            )),
            None
        );
        assert_eq!(
            previous_native_crash(
                "native crash: unhandled exception 0xc0000005 at 0x0000000000000010\r\n"
            ),
            Some(NativeCrash { module: None })
        );
        assert_eq!(
            previous_native_crash(
                "native crash: signal 11 (SIGSEGV) fault address 0x0000000000000000 pid 7\n"
            ),
            Some(NativeCrash { module: None })
        );
        // Linux adds the faulting file on a second line.
        assert_eq!(
            previous_native_crash(
                "native crash: signal 11 (SIGSEGV) fault address 0x0000000000000008 pid 7\n\
                 native crash: pc 0x00007875aa99e9eb in libva.so.2+0x00000000000079eb\n"
            ),
            Some(NativeCrash {
                module: Some("libva.so.2".into())
            })
        );
    }

    #[test]
    fn hardware_encoders_are_read_from_the_marker() {
        assert!(marker_hardware_encoders("pid=1 started=x version=0.6.2 blur=1").is_empty());
        assert_eq!(
            marker_hardware_encoders("pid=1 started=x version=0.6.2 hwenc=h264_mf"),
            ["h264_mf"]
        );
        assert_eq!(
            marker_hardware_encoders("pid=1 started=x version=0.6.2 blur=1 hwenc=h264_mf,h264_qsv"),
            ["h264_mf", "h264_qsv"]
        );
    }

    /// The writer keeps its handle open across a trim and must keep writing
    /// at the new end, not at its old offset.
    #[test]
    fn stderr_trims_once_over_the_limit_and_keeps_appending() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(super::STDERR_FILE);
        let mut writer = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        writer.write_all(&[b'x'; 64]).unwrap();
        assert!(!trim_if_over(&path, 100));
        writer.write_all(&[b'x'; 64]).unwrap();
        assert!(trim_if_over(&path, 100));
        writer.write_all(b"after the trim\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after the trim\n");
    }
}

/// Each case runs in a child copy of this test binary, because the handlers
/// are process-wide and the child has to actually die.
#[cfg(test)]
mod process_tests {
    use std::{path::Path, process::Command};

    const CHILD: &str = "CAP_CRASH_CAPTURE_CHILD";
    const LOGS: &str = "CAP_CRASH_CAPTURE_LOGS";
    #[cfg(target_os = "linux")]
    const LIBVA_MISSING: i32 = 42;

    fn child(kind: &str) -> bool {
        if std::env::var(CHILD).as_deref() != Ok(kind) {
            return false;
        }
        let logs = std::env::var(LOGS).unwrap();
        super::install(Path::new(&logs));
        super::begin_session(Path::new(&logs));
        match kind {
            "fault" => super::trigger_test_fault(),
            "overflow" => {
                #[allow(unconditional_recursion)]
                fn recurse(depth: u64) -> u64 {
                    let frame = [depth; 512];
                    std::hint::black_box(&frame);
                    recurse(depth + 1) + frame[0]
                }
                std::hint::black_box(recurse(0));
            }
            "panic" => panic!("crash capture test panic"),
            #[cfg(target_os = "linux")]
            "abort" => std::process::abort(),
            #[cfg(target_os = "linux")]
            "lookup-fault" => {
                super::native::faulting_module::FAULT_IN_LOOKUP
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                super::trigger_test_fault()
            }
            #[cfg(target_os = "linux")]
            "libva-fault" => unsafe {
                let libva = libc::dlopen(c"libva.so.2".as_ptr(), libc::RTLD_NOW);
                if libva.is_null() {
                    std::process::exit(LIBVA_MISSING);
                }
                let initialize: unsafe extern "C" fn(
                    *mut libc::c_void,
                    *mut libc::c_int,
                    *mut libc::c_int,
                ) -> libc::c_int =
                    std::mem::transmute(libc::dlsym(libva, c"vaInitialize".as_ptr()));
                let (mut major, mut minor) = (0, 0);
                // Not a VADisplay: libva reads through it and faults.
                initialize(8 as *mut libc::c_void, &mut major, &mut minor);
            },
            "blur-fault" => {
                super::enter_blur_session();
                super::trigger_test_fault()
            }
            "native-stderr" => {
                let line = b"written by native code\n";
                #[cfg(unix)]
                unsafe {
                    libc::write(2, line.as_ptr().cast(), line.len());
                }
                #[cfg(windows)]
                unsafe {
                    unsafe extern "C" {
                        fn _write(descriptor: i32, buffer: *const u8, count: u32) -> i32;
                    }
                    _write(2, line.as_ptr(), line.len() as u32);
                }
                std::process::exit(0);
            }
            _ => {}
        }
        true
    }

    struct Died {
        crashes: String,
        stderr: String,
        captured_stderr: String,
        session: String,
        success: bool,
        #[cfg(target_os = "linux")]
        signal: Option<i32>,
    }

    fn run(test: &str, kind: &str) -> Died {
        let logs = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([test, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, kind)
            .env(LOGS, logs.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .output()
            .unwrap();
        let read = |name: &str| std::fs::read_to_string(logs.path().join(name)).unwrap_or_default();
        Died {
            crashes: read(super::CRASH_FILE),
            stderr: read(super::STDERR_FILE) + &String::from_utf8_lossy(&status.stderr),
            captured_stderr: read(super::STDERR_FILE),
            session: read(super::SESSION_FILE),
            success: status.status.success(),
            #[cfg(target_os = "linux")]
            signal: std::os::unix::process::ExitStatusExt::signal(&status.status),
        }
    }

    #[test]
    fn a_memory_fault_is_recorded_and_still_kills_the_process() {
        if child("fault") {
            return;
        }
        let died = run(
            "crash_capture::process_tests::a_memory_fault_is_recorded_and_still_kills_the_process",
            "fault",
        );
        assert!(!died.success);
        #[cfg(unix)]
        assert!(
            died.crashes.contains("SIGSEGV") || died.crashes.contains("SIGBUS"),
            "{}",
            died.crashes
        );
        #[cfg(windows)]
        assert!(
            died.crashes.contains("unhandled exception 0xc0000005"),
            "{}",
            died.crashes
        );
    }

    /// What the next launch reads to keep blur off after a blur crash.
    #[test]
    fn a_crash_during_blur_is_blamed_on_blur_next_launch() {
        if child("blur-fault") {
            return;
        }
        let died = run(
            "crash_capture::process_tests::a_crash_during_blur_is_blamed_on_blur_next_launch",
            "blur-fault",
        );
        assert!(!died.success);
        let marker = super::previous_session(Some(&died.session)).expect("an unclean marker");
        assert!(super::marker_has_blur(&marker), "{marker}");
    }

    /// What a native library prints through the C runtime's stderr.
    #[test]
    fn native_stderr_writes_reach_the_captured_file() {
        if child("native-stderr") {
            return;
        }
        let died = run(
            "crash_capture::process_tests::native_stderr_writes_reach_the_captured_file",
            "native-stderr",
        );
        assert!(died.success);
        assert!(
            died.captured_stderr.contains("written by native code"),
            "{}",
            died.stderr
        );
    }

    /// Rust's own overflow report must survive: the handler chains to it.
    #[test]
    fn a_stack_overflow_is_recorded_and_rust_still_reports_it() {
        if child("overflow") {
            return;
        }
        let died = run(
            "crash_capture::process_tests::a_stack_overflow_is_recorded_and_rust_still_reports_it",
            "overflow",
        );
        assert!(!died.success);
        #[cfg(unix)]
        assert!(
            died.crashes.contains("native crash: signal"),
            "{}",
            died.crashes
        );
        #[cfg(windows)]
        assert!(
            died.crashes.contains("stack overflow 0xc00000fd"),
            "{}",
            died.crashes
        );
        assert!(
            died.stderr.contains("overflowed its stack"),
            "{}",
            died.stderr
        );
    }

    #[test]
    fn a_panic_is_written_before_the_process_ends() {
        if child("panic") {
            return;
        }
        let died = run(
            "crash_capture::process_tests::a_panic_is_written_before_the_process_ends",
            "panic",
        );
        assert!(!died.success);
        assert!(
            died.crashes.contains("crash capture test panic"),
            "{}",
            died.crashes
        );
        assert!(
            died.crashes.contains("crash_capture.rs"),
            "{}",
            died.crashes
        );
    }

    /// The record and what the next launch reads from it, on Linux.
    #[cfg(target_os = "linux")]
    fn linux_crash(test: &str, kind: &str) -> (Died, Option<String>) {
        let died = run(&format!("crash_capture::process_tests::{test}"), kind);
        println!("--- {kind}\n{}", died.crashes);
        let module = super::previous_native_crash(&died.crashes).and_then(|crash| crash.module);
        (died, module)
    }

    #[cfg(target_os = "linux")]
    fn signal_lines(crashes: &str) -> Vec<&str> {
        crashes
            .lines()
            .filter(|line| line.starts_with("native crash: signal "))
            .collect()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_a_fault_names_the_file_it_happened_in() {
        if child("fault") {
            return;
        }
        let (died, module) = linux_crash("linux_a_fault_names_the_file_it_happened_in", "fault");
        assert_eq!(died.signal, Some(libc::SIGSEGV));
        assert_eq!(signal_lines(&died.crashes).len(), 1, "{}", died.crashes);
        let own = std::env::current_exe().unwrap();
        let own = own.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(module.as_deref(), Some(&own[..own.len().min(96)]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_an_abort_is_recorded_in_the_c_library() {
        if child("abort") {
            return;
        }
        let (died, module) = linux_crash("linux_an_abort_is_recorded_in_the_c_library", "abort");
        assert_eq!(died.signal, Some(libc::SIGABRT));
        assert!(
            signal_lines(&died.crashes)[0].starts_with("native crash: signal 6 (SIGABRT)"),
            "{}",
            died.crashes
        );
        let module = module.unwrap();
        assert!(module.starts_with("libc.so"), "{module}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_a_fault_inside_libva_names_libva() {
        if child("libva-fault") {
            return;
        }
        let (died, module) = linux_crash("linux_a_fault_inside_libva_names_libva", "libva-fault");
        if died.signal.is_none() {
            eprintln!("libva.so.2 is not installed here; skipping");
            return;
        }
        assert_eq!(died.signal, Some(libc::SIGSEGV));
        // The mapped file, not the soname link: libva.so.2.<version>.
        let module = module.unwrap_or_default();
        assert!(module.starts_with("libva.so.2"), "{}", died.crashes);
    }

    /// A fault inside the module lookup leaves the one line the handler
    /// wrote before it, exactly as before the lookup existed, and the process
    /// still dies of the original signal.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_a_fault_in_the_module_lookup_keeps_the_signal_line() {
        if child("lookup-fault") {
            return;
        }
        let (died, module) = linux_crash(
            "linux_a_fault_in_the_module_lookup_keeps_the_signal_line",
            "lookup-fault",
        );
        assert_eq!(died.signal, Some(libc::SIGSEGV));
        let lines: Vec<&str> = died.crashes.lines().collect();
        assert_eq!(lines.len(), 1, "{}", died.crashes);
        assert!(
            lines[0].starts_with(
                "native crash: signal 11 (SIGSEGV) fault address 0x0000000000000000 pid "
            ),
            "{}",
            died.crashes
        );
        assert_eq!(module, None);
        assert!(super::previous_native_crash(&died.crashes).is_some());
    }
}
