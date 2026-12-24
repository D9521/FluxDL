//! Lifecycle management for the local `aria2c` child process.

pub mod locate;
mod win;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::io::{self, Read};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub use locate::find_aria2c;

use crate::rpc_client::Aria2Rpc;

const MAX_STDERR_BYTES: usize = 8192;

/// Generates a 64-character lowercase hex `rpc-secret` from 32 OS CSPRNG bytes.
///
/// # Errors
///
/// Returns an `io::Error` if the OS random number generator fails.
pub fn generate_secret() -> io::Result<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;

    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    Ok(out)
}

/// Picks `preferred` on `127.0.0.1` if bindable, otherwise asks the OS for an ephemeral port.
///
/// # Errors
///
/// Returns an `io::Error` if binding even an ephemeral loopback port fails.
pub fn pick_port(preferred: u16) -> io::Result<u16> {
    if let Ok(listener) = TcpListener::bind(("127.0.0.1", preferred)) {
        return listener.local_addr().map(|addr| addr.port());
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.local_addr().map(|addr| addr.port())
}

/// Configuration required to spawn an `aria2c` instance.
#[derive(Debug, Clone)]
pub struct SpawnConfig {
    pub aria2c: PathBuf,
    pub conf: PathBuf,
    pub port: u16,
    pub secret: String,
    /// When `false`, `aria2c` reads `rpc-secret` from `--conf-path` instead of exposing it on the CLI.
    pub pass_secret_on_cli: bool,
}

/// Error returned while waiting for `aria2c` RPC readiness.
#[derive(Debug)]
pub enum StartError {
    Exited {
        code: Option<i32>,
        stderr_tail: String,
    },
    Timeout,
    Io(io::Error),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exited { code, stderr_tail } => {
                write!(f, "aria2c exited early (code={code:?}): {stderr_tail}")
            }
            Self::Timeout => f.write_str("timed out waiting for aria2c RPC readiness"),
            Self::Io(err) => write!(f, "aria2c process I/O error: {err}"),
        }
    }
}

