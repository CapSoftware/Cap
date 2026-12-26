use super::{
    LinuxInstanceIdentity, linux_instance_identity, linux_peer, linux_reopen_address, pidfile,
};
use crate::i18n::tr;
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        linux::net::SocketAddrExt,
        unix::{
            fs::{MetadataExt, OpenOptionsExt},
            net::{SocketAddr, UnixListener, UnixStream},
        },
    },
    time::Duration,
};

const REQUEST_CODE: u8 = 8;
const CANCEL: u8 = 3;
const STOP: u8 = 6;
const ACK: u8 = 7;

pub(crate) struct ReviewReply {
    pub(crate) confirmed: bool,
    stream: UnixStream,
}

impl ReviewReply {
    pub(crate) fn acknowledge(mut self) -> io::Result<()> {
        self.stream.write_all(&[ACK])
    }
}

fn address(owner: LinuxInstanceIdentity) -> Option<SocketAddr> {
    let activation = linux_reopen_address(&pidfile(), owner).ok()?;
    SocketAddr::from_abstract_name(
        [
            b"review-stop-v2-".as_slice(),
            activation.as_abstract_name()?,
        ]
        .concat(),
    )
    .ok()
}

fn same_binary(pid: u32) -> Option<LinuxInstanceIdentity> {
    let identity = linux_instance_identity(pid).ok()?;
    let mut ours = File::open("/proc/self/exe").ok()?;
    let mut theirs = File::open(format!("/proc/{pid}/exe")).ok()?;
    let a = ours.metadata().ok()?;
    let b = theirs.metadata().ok()?;
    if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
        // Each AppImage launch can mount the same binary on a different device.
        let appdir = std::path::PathBuf::from(std::env::var_os("APPDIR")?);
        if a.len() != b.len()
            || !cap_utils::linux_package::executable_in_appdir(
                &std::env::current_exe().ok()?,
                &appdir,
            )
        {
            return None;
        }
        let mut left = vec![0; 65536];
        let mut right = vec![0; left.len()];
        loop {
            let n = ours.read(&mut left).ok()?;
            if n == 0 {
                break;
            }
            theirs.read_exact(&mut right[..n]).ok()?;
            if left[..n] != right[..n] {
                return None;
            }
        }
    }
    (linux_instance_identity(pid).ok()? == identity).then_some(identity)
}

fn code_value(digits: &[u8]) -> Option<u32> {
    if digits.len() != 8 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(
        digits
            .iter()
            .fold(0, |n, digit| n * 10 + u32::from(digit - b'0')),
    )
}

fn decision(expected: u32, packet: &[u8]) -> Option<bool> {
    let (code, action) = packet.split_first_chunk::<4>()?;
    if u32::from_be_bytes(*code) != expected {
        return None;
    }
    match action {
        [STOP] => Some(true),
        [CANCEL] => Some(false),
        _ => None,
    }
}

