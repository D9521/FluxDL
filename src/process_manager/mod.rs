//! Lifecycle management for the local `aria2c` child process.

pub mod locate;
mod win;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt::{self, Write as _};
use std::io::{self, Read};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub use locate::find_aria2c;

use crate::rpc_client::Aria2Rpc;

const MAX_STDERR_BYTES: usize = 8192;

/// Generates a 64-character lowercase hex `rpc-secret` from 32 OS CSPRNG bytes.
pub fn generate_secret() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;
    let mut out = String::with_capacity(64);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Picks `preferred` on `127.0.0.1` if bindable, otherwise asks the OS for an ephemeral port.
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
            StartError::Exited { code, stderr_tail } => {
                write!(f, "aria2c exited early (code={code:?}): {stderr_tail}")
            }
            StartError::Timeout => f.write_str("timed out waiting for aria2c RPC readiness"),
            StartError::Io(err) => write!(f, "aria2c process I/O error: {err}"),
        }
    }
}

impl std::error::Error for StartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StartError::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for StartError {
    fn from(err: io::Error) -> Self {
        StartError::Io(err)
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
    _job: win::JobHandle,
}

impl Aria2Process {
    /// Spawns `aria2c` with FluxDL RPC arguments, Windows `CREATE_NO_WINDOW`, and Job Object cleanup.
    pub fn spawn(cfg: &SpawnConfig) -> io::Result<Self> {
        let job = win::create_kill_on_close_job()?;

        let mut cmd = std::process::Command::new(&cfg.aria2c);
        let mut conf_arg = OsString::from("--conf-path=");
        conf_arg.push(&cfg.conf);
        cmd.arg(conf_arg)
            .arg("--enable-rpc=true")
            .arg(format!("--rpc-listen-port={}", cfg.port));

        if !cfg.secret.is_empty() {
            cmd.arg(format!("--rpc-secret={}", cfg.secret));
        }

        cmd.arg(format!("--stop-with-process={}", std::process::id()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        win::apply_spawn_flags(&mut cmd);

        let mut child = cmd.spawn()?;
        if let Err(err) = win::assign_child(&job, &child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }

        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_BYTES)));
        let stderr_thread = child.stderr.take().and_then(|stderr| {
            let tail = Arc::clone(&stderr_tail);
            thread::Builder::new()
                .name("aria2-stderr".into())
                .spawn(move || drain_stderr_ring(stderr, tail))
                .ok()
        });

        Ok(Self {
            child,
            stderr_tail,
            stderr_thread,
            exited: false,
            _job: job,
        })
    }

    /// Returns the OS process ID of the managed `aria2c` child.
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Checks non-blockingly whether the child has exited.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let res = self.child.try_wait()?;
        if res.is_some() {
            self.exited = true;
        }
        Ok(res)
    }

    /// Polls `aria2.getVersion` with exponential backoff (100ms -> 1600ms) until ready or `deadline`.
    pub async fn wait_ready(
        &mut self,
        rpc: &mut Aria2Rpc,
        deadline: Duration,
    ) -> Result<String, StartError> {
        let start = tokio::time::Instant::now();
        let end = start + deadline;
        let mut backoff = Duration::from_millis(100);

        loop {
            if let Some(status) = self.child.try_wait()? {
                self.exited = true;
                self.join_stderr_thread();
                return Err(StartError::Exited {
                    code: status.code(),
                    stderr_tail: self.read_stderr_tail(),
                });
            }

            match rpc.get_version().await {
                Ok(info) => return Ok(info.version),
                Err(_) => {
                    // Check immediately after a failed RPC probe in case aria2c exited mid-attempt.
                    if let Some(status) = self.child.try_wait()? {
                        self.exited = true;
                        self.join_stderr_thread();
                        return Err(StartError::Exited {
                            code: status.code(),
                            stderr_tail: self.read_stderr_tail(),
                        });
                    }
                }
            }

            let now = tokio::time::Instant::now();
            if now >= end {
                return Err(StartError::Timeout);
            }

            let remaining = end.saturating_duration_since(now);
            tokio::time::sleep(backoff.min(remaining)).await;
            backoff = (backoff * 2).min(Duration::from_millis(1600));
        }
    }

    /// Gracefully shuts down `aria2c`: `shutdown` (3s) -> `forceShutdown` (2s) -> `kill` + `wait`.
    pub async fn shutdown(mut self, rpc: &mut Aria2Rpc) -> ShutdownReport {
        if let Ok(Some(status)) = self.child.try_wait() {
            self.exited = true;
            self.join_stderr_thread();
            return ShutdownReport {
                outcome: ShutdownOutcome::AlreadyExited,
                exit_code: status.code(),
            };
        }

        let _ = rpc.shutdown().await;
        if let Some(status) = self.wait_exit_for(Duration::from_secs(3)).await {
            self.exited = true;
            self.join_stderr_thread();
            return ShutdownReport {
                outcome: ShutdownOutcome::Graceful,
                exit_code: status.code(),
            };
        }

        let _ = rpc.force_shutdown().await;
        if let Some(status) = self.wait_exit_for(Duration::from_secs(2)).await {
            self.exited = true;
            self.join_stderr_thread();
            return ShutdownReport {
                outcome: ShutdownOutcome::ForcedRpc,
                exit_code: status.code(),
            };
        }

        let _ = self.child.kill();
        let exit_code = self.child.wait().ok().and_then(|s| s.code());
        self.exited = true;
        self.join_stderr_thread();

        ShutdownReport {
            outcome: ShutdownOutcome::Killed,
            exit_code,
        }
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

    fn join_stderr_thread(&mut self) {
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
    }

    fn read_stderr_tail(&self) -> String {
        let guard = self
            .stderr_tail
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.exited = true;
        }
        self.join_stderr_thread();
    }
}

fn drain_stderr_ring(mut stderr: impl Read, tail: Arc<Mutex<VecDeque<u8>>>) {
    let mut buf = [0u8; 1024];
    loop {
        match stderr.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut guard = tail.lock().unwrap_or_else(|p| p.into_inner());
                let slice = if n > MAX_STDERR_BYTES {
                    &buf[n - MAX_STDERR_BYTES..n]
                } else {
                    &buf[..n]
                };
                let excess = guard
                    .len()
                    .saturating_add(slice.len())
                    .saturating_sub(MAX_STDERR_BYTES);
                for _ in 0..excess {
                    guard.pop_front();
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
}
