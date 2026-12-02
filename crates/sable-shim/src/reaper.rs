//! In-sandbox subreaper (`sable-shim --reap`) and status pipe between reaper and outer shim.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Command, ExitCode};

use camino::Utf8Path;
use sable_ipc::shim::ShimCommand;

pub(crate) struct ReaperPipe {
    fd: OwnedFd,
    buf: [u8; 4],
    len: usize,
}

impl ReaperPipe {
    pub(crate) fn new(fd: OwnedFd) -> Self {
        Self {
            fd,
            buf: [0; 4],
            len: 0,
        }
    }

    pub(crate) fn poll_status(&mut self) -> Option<libc::c_int> {
        while self.len < self.buf.len() {
            let rem = &mut self.buf[self.len..];
            // SAFETY: `self.fd` is an open non-blocking pipe read end and `rem` is valid writable memory.
            let n = unsafe { libc::read(self.fd.as_raw_fd(), rem.as_mut_ptr().cast(), rem.len()) };
            if n > 0 {
                self.len += usize::try_from(n).unwrap_or(0);
            } else {
                break;
            }
        }
        (self.len == self.buf.len()).then(|| libc::c_int::from_ne_bytes(self.buf))
    }
}

pub(crate) fn find_reap_insert_pos(cmd: &ShimCommand) -> Option<usize> {
    if Utf8Path::new(&cmd.program).file_name() == Some("sable-shim")
        && cmd.args.first().map(String::as_str) == Some("--reap")
        && cmd.args.get(1).map(String::as_str) == Some("--")
    {
        return Some(1);
    }
    cmd.args
        .windows(3)
        .position(|w| {
            Utf8Path::new(&w[0]).file_name() == Some("sable-shim")
                && w[1] == "--reap"
                && w[2] == "--"
        })
        .map(|idx| idx + 2)
}

pub(crate) fn setup_reaper_pipe(cmd: &ShimCommand) -> Option<(ShimCommand, OwnedFd, OwnedFd)> {
    let pos = find_reap_insert_pos(cmd)?;
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` points to a valid 2-element array for pipe2.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return None;
    }
    // SAFETY: `fds[0]` and `fds[1]` are freshly created valid descriptors from pipe2.
    let (read_fd, write_fd) =
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    // SAFETY: fcntl on an owned descriptor is safe.
    unsafe {
        let flags = libc::fcntl(read_fd.as_raw_fd(), libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(read_fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    let mut patched = cmd.clone();
    patched.args.splice(
        pos..pos,
        ["--status-fd".into(), write_fd.as_raw_fd().to_string()],
    );
    Some((patched, read_fd, write_fd))
}

/// Minimal in-sandbox subreaper (`sable-shim --reap [--status-fd N] -- <prog> [args...]`).
///
/// Bubblewrap's PID 1 exits (killing the whole PID namespace) as soon as its direct
/// child exits. Running as PID 2 with `PR_SET_CHILD_SUBREAPER` keeps Wine's `wineserver`
/// and double-forked game launchers alive until every descendant exits cleanly.
/// When `--status-fd` is supplied, the primary child's `waitpid` status is written as
/// soon as the primary exits so the outer shim can complete a shared-prefix session
/// without waiting for a shared `wineserver` to shut down.
pub(crate) fn run_reaper(mut args: impl Iterator<Item = String>) -> ExitCode {
    let mut status_fd: Option<RawFd> = None;
    let mut program: Option<String> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--status-fd" => {
                let Some(val) = args.next() else {
                    eprintln!("sable-shim: --status-fd requires a descriptor");
                    return ExitCode::from(2);
                };
                match val.parse::<RawFd>() {
                    Ok(fd) if fd >= 3 => status_fd = Some(fd),
                    _ => {
                        eprintln!("sable-shim: invalid --status-fd value: {val}");
                        return ExitCode::from(2);
                    }
                }
            }
            "--" => {
                program = args.next();
                break;
            }
            _ => {
                program = Some(arg);
                break;
            }
        }
    }
    let Some(program) = program else {
        eprintln!("sable-shim: --reap requires a command");
        return ExitCode::from(2);
    };
    if let Some(fd) = status_fd {
        // Prevent the sandboxed game process from inheriting or writing to the status pipe.
        // SAFETY: fcntl(F_SETFD, FD_CLOEXEC) is safe on any descriptor number.
        unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    // SAFETY: plain prctl syscall with no memory safety preconditions.
    unsafe {
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
    }
    let child = match Command::new(&program).args(args).spawn() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("sable-shim: cannot start {program}: {err}");
            if let Some(fd) = status_fd {
                // SAFETY: fd was passed exclusively to this reaper process.
                unsafe {
                    libc::close(fd);
                }
            }
            return ExitCode::from(127);
        }
    };
    let primary = i32::try_from(child.id()).unwrap_or(i32::MAX);
    drop(child);

    let mut primary_status: Option<libc::c_int> = None;
    loop {
        let mut status: libc::c_int = 0;
        // SAFETY: `status` is a valid out pointer for the duration of the call.
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if pid == primary {
            primary_status = Some(status);
            if let Some(fd) = status_fd.take() {
                let bytes = status.to_ne_bytes();
                // SAFETY: `fd` is a valid open write end of the parent shim's status pipe.
                unsafe {
                    let _ = libc::write(fd, bytes.as_ptr().cast(), bytes.len());
                    libc::close(fd);
                }
            }
        }
    }
    if let Some(fd) = status_fd.take() {
        // SAFETY: close descriptor if primary was never reaped.
        unsafe {
            libc::close(fd);
        }
    }

    match primary_status {
        Some(s) if libc::WIFEXITED(s) => {
            ExitCode::from(u8::try_from(libc::WEXITSTATUS(s)).unwrap_or(1))
        }
        Some(s) if libc::WIFSIGNALED(s) => {
            ExitCode::from(u8::try_from(128 + libc::WTERMSIG(s)).unwrap_or(1))
        }
        _ => ExitCode::SUCCESS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_reap_insert_pos_handles_direct_bwrap_and_nested_wrappers() {
        let mk = |program: &str, args: &[&str]| ShimCommand {
            program: program.into(),
            args: args.iter().map(|s| (*s).to_string()).collect(),
            env: Default::default(),
        };
        let direct = mk("/usr/bin/sable-shim", &["--reap", "--", "wine", "game.exe"]);
        assert_eq!(find_reap_insert_pos(&direct), Some(1));

        let bwrap = mk(
            "/usr/bin/bwrap",
            &[
                "--unshare-pid",
                "--",
                "/opt/sable-shim",
                "--reap",
                "--",
                "wine",
                "game.exe",
            ],
        );
        assert_eq!(find_reap_insert_pos(&bwrap), Some(4));

        let wrapped = mk(
            "/usr/bin/gamemoderun",
            &[
                "gamescope",
                "--",
                "/usr/bin/bwrap",
                "--",
                "/opt/sable-shim",
                "--reap",
                "--",
                "wine",
            ],
        );
        assert_eq!(find_reap_insert_pos(&wrapped), Some(6));

        let plain = mk("/usr/bin/wine", &["game.exe"]);
        assert_eq!(find_reap_insert_pos(&plain), None);
    }
}