impl std::error::Error for StartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for StartError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Outcome category for [`Aria2Process::shutdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownOutcome {
    Graceful,
    ForcedRpc,
    Killed,
    AlreadyExited,
}

/// Summary returned after shutting down an [`Aria2Process`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShutdownReport {
    pub outcome: ShutdownOutcome,
    pub exit_code: Option<i32>,
}

/// Managed `aria2c` child process with bounded stderr capture and orphan protection.
pub struct Aria2Process {
    child: Child,
    stderr_tail: Arc<Mutex<VecDeque<u8>>>,
    stderr_thread: Option<JoinHandle<()>>,
    exited: bool,
    job: Option<win::JobHandle>,
}

impl Aria2Process {
    /// Spawns `aria2c` with `FluxDL` RPC arguments, Windows `CREATE_NO_WINDOW`, and Job Object cleanup.
    ///
    /// # Errors
    ///
    /// Returns an `io::Error` if creating the job object, spawning `aria2c`, assigning it to the
    /// job object, or starting the stderr reader thread fails.
    pub fn spawn(cfg: &SpawnConfig) -> io::Result<Self> {
        let job = win::create_kill_on_close_job()?;

        let mut cmd = std::process::Command::new(&cfg.aria2c);
        let mut conf_arg = OsString::from("--conf-path=");
        conf_arg.push(&cfg.conf);
        cmd.arg(conf_arg)
            .arg("--enable-rpc=true")
            .arg(format!("--rpc-listen-port={}", cfg.port));

        if cfg.pass_secret_on_cli && !cfg.secret.is_empty() {
            cmd.arg(format!("--rpc-secret={}", cfg.secret));
        }

        cmd.arg(format!("--stop-with-process={}", std::process::id()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        win::apply_spawn_flags(&mut cmd);

        let mut child = cmd.spawn()?;
        if let Err(err) = win::assign_child(&job, &child) {
            terminate_child_sync(&mut child);
            return Err(err);
        }

        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_BYTES)));
        let stderr_thread = match child.stderr.take() {
            Some(stderr) => {
                let tail = Arc::clone(&stderr_tail);
                match thread::Builder::new()
                    .name("aria2-stderr".into())
                    .spawn(move || drain_stderr_ring(stderr, &tail))
                {
                    Ok(handle) => Some(handle),
                    Err(err) => {
                        terminate_child_sync(&mut child);
                        return Err(err);
                    }
                }
            }
            None => None,
        };

        Ok(Self {
            child,
            stderr_tail,
            stderr_thread,
            exited: false,
            job: Some(job),
        })
    }

    /// Returns the OS process ID of the managed `aria2c` child.
    #[must_use]
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Checks non-blockingly whether the child has exited.
    ///
    /// # Errors
    ///
    /// Returns an `io::Error` if querying the child process status fails.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let res = self.child.try_wait()?;
        if res.is_some() {
            self.exited = true;
        }
        Ok(res)
    }

    /// Polls `aria2.getVersion` with exponential backoff (100ms -> 1600ms) until ready or `deadline`.
    ///
    /// # Errors
    ///
    /// Returns [`StartError::Exited`] if `aria2c` terminates early, [`StartError::Timeout`] if
    /// readiness is not reached before `deadline`, or [`StartError::Io`] on process query failure.
    pub async fn wait_ready(
        &mut self,
        rpc: &mut Aria2Rpc,
        deadline: Duration,
    ) -> Result<String, StartError> {
        let end = tokio::time::Instant::now() + deadline;
        let mut backoff = Duration::from_millis(100);

        loop {
            self.ensure_still_running().await?;

            let now = tokio::time::Instant::now();
            if now >= end {
                return Err(StartError::Timeout);
            }
            let remaining = end.saturating_duration_since(now);

            if let Ok(Ok(info)) = tokio::time::timeout(remaining, rpc.get_version()).await {
                return Ok(info.version);
            }

            // Re-check immediately after a failed/timed-out probe in case aria2c exited mid-attempt.
            self.ensure_still_running().await?;

            let now = tokio::time::Instant::now();
            if now >= end {
                return Err(StartError::Timeout);
            }
            let sleep_for = backoff.min(end.saturating_duration_since(now));
            tokio::time::sleep(sleep_for).await;
            backoff = (backoff * 2).min(Duration::from_millis(1600));
        }
    }

    /// Returns a snapshot of captured `stderr` output for crash diagnostics.
    #[must_use]
    pub fn stderr_tail_snapshot(&self) -> String {
        self.read_stderr_tail()
    }

    /// Gracefully shuts down `aria2c`: `saveSession` + `shutdown` (3s) -> `forceShutdown` (2s) -> `kill`.
    pub async fn shutdown(mut self, rpc: &mut Aria2Rpc) -> ShutdownReport {
        if let Ok(Some(status)) = self.child.try_wait() {
            return self
                .finish_shutdown(ShutdownOutcome::AlreadyExited, status.code())
                .await;
        }

        // Flush active/paused session state before shutdown so forced fallbacks do not lose tasks.
        if let Err(err) = rpc.save_session().await {
            crate::logging::warn(&format!("aria2.saveSession before shutdown failed: {err}"));
        }

        // Best-effort graceful RPC shutdown; fall through to forceShutdown/kill on failure.
        drop(rpc.shutdown().await);
        if let Some(status) = self.wait_exit_for(Duration::from_secs(3)).await {
            return self
                .finish_shutdown(ShutdownOutcome::Graceful, status.code())
                .await;
        }

        // Best-effort forced RPC shutdown; fall through to OS kill on failure.
        drop(rpc.force_shutdown().await);
        if let Some(status) = self.wait_exit_for(Duration::from_secs(2)).await {
            return self
                .finish_shutdown(ShutdownOutcome::ForcedRpc, status.code())
                .await;
        }

        // Close the Job Object before joining stderr so any grandchild holding the stderr pipe is killed.
        drop(self.job.take());
        drop(self.child.kill());
        let exit_code = self
            .wait_exit_for(Duration::from_secs(2))
            .await
            .and_then(|s| s.code());
        self.finish_shutdown(ShutdownOutcome::Killed, exit_code)
            .await
    }

    async fn ensure_still_running(&mut self) -> Result<(), StartError> {
        let Some(status) = self.child.try_wait()? else {
            return Ok(());
        };
        self.exited = true;
        drop(self.job.take());
        self.join_stderr_thread_async().await;
        Err(StartError::Exited {
            code: status.code(),
            stderr_tail: self.read_stderr_tail(),
        })
    }

    async fn finish_shutdown(
        &mut self,
        outcome: ShutdownOutcome,
        exit_code: Option<i32>,
    ) -> ShutdownReport {
        self.exited = true;
        drop(self.job.take());
        self.join_stderr_thread_async().await;
        ShutdownReport { outcome, exit_code }
    }

    async fn wait_exit_for(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) => {}
                Err(_) => return None,
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let step = Duration::from_millis(25).min(deadline.saturating_duration_since(now));
            tokio::time::sleep(step).await;
        }
    }

    async fn join_stderr_thread_async(&mut self) {
        if let Some(handle) = self.stderr_thread.take() {
            // Offload blocking thread join so Tokio worker threads never stall.
            drop(tokio::task::spawn_blocking(move || drop(handle.join())).await);
        }
    }

    fn join_stderr_thread_sync(&mut self) {
        if let Some(handle) = self.stderr_thread.take() {
            // Best-effort thread join during Drop cleanup.
            drop(handle.join());
        }
    }

    fn read_stderr_tail(&self) -> String {
        let guard = self
            .stderr_tail
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (front, back) = guard.as_slices();
        let mut combined = Vec::with_capacity(front.len() + back.len());
        combined.extend_from_slice(front);
        combined.extend_from_slice(back);
        String::from_utf8_lossy(&combined).into_owned()
    }
}

impl Drop for Aria2Process {
    fn drop(&mut self) {
        if !self.exited {
            terminate_child_sync(&mut self.child);
            self.exited = true;
        }
        // Release the Job Object first so any grandchildren holding the stderr pipe terminate
        // before we block waiting for EOF on `stderr_thread`.
        drop(self.job.take());
        self.join_stderr_thread_sync();
    }
}

fn terminate_child_sync(child: &mut Child) {
    // Best-effort process cleanup during error recovery or Drop.
    drop(child.kill());
    drop(child.wait());
}

fn drain_stderr_ring(mut stderr: impl Read, tail: &Mutex<VecDeque<u8>>) {
    let mut buf = [0u8; 1024];
    loop {
        match stderr.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let Some(slice) = buf.get(..n) else {
                    break;
                };
                let mut guard = tail.lock().unwrap_or_else(PoisonError::into_inner);
                let excess = guard
                    .len()
                    .saturating_add(slice.len())
                    .saturating_sub(MAX_STDERR_BYTES);
                if excess > 0 {
                    guard.drain(..excess);
                }
                guard.extend(slice.iter().copied());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_secret_is_64_lowercase_hex_and_unique() {
        let a = generate_secret().unwrap();
        let b = generate_secret().unwrap();
        assert_eq!(a.len(), 64);
        assert_eq!(b.len(), 64);
        assert!(a.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        assert!(b.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(a, b);
    }

    #[test]
    fn pick_port_avoids_occupied_port() {
        let occupied = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let busy_port = occupied.local_addr().unwrap().port();

        let picked = pick_port(busy_port).unwrap();
        assert_ne!(picked, busy_port);
        assert_ne!(picked, 0);
    }

    #[test]
    fn drain_stderr_ring_caps_size_and_retains_trailing_bytes() {
        let small = b"aria2c startup warning\n";
        let tail_small = Mutex::new(VecDeque::new());
        drain_stderr_ring(io::Cursor::new(small), &tail_small);
        assert_eq!(
            tail_small
                .lock()
                .unwrap()
                .iter()
                .copied()
                .collect::<Vec<u8>>(),
            small
        );

        let mut oversized = vec![b'A'; MAX_STDERR_BYTES];
        let trailer = b"FINAL_CRASH_REASON_TAIL";
        oversized.extend_from_slice(trailer);
        let tail_big = Mutex::new(VecDeque::with_capacity(MAX_STDERR_BYTES));
        drain_stderr_ring(io::Cursor::new(&oversized), &tail_big);

        let collected: Vec<u8> = tail_big.lock().unwrap().iter().copied().collect();
        assert_eq!(collected.len(), MAX_STDERR_BYTES);
        assert!(collected.ends_with(trailer));
        assert_eq!(collected, oversized[oversized.len() - MAX_STDERR_BYTES..]);
    }
}