pub(crate) async fn review(code: &str, executor: &gpui::BackgroundExecutor) -> Option<ReviewReply> {
    let expected = code_value(code.as_bytes())?;
    let addr = executor
        .spawn(async { address(linux_instance_identity(std::process::id()).ok()?) })
        .await?;
    let listener = UnixListener::bind_addr(&addr).ok()?;
    listener.set_nonblocking(true).ok()?;
    let tick = Duration::from_millis(50);
    let (mut stream, peer) = loop {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Ok(cred) = linux_peer(&stream)
                    && let Some(peer) = executor
                        .spawn(async move { same_binary(cred.pid as u32) })
                        .await
                {
                    break (stream, peer);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => return None,
        }
        executor.timer(tick).await;
    };
    drop(listener);
    stream.set_nonblocking(true).ok()?;
    let _keyboard = cap_recording::cursor::hide_keyboard_input();
    stream.write_all(&[REQUEST_CODE]).ok()?;
    let mut packet = [0; 6];
    let mut n = 0;
    while n < 5 {
        match stream.read(&mut packet[n..]) {
            Ok(0) => return None,
            Ok(size) => n += size,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => executor.timer(tick).await,
            Err(_) => return None,
        }
    }
    let confirmed = decision(expected, &packet[..n])?;
    if executor.spawn(async move { same_binary(peer.pid) }).await? != peer
        || !matches!(stream.read(&mut [0]), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
    {
        return None;
    }
    Some(ReviewReply { confirmed, stream })
}

fn foreground(fd: i32) -> bool {
    let mut attrs = std::mem::MaybeUninit::uninit();
    unsafe {
        libc::tcgetpgrp(fd) == libc::getpgrp()
            && libc::tcgetattr(fd, attrs.as_mut_ptr()) == 0
            && attrs.assume_init().c_lflag & libc::ICANON != 0
    }
}

struct PendingInput(i32);

impl Drop for PendingInput {
    fn drop(&mut self) {
        // A short read can otherwise leave the rest of a pasted command for the shell.
        if foreground(self.0) {
            unsafe { libc::tcflush(self.0, libc::TCIFLUSH) };
        }
    }
}

struct HiddenInput {
    fd: i32,
    original: libc::termios,
    mask: libc::sigset_t,
    interrupt: OwnedFd,
}

impl HiddenInput {
    fn new(fd: i32) -> Option<Self> {
        // Wait for terminal interrupts alongside input. Restore echo before delivering them.
        unsafe {
            let mut signals = std::mem::zeroed();
            libc::sigemptyset(&mut signals);
            for signal in [
                libc::SIGINT,
                libc::SIGQUIT,
                libc::SIGTSTP,
                libc::SIGTERM,
                libc::SIGHUP,
            ] {
                libc::sigaddset(&mut signals, signal);
            }
            let interrupt = libc::signalfd(-1, &signals, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK);
            if interrupt < 0 {
                return None;
            }
            let interrupt = OwnedFd::from_raw_fd(interrupt);
            let mut original = std::mem::zeroed();
            let mut mask = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut original) != 0
                || libc::pthread_sigmask(libc::SIG_BLOCK, &signals, &mut mask) != 0
            {
                return None;
            }
            let guard = Self {
                fd,
                original,
                mask,
                interrupt,
            };
            let mut hidden = original;
            hidden.c_lflag &= !(libc::ECHO | libc::ECHONL);
            if libc::tcsetattr(fd, libc::TCSANOW, &hidden) != 0 {
                return None;
            }
            Some(guard)
        }
    }
}

impl Drop for HiddenInput {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSAFLUSH, &self.original);
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.mask, std::ptr::null_mut());
        }
    }
}

fn prompt(tty: &mut File, stream: &UnixStream, question: &str, secret: bool) -> Option<Vec<u8>> {
    let fd = tty.as_raw_fd();
    let hidden = if secret {
        Some(HiddenInput::new(fd)?)
    } else {
        None
    };
    let signal = hidden
        .as_ref()
        .map_or(-1, |guard| guard.interrupt.as_raw_fd());
    let mut fds = [fd, stream.as_raw_fd(), signal].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    if !foreground(fd) || unsafe { libc::poll(fds.as_mut_ptr(), 3, 0) } != 0 {
        return None;
    }
    writeln!(tty, "{question}\n[CANCEL] {}", tr::common::cancel()).ok()?;
    // Canonical mode hides an unfinished line from poll until Enter is pressed.
    if unsafe { libc::tcflush(fd, libc::TCIFLUSH) } != 0 {
        return None;
    }
    tty.write_all(b"> ").ok()?;
    if unsafe { libc::poll(fds.as_mut_ptr(), 3, 60_000) } != 1
        || fds[0].revents != libc::POLLIN
        || !foreground(fd)
    {
        return None;
    }
    let mut line = vec![0; 16];
    let n = tty.read(&mut line).ok()?;
    line.truncate(n);
    if unsafe { libc::poll(&mut fds[0], 1, 0) } != 0 {
        return None;
    }
    drop(hidden);
    if secret {
        tty.write_all(b"\n").ok()?;
    }
    Some(line)
}

fn connect() -> Option<UnixStream> {
    let owner = linux_instance_identity(super::running_linux_instance(&pidfile())?).ok()?;
    let stream = UnixStream::connect_addr(&address(owner)?).ok()?;
    if linux_peer(&stream).ok()?.pid as u32 != owner.pid || same_binary(owner.pid)? != owner {
        return None;
    }
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .ok()?;
    Some(stream)
}

