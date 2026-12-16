//! Launches a capture helper with `posix_spawn`: stdin and stdout are pipes,
//! stderr is shared, and no other descriptor of the pipeline process (its
//! recording sockets and pipes) reaches the helper.

use std::{
    ffi::{CString, c_char, c_int},
    fs::File,
    io,
    os::fd::FromRawFd,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const SETSIGDEF: libc::c_short = 0x04;
const SETSIGMASK: libc::c_short = 0x08;
const CLOEXEC_DEFAULT: libc::c_short = 0x4000;

unsafe extern "C" {
    static environ: *const *const c_char;
    fn posix_spawn_file_actions_addinherit_np(
        actions: *mut libc::posix_spawn_file_actions_t,
        fd: c_int,
    ) -> c_int;
}

pub struct Process {
    pub pid: u32,
    reaped: AtomicBool,
}

impl Process {
    /// Whether the helper has exited; reaps it when it has.
    pub fn exited(&self) -> bool {
        if self.reaped.load(Ordering::SeqCst) {
            return true;
        }
        let mut status = 0;
        let result = unsafe { libc::waitpid(self.pid as i32, &mut status, libc::WNOHANG) };
        if result == self.pid as i32 || result < 0 {
            self.reaped.store(true, Ordering::SeqCst);
            return true;
        }
        false
    }

    pub fn kill(&self) {
        if !self.reaped.load(Ordering::SeqCst) {
            unsafe { libc::kill(self.pid as i32, libc::SIGKILL) };
        }
    }

    pub fn wait(&self) {
        if self.reaped.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut status = 0;
        unsafe { libc::waitpid(self.pid as i32, &mut status, 0) };
    }
}

fn pipe() -> io::Result<(c_int, c_int)> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    for fd in fds {
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    Ok((fds[0], fds[1]))
}

/// Starts `exe args`, returning the process, its stdin and its stdout.
/// stderr is shared with this process; no other descriptor is inherited.
pub fn spawn(exe: &Path, args: &[&str]) -> io::Result<(Process, File, File)> {
    let exe_c = CString::new(exe.as_os_str().as_encoded_bytes())?;
    let mut argv_c = vec![exe_c.clone()];
    for arg in args {
        argv_c.push(CString::new(*arg)?);
    }
    let mut argv: Vec<*mut c_char> = argv_c.iter().map(|a| a.as_ptr() as *mut c_char).collect();
    argv.push(std::ptr::null_mut());
    let (in_read, in_write) = pipe()?;
    let (out_read, out_write) = match pipe() {
        Ok(fds) => fds,
        Err(error) => {
            unsafe {
                libc::close(in_read);
                libc::close(in_write);
            }
            return Err(error);
        }
    };
    let mut pid: libc::pid_t = 0;
    let result = unsafe {
        let mut actions: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
        let mut attrs: libc::posix_spawnattr_t = std::ptr::null_mut();
        libc::posix_spawn_file_actions_init(&mut actions);
        libc::posix_spawnattr_init(&mut attrs);
        libc::posix_spawn_file_actions_adddup2(&mut actions, in_read, 0);
        libc::posix_spawn_file_actions_adddup2(&mut actions, out_write, 1);
        posix_spawn_file_actions_addinherit_np(&mut actions, 2);
        libc::posix_spawnattr_setflags(&mut attrs, CLOEXEC_DEFAULT | SETSIGMASK | SETSIGDEF);
        let mut empty: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut empty);
        libc::posix_spawnattr_setsigmask(&mut attrs, &empty);
        let mut defaults: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut defaults);
        libc::sigaddset(&mut defaults, libc::SIGPIPE);
        libc::posix_spawnattr_setsigdefault(&mut attrs, &defaults);
        let result = libc::posix_spawn(
            &mut pid,
            exe_c.as_ptr(),
            &actions,
            &attrs,
            argv.as_mut_ptr(),
            environ as *const *mut c_char,
        );
        libc::posix_spawn_file_actions_destroy(&mut actions);
        libc::posix_spawnattr_destroy(&mut attrs);
        libc::close(in_read);
        libc::close(out_write);
        result
    };
    if result != 0 {
        unsafe {
            libc::close(in_write);
            libc::close(out_read);
        }
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok((
        Process {
            pid: pid as u32,
            reaped: AtomicBool::new(false),
        },
        unsafe { File::from_raw_fd(in_write) },
        unsafe { File::from_raw_fd(out_read) },
    ))
}
