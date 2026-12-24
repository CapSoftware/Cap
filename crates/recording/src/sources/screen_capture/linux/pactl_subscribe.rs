use std::{
    env,
    ffi::{CString, OsStr},
    io,
    os::unix::{ffi::OsStrExt, process::CommandExt},
    process::{Child, Command},
};

pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let path = env::var_os("PATH").unwrap_or_else(|| "/bin:/usr/bin".into());
    let candidates = env::split_paths(&path)
        .map(|dir| CString::new(dir.join("pactl").as_os_str().as_bytes()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut environment = env::vars_os()
        .filter(|(key, _)| key != OsStr::new("LC_ALL"))
        .map(|(mut key, value)| {
            key.push("=");
            key.push(value);
            CString::new(key.as_bytes())
        })
        .collect::<Result<Vec<_>, _>>()?;
    environment.push(c"LC_ALL=C".to_owned());
    let mut envp = vec![0usize; environment.len() + 1];

    // With a pre_exec hook Rust uses execvp, which runs /bin/sh on ENOEXEC.
    // A shell can leave a grandchild holding stdout after the watcher kills it.
    // SAFETY: prepare all storage before fork. Only execve and errno access run in the child.
    unsafe {
        command.pre_exec(move || {
            for (slot, value) in envp.iter_mut().zip(&environment) {
                *slot = value.as_ptr() as usize;
            }
            let args = [c"pactl".as_ptr(), c"subscribe".as_ptr(), std::ptr::null()];
            let mut failure = libc::ENOENT;
            for candidate in &candidates {
                libc::execve(candidate.as_ptr(), args.as_ptr(), envp.as_ptr().cast());
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(libc::EACCES) => failure = libc::EACCES,
                    Some(
                        libc::ENOENT
                        | libc::ENOTDIR
                        | libc::ESTALE
                        | libc::ENODEV
                        | libc::ETIMEDOUT,
                    ) => {}
                    _ => return Err(error),
                }
            }
            Err(io::Error::from_raw_os_error(failure))
        });
    }
    command.spawn()
}