fn interact() -> Option<()> {
    if !io::stdin().is_terminal() || !foreground(libc::STDIN_FILENO) {
        return None;
    }
    let mut tty = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open("/dev/tty")
        .ok()?;
    // The helper exits immediately on return, even if a saturated socket blocks connect.
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let connection = std::thread::Builder::new()
        .spawn(move || {
            let _ = tx.send(connect());
        })
        .ok()?;
    let mut stream = rx.recv_timeout(Duration::from_secs(10)).ok()??;
    connection.join().ok()?;
    let mut mode = [0];
    stream.read_exact(&mut mode).ok()?;
    let _pending = PendingInput(tty.as_raw_fd());
    crate::i18n::init(None);
    if mode != [REQUEST_CODE] {
        return None;
    }
    use tr::main::link_stop;
    let line = prompt(
        &mut tty,
        &stream,
        tr::url_api::settings::linux_stop_code_prompt(),
        true,
    )?;
    let code = code_value(line.strip_suffix(b"\n")?)?;
    let text = format!(
        "{}\n{}\n[STOP] {}",
        link_stop::title(),
        link_stop::message(),
        link_stop::stop()
    );
    let action = match prompt(&mut tty, &stream, &text, false)?.as_slice() {
        b"STOP\n" => STOP,
        b"CANCEL\n" => CANCEL,
        _ => return None,
    };
    let mut packet = [0; 5];
    packet[..4].copy_from_slice(&code.to_be_bytes());
    packet[4] = action;
    stream.write_all(&packet).ok()?;
    let mut ack = [0];
    stream.read_exact(&mut ack).ok()?;
    (ack == [ACK]).then_some(())
}

fn invocation(mut args: impl Iterator<Item = OsString>) -> Option<bool> {
    let first = args.next()?;
    if first == "--review-stop" {
        return Some(args.next().is_none());
    }
    std::iter::once(first)
        .chain(args)
        .any(|arg| arg == "--review-stop" || arg.as_encoded_bytes().starts_with(b"--review-stop="))
        .then_some(false)
}

pub(crate) fn run_from_args() -> Option<i32> {
    if !invocation(std::env::args_os().skip(1))? {
        return Some(2);
    }
    Some(if interact().is_some() { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_requires_the_exact_interactive_invocation() {
        let check = |args: &[&str]| invocation(args.iter().map(OsString::from));
        assert_eq!(check(&[]), None);
        assert_eq!(check(&["cap-desktop://action?value=--review-stop"]), None);
        assert_eq!(check(&["--review-stop"]), Some(true));
        assert_eq!(check(&["--review-stop=yes"]), Some(false));
        assert_eq!(check(&["--review-stop", "--yes"]), Some(false));
        assert_eq!(check(&["cap://action", "--review-stop"]), Some(false));
        assert_eq!(check(&["--review-stop", "cap://action"]), Some(false));
    }

    #[test]
    fn a_single_exact_code_and_explicit_decision_are_required() {
        let code = code_value(b"00123456").unwrap();
        for invalid in [
            b"0123456".as_slice(),
            b"123456789",
            b" 1234567",
            b"1234567a",
        ] {
            assert_eq!(code_value(invalid), None);
        }
        let mut packet = [0; 6];
        packet[..4].copy_from_slice(&code.to_be_bytes());
        for byte in u8::MIN..=u8::MAX {
            packet[4] = byte;
            assert_eq!(decision(code, &packet[..5]) == Some(true), byte == STOP);
            assert_eq!(decision(code, &packet[..5]) == Some(false), byte == CANCEL);
            assert_eq!(decision(code + 1, &packet[..5]), None);
            assert_eq!(decision(code, &packet), None);
            assert_eq!(decision(code, &packet[..4]), None);
        }
    }

    #[test]
    fn dropping_a_pending_reply_does_not_acknowledge_it() {
        for acknowledge in [false, true] {
            let (stream, mut client) = UnixStream::pair().unwrap();
            let reply = ReviewReply {
                confirmed: true,
                stream,
            };
            assert!(reply.confirmed);
            if acknowledge {
                reply.acknowledge().unwrap();
            } else {
                drop(reply);
            }
            let mut received = Vec::new();
            client.read_to_end(&mut received).unwrap();
            assert_eq!(received, if acknowledge { vec![ACK] } else { vec![] });
        }
    }
}
