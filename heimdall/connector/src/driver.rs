//! Direct control through a site's own command. [RF-H-4] [FR-H-5]
//!
//! The command is started in a process group of its own, and an order is over only when
//! **every** process in that group has ended, not just the command: a wrapper script that
//! starts a vendor's tool and returns, or is stopped, must not leave the tool moving
//! equipment while the next order runs. One that runs past its time has the whole group
//! killed. If some process outlives even that, no further order is run until it is gone.
//!
//! A process that leaves the group (by `setsid` or `setpgid`, as a daemon does) cannot
//! be followed or stopped from here; a site's command must not start one.
//!
//! Linux only: elsewhere every order fails, with nothing run.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use crate::order::Order;
use crate::receiver::Driver;

/// How long a killed command's processes are waited for.
pub const KILL_WAIT: Duration = Duration::from_secs(4);

/// Drives equipment through a command: the order as JSON on its standard input, its
/// exit status as the result, and what it prints as the detail. The command gets no
/// arguments and no environment from here, so nothing in an order reaches a shell.
pub struct CommandDriver {
    command: PathBuf,
    timeout: Duration,
    /// The process group of a command that could not be stopped.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    lingering: Mutex<Option<u32>>,
}

impl CommandDriver {
    /// Run `command` for each order, for at most `timeout`.
    pub fn new(command: PathBuf, timeout: Duration) -> Self {
        Self {
            command,
            timeout,
            lingering: Mutex::new(None),
        }
    }
}

#[cfg(not(target_os = "linux"))]
impl Driver for CommandDriver {
    fn act(&self, _: &Order, _: &[u8]) -> Result<String, String> {
        Err(format!(
            "{} was not run: direct control (at most {} s) needs Linux process groups",
            self.command.display(),
            self.timeout.as_secs()
        ))
    }
}

#[cfg(target_os = "linux")]
impl Driver for CommandDriver {
    fn act(&self, order: &Order, _signed: &[u8]) -> Result<String, String> {
        use std::io::{Read, Write};
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        use std::time::Instant;

        use crate::receiver::{detail, order_json};

        let name = self.command.display();
        let mut lingering = self.lingering.lock().unwrap_or_else(|p| p.into_inner());
        if lingering.is_some_and(group::alive) {
            return Err(format!(
                "{name} was not run: an earlier order's command could not be stopped and is \
                 still running; check the equipment"
            ));
        }
        *lingering = None;

        let mut child = Command::new(&self.command)
            .env_clear()
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run {name}: {e}"))?;
        let pgid = child.id();
        // Both pipes are served on threads of their own, so a command that reads or
        // writes nothing cannot hold the receiver past the time limit.
        if let Some(mut stdin) = child.stdin.take() {
            let body = order_json(order);
            std::thread::spawn(move || stdin.write_all(body.as_bytes()));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        if let Some(mut stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut said = Vec::new();
                let _ = (&mut stdout).take(4096).read_to_end(&mut said);
                let _ = tx.send(said);
                let _ = std::io::copy(&mut stdout, &mut std::io::sink());
            });
        }

        let pause = || std::thread::sleep(Duration::from_millis(20));
        let started = Instant::now();
        let mut ended = None;
        let stopped = loop {
            if ended.is_none() {
                match child.try_wait() {
                    Ok(status) => ended = status,
                    Err(e) => break Some(format!("could not be followed ({e}) and was stopped")),
                }
            }
            if ended.is_some() && !group::alive(pgid) {
                break None;
            }
            if started.elapsed() >= self.timeout {
                break Some(format!("was stopped after {} s", self.timeout.as_secs()));
            }
            pause();
        };
        if let Some(why) = stopped {
            group::kill(pgid);
            let killed = Instant::now();
            loop {
                if ended.is_none() {
                    ended = child.try_wait().unwrap_or(None);
                }
                if ended.is_some() && !group::alive(pgid) {
                    return Err(format!("{name} {why}: check the equipment"));
                }
                if killed.elapsed() >= KILL_WAIT {
                    *lingering = Some(pgid);
                    return Err(format!(
                        "{name} ran past its time and could NOT be stopped: check the \
                         equipment; no order will run until it ends"
                    ));
                }
                pause();
            }
        }

        let said = rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
        let said = detail(&String::from_utf8_lossy(&said));
        let status = ended.ok_or("the command's result was lost")?;
        match (status.success(), said.is_empty()) {
            (true, true) => Ok("done".into()),
            (true, false) => Ok(said),
            (false, true) => Err(format!("{name} ended with {status}")),
            (false, false) => Err(format!("{name} ended with {status}: {said}")),
        }
    }
}

/// The processes of one command.
#[cfg(target_os = "linux")]
mod group {
    /// Kill every process in the group `pgid`.
    pub fn kill(pgid: u32) {
        if let Ok(pgid) = i32::try_from(pgid) {
            // SAFETY: kill takes no pointers; a negative pid names a process group.
            unsafe { libc::kill(-pgid, libc::SIGKILL) };
        }
    }

    /// Whether any process of the group `pgid` is still running. One that has ended and
    /// waits to be reaped is not running. If that cannot be told, it counts as running.
    /// Call it only once the command itself has been waited for.
    pub fn alive(pgid: u32) -> bool {
        let Ok(id) = i32::try_from(pgid) else {
            return true;
        };
        // Reap any that were handed to this process when their parent ended, as they are
        // when it runs as a container's first process.
        // SAFETY: waitpid accepts a null status pointer; WNOHANG never blocks.
        while unsafe { libc::waitpid(-id, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
        // SAFETY: kill takes no pointers; signal 0 only asks whether the group exists.
        if unsafe { libc::kill(-id, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            return false;
        }
        // Something is there: dead and unreaped, or running. Asked twice, as a process
        // started while the list was being read may be missed once.
        running(pgid) || running(pgid)
    }

    fn running(pgid: u32) -> bool {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return true;
        };
        entries.flatten().any(|e| {
            let name = e.file_name();
            let is_pid = name.to_string_lossy().bytes().all(|b| b.is_ascii_digit());
            is_pid
                && std::fs::read_to_string(e.path().join("stat"))
                    .is_ok_and(|stat| runs_in(&stat, pgid))
        })
    }

    /// Whether a `/proc/<pid>/stat` line is of a running process in the group `pgid`:
    /// after the parenthesised name, which may itself hold anything, come the state, the
    /// parent and the group.
    pub(super) fn runs_in(stat: &str, pgid: u32) -> bool {
        let Some((_, rest)) = stat.rsplit_once(')') else {
            return false;
        };
        let mut fields = rest.split_whitespace();
        let state = fields.next();
        let group = fields.nth(1).and_then(|g| g.parse::<u32>().ok());
        group == Some(pgid) && !matches!(state, Some("Z" | "X"))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::group::runs_in;

    /// [RF-H-4]
    #[test]
    fn a_process_is_told_from_its_stat_line_whatever_its_name() {
        assert!(runs_in("12 (point) S 1 77 77 0", 77));
        assert!(runs_in("12 (a) Z 9) R 1 77 77 0", 77));
        assert!(!runs_in("12 (point) Z 1 77 77 0", 77));
        assert!(!runs_in("12 (point) S 77 12 12 0", 77));
        assert!(!runs_in("", 77));
    }
}
