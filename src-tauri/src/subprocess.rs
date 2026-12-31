//! Running somebody else's program, bounded.
//!
//! One runner for the background subprocesses that are not the worktree
//! git calls (`worktrees::scan` has its own, tied to a per-row budget).
//! Before it, each caller wrote its own and each was missing a different
//! part:
//!
//! - `docker::cli` piped the output and read nothing until the child had
//!   exited. A child that writes more than one pipe buffer (64 KB on
//!   Linux) blocks on that write and never exits, so a long image list
//!   was killed at the ceiling and reported as Docker not responding.
//! - `packages` had no ceiling at all, so one stalled registry left the
//!   page loading until quit.
//! - Most of them let Windows open a console window per call (#1603).

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Windows' `CREATE_NO_WINDOW`.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How long to keep reading after the child itself has exited.
///
/// The pipes normally close with the child. They stay open when it left
/// something running that inherited them -- `docker desktop start` can --
/// and waiting for that to exit would wait for Docker Desktop to quit.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// A command for work the user did not ask to see: no console window on
/// Windows, and no stdin to sit waiting on.
///
/// Piping the output does not stop Windows allocating a console for a
/// windowless parent's child (#1603). `invariants` requires every
/// background spawn to come through here or say why not. Launching a
/// terminal for the user is the exception, and does not.
pub(crate) fn background(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, CREATE_NO_WINDOW);
    cmd.stdin(Stdio::null());
    cmd
}

/// [`background`] for callers on the async runtime.
pub(crate) fn background_async(program: impl AsRef<OsStr>) -> tokio::process::Command {
    background(program).into()
}

/// What to stop when the time runs out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OnExpiry {
    /// The child and everything it started. Right for a read: `npm` is a
    /// script whose real work is in a grandchild.
    KillTree,
    /// Only the child. Right for a request to a daemon, where what the
    /// child started may be the thing the user asked for.
    KillChild,
}

/// Why there is no answer.
#[derive(Debug)]
pub(crate) enum Failure {
    /// The program could not be started, or could not be waited on.
    Io(std::io::Error),
    /// WE stopped waiting. Says nothing about what the program would have
    /// answered.
    Expired(Duration),
    /// WE stopped waiting, because it had written nothing for this long.
    Silent(Duration),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Io(e) => write!(f, "{e}"),
            Failure::Expired(d) => write!(f, "did not finish within {}s", d.as_secs()),
            Failure::Silent(d) => write!(f, "made no progress for {}s", d.as_secs()),
        }
    }
}

/// Run `cmd` for at most `limit`, reading both pipes as it goes.
///
/// `input` is written from its own thread, so a child that produces output
/// before it has read all of its input cannot deadlock against us. Shared
/// rather than owned, so a caller that retries a failed spawn keeps it.
///
/// Waits for the CHILD, not for its pipes to close; see [`DRAIN_GRACE`].
/// The child is always reaped.
pub(crate) fn run(
    cmd: Command,
    input: Option<Arc<Vec<u8>>>,
    limit: Duration,
    on_expiry: OnExpiry,
) -> Result<Output, Failure> {
    run_inner(cmd, input, limit, None, on_expiry)
}

/// [`run`] for a transfer whose length nobody knows: stopped once it has
/// written nothing for `silence`, and at `limit` whatever it writes (#2158).
///
/// Only for a program told to report its progress. One that works quietly
/// looks the same as one that is stuck.
pub(crate) fn run_while_reporting(
    cmd: Command,
    silence: Duration,
    limit: Duration,
    on_expiry: OnExpiry,
) -> Result<Output, Failure> {
    run_inner(cmd, None, limit, Some(silence), on_expiry)
}

fn run_inner(
    mut cmd: Command,
    input: Option<Arc<Vec<u8>>>,
    limit: Duration,
    silence: Option<Duration>,
    on_expiry: OnExpiry,
) -> Result<Output, Failure> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    #[cfg(unix)]
    if on_expiry == OnExpiry::KillTree {
        own_session(&mut cmd);
    }
    let started = Instant::now();
    let mut child = cmd.spawn().map_err(Failure::Io)?;

    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        std::thread::spawn(move || {
            // A child that exits early closes the pipe. The write error is
            // expected; the exit status says what happened.
            let _ = stdin.write_all(&input);
        });
    }
    let (done, drained) = mpsc::channel();
    let stdout = drain(child.stdout.take(), done.clone());
    let stderr = drain(child.stderr.take(), done);

    let mut pause = Duration::from_millis(1);
    let mut heard = (0, started);
    let status = loop {
        if let Some(silence) = silence {
            let written = len(&stdout) + len(&stderr);
            if written != heard.0 {
                heard = (written, Instant::now());
            } else if heard.1.elapsed() >= silence && matches!(child.try_wait(), Ok(None)) {
                stop(&mut child, on_expiry);
                return Err(Failure::Silent(silence));
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= limit => {
                stop(&mut child, on_expiry);
                return Err(Failure::Expired(limit));
            }
            Ok(None) => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(50));
            }
            Err(e) => {
                stop(&mut child, on_expiry);
                return Err(Failure::Io(e));
            }
        }
    };

    let grace = Instant::now() + DRAIN_GRACE;
    for _ in 0..2 {
        let left = grace.saturating_duration_since(Instant::now());
        match drained.recv_timeout(left) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(Failure::Io(e)),
            // Something the child started still holds the pipe. The child
            // has exited, so everything IT wrote is already in the buffer.
            Err(_) => break,
        }
    }
    Ok(Output {
        status,
        stdout: take(&stdout),
        stderr: take(&stderr),
    })
}

