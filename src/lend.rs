//! Lends the terminal to another program.
//!
//! In Claude Code, `ctrl+z` leaves an agent and ends the program. The terminals of OpenCode and
//! Codex suspend themselves instead, which would leave you with a dead screen. So the program gets
//! the terminal in the way a shell gives it, and one that suspends itself is ended: its agent
//! goes on in the background.

use std::io;
use std::process::{Command, ExitStatus};

#[cfg(not(unix))]
pub fn run(command: &mut Command) -> io::Result<ExitStatus> {
    command.status()
}

#[cfg(unix)]
pub fn run(command: &mut Command) -> io::Result<ExitStatus> {
    use std::os::unix::process::{CommandExt, ExitStatusExt};

    /// Makes a group the one that the terminal listens to. Without the signal blocked, asking for
    /// that from another group would stop this process.
    fn give_to(group: libc::pid_t) {
        // SAFETY: plain system calls, on a set of signals that lives on the stack.
        unsafe {
            let mut blocked: libc::sigset_t = std::mem::zeroed();
            let mut before: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut blocked);
            libc::sigaddset(&mut blocked, libc::SIGTTOU);
            libc::pthread_sigmask(libc::SIG_BLOCK, &blocked, &mut before);
            libc::tcsetpgrp(libc::STDIN_FILENO, group);
            libc::pthread_sigmask(libc::SIG_SETMASK, &before, std::ptr::null_mut());
        }
    }

    // SAFETY: it only reads the group of this process.
    let own = unsafe { libc::getpgrp() };
    let child = command.process_group(0).spawn()?;
    let id = child.id() as libc::pid_t;
    give_to(id);
    let result = loop {
        let mut status = 0;
        // SAFETY: `status` outlives the call.
        if unsafe { libc::waitpid(id, &mut status, libc::WUNTRACED) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break Err(e);
        }
        if !libc::WIFSTOPPED(status) {
            break Ok(ExitStatus::from_raw(status));
        }
        // SAFETY: the process was not waited for to its end, so its id is still its own.
        unsafe {
            if [libc::SIGTTIN, libc::SIGTTOU].contains(&libc::WSTOPSIG(status)) {
                // It used the terminal before it was given to it.
                libc::kill(-id, libc::SIGCONT);
                continue;
            }
            // It would end once it goes on. One that does not listen is ended too.
            libc::kill(-id, libc::SIGKILL);
            libc::waitpid(id, &mut status, 0);
        }
        break Ok(ExitStatus::from_raw(0));
    };
    give_to(own);
    result
}