/// Read a pipe to its end on a thread, into a buffer readable before then.
fn drain<R: Read + Send + 'static>(
    pipe: Option<R>,
    done: mpsc::Sender<std::io::Result<()>>,
) -> Arc<Mutex<Vec<u8>>> {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let Some(mut pipe) = pipe else {
        let _ = done.send(Ok(()));
        return buf;
    };
    let into = buf.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        let result = loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break Ok(()),
                Ok(n) => into
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => break Err(e),
            }
        };
        // The receiver is gone after an expiry; that is expected.
        let _ = done.send(result);
    });
    buf
}

fn len(buf: &Mutex<Vec<u8>>) -> usize {
    buf.lock().unwrap_or_else(|e| e.into_inner()).len()
}

fn take(buf: &Mutex<Vec<u8>>) -> Vec<u8> {
    std::mem::take(&mut *buf.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Give the child its own session, so its whole tree can be signalled.
///
/// A session rather than only a process group: an INTERACTIVE shell
/// (`packages::tools` runs one) that finds itself in a background group of
/// a terminal stops itself with SIGTTIN and never answers. With no
/// controlling terminal there is nothing to stop for.
#[cfg(unix)]
fn own_session(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid` is async-signal-safe and takes no pointers, which is
    // what running between fork and exec requires.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Stop the child and reap it.
fn stop(child: &mut Child, on_expiry: OnExpiry) {
    #[cfg(unix)]
    if on_expiry == OnExpiry::KillTree {
        // Before `wait`, while the pid cannot have been reused. SAFETY:
        // `kill` takes no pointers; a stale id is `ESRCH`.
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = on_expiry;
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut cmd = background("/bin/sh");
        cmd.args(["-c", script]);
        cmd
    }

    /// The Docker defect: more output than a pipe holds, on BOTH streams,
    /// from a child nobody read until it exited -- which it never did.
    #[test]
    fn output_larger_than_a_pipe_arrives_whole() {
        let script = "head -c 300000 /dev/zero | tr '\\0' a; \
                      head -c 300000 /dev/zero | tr '\\0' b >&2";
        let out = run(
            sh(script),
            None,
            Duration::from_secs(30),
            OnExpiry::KillTree,
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout.len(), 300_000);
        assert_eq!(out.stderr.len(), 300_000);
    }

    #[test]
    fn input_larger_than_a_pipe_round_trips() {
        let input = vec![b'x'; 300_000];
        let out = run(
            sh("cat"),
            Some(Arc::new(input.clone())),
            Duration::from_secs(30),
            OnExpiry::KillTree,
        )
        .unwrap();
        assert_eq!(out.stdout, input);
    }

    /// Expiry is ours, says so, and takes the grandchild with it.
    #[test]
    fn expiry_stops_the_whole_tree() {
        let tmp = tempfile::TempDir::new().unwrap();
        let pid_file = tmp.path().join("pid");
        let script = format!("sleep 60 & echo $! > '{}'; wait", pid_file.display());
        let started = Instant::now();
        let err = run(
            sh(&script),
            None,
            Duration::from_millis(700),
            OnExpiry::KillTree,
        )
        .unwrap_err();
        assert!(matches!(err, Failure::Expired(_)), "{err}");
        assert!(started.elapsed() < Duration::from_secs(20));

        let pid: libc::pid_t = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // The orphan is reaped by init in its own time, so a zombie counts
        // as stopped: poll rather than assert once.
        let stopped = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            // SAFETY: signal 0 only asks whether the pid exists.
            (unsafe { libc::kill(pid, 0) }) != 0 || is_zombie(pid)
        });
        assert!(stopped, "the grandchild {pid} outlived the limit");
    }

    fn is_zombie(pid: libc::pid_t) -> bool {
        let out = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output();
        out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim().starts_with('Z'))
    }

    /// `docker desktop start` can leave a process holding our pipe. The
    /// command has answered; waiting for the pipe would wait for that.
    #[test]
    fn a_child_that_leaves_something_holding_the_pipe_still_answers() {
        let started = Instant::now();
        let out = run(
            sh("echo started; sleep 30 & exit 0"),
            None,
            Duration::from_secs(25),
            OnExpiry::KillChild,
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"started\n");
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_missing_program_is_not_an_expiry() {
        let err = run(
            background("/nonexistent/headstate-tool"),
            None,
            Duration::from_secs(5),
            OnExpiry::KillTree,
        )
        .unwrap_err();
        assert!(matches!(err, Failure::Io(_)), "{err}");
    }

    /// #2158: total time is not what stops a transfer that is getting
    /// somewhere, and silence is.
    #[test]
    fn a_child_that_keeps_reporting_outlives_the_silence_limit() {
        let silence = Duration::from_millis(1500);
        let limit = Duration::from_secs(30);
        let started = Instant::now();
        let out = run_while_reporting(
            sh("for i in 1 2 3 4 5 6 7 8; do echo $i >&2; sleep 0.3; done; echo done"),
            silence,
            limit,
            OnExpiry::KillTree,
        )
        .unwrap();
        assert!(started.elapsed() > silence);
        assert_eq!(out.stdout, b"done\n");

        let started = Instant::now();
        let err = run_while_reporting(
            sh("echo connecting >&2; sleep 60"),
            silence,
            limit,
            OnExpiry::KillTree,
        )
        .unwrap_err();
        assert!(matches!(err, Failure::Silent(_)), "{err}");
        assert!(started.elapsed() < Duration::from_secs(20));

        let err = run_while_reporting(
            sh("while :; do echo x; sleep 0.1; done"),
            silence,
            Duration::from_millis(1200),
            OnExpiry::KillTree,
        )
        .unwrap_err();
        assert!(matches!(err, Failure::Expired(_)), "{err}");
    }
}
