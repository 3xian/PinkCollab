mod error;
mod frame;
mod protocol;

pub use error::{TransportError, TransportErrorKind};
use protocol::{Action, Phase, Progress, Protocol};

use crate::storage::id;
use anyhow::{Context, Result, bail, ensure};
use parking_lot::Mutex;
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::process::Command as TokioCommand;
use tokio::sync::{mpsc, oneshot, watch};

/// Framing limit for a single NDJSON frame in either direction. This is PinkCollab's own bound:
/// an OMP frame that exceeds it ends the session instead of being buffered without limit.
pub const MAX_LINE: usize = 1024 * 1024;

/// Last explicit profile selection, shared with storage discovery. Environment
/// selection is left to OMP when no command-line override was configured.
pub(crate) fn configured_profile(args: &[String]) -> Option<String> {
    args.iter()
        .enumerate()
        .filter_map(|(i, arg)| {
            if arg == "--profile" {
                args.get(i + 1).cloned()
            } else {
                arg.strip_prefix("--profile=").map(str::to_owned)
            }
        })
        .next_back()
}

/// Upper bound for one blocking stdin write. Pipe buffers are small (64 KiB on Windows) while a
/// prompt may be 256 KiB, so a wedged OMP must fail the transport instead of stalling it.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long OMP may take to exit after its stdin closes before it is killed.
const TERMINATE_GRACE: Duration = Duration::from_secs(3);
/// One bounded `omp --version` probe; `unavailable` covers a missing binary and any failure.
pub async fn version(executable: &str) -> String {
    tokio::time::timeout(
        Duration::from_secs(5),
        TokioCommand::new(executable)
            .kill_on_drop(true)
            .arg("--version")
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .filter(|output| output.status.success())
    .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    .unwrap_or_else(|| "unavailable".into())
}

pub enum Output {
    Frame(Value),
    /// Acknowledged by the ordered consumer after all preceding frames have applied.
    Barrier(oneshot::Sender<()>),
    /// The process is gone. `Some` carries why the transport failed, `None` means it exited
    /// normally or because we asked it to.
    Exited(Option<String>),
}

/// Sole owner of the child process. Termination lives here, not in the write path, so neither a
/// blocked stdin write nor a stalled event consumer can keep a stop from taking effect.
struct Process {
    child: Mutex<Child>,
    #[cfg(windows)]
    job: crate::windows_job::Job,
    #[cfg(unix)]
    group_id: i32,
}

impl Process {
    fn spawn(command: &mut Command) -> Result<Self> {
        Self::spawn_contained(
            command,
            #[cfg(windows)]
            None,
        )
    }

    fn spawn_contained(
        command: &mut Command,
        #[cfg(windows)] job: Option<crate::windows_job::Job>,
    ) -> Result<Self> {
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_SUSPENDED);
        #[cfg(unix)]
        command.process_group(0);
        let child = command.spawn().context("cannot start OMP")?;
        #[cfg(windows)]
        let mut child = child;
        #[cfg(windows)]
        let job = match job.map_or_else(
            || crate::windows_job::Job::attach_and_resume(&child),
            |job| job.attach(&child).map(|()| job),
        ) {
            Ok(job) => job,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        };
        Ok(Self {
            #[cfg(unix)]
            group_id: child.id() as i32,
            child: Mutex::new(child),
            #[cfg(windows)]
            job,
        })
    }
    /// Concurrent callers serialize on the child handle and observe the same reaped exit status.
    /// A failed kill or wait is an error, never evidence that the process has exited.
    fn terminate(&self, grace: Duration) -> Result<ExitStatus> {
        let mut child = self.child.lock();
        let deadline = Instant::now() + grace;
        let mut exited = None;
        loop {
            if exited.is_none() {
                exited = child.try_wait().context("cannot inspect OMP process")?;
            }
            if let Some(status) = exited {
                #[cfg(windows)]
                if self.job.empty()? {
                    return Ok(status);
                }
                #[cfg(unix)]
                if !unix_group_has_live_members(self.group_id)? {
                    return Ok(status);
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        #[cfg(windows)]
        {
            self.job.terminate_and_wait()?;
            child.wait().context("cannot reap OMP process")
        }
        #[cfg(unix)]
        {
            // The group is created with OMP as leader and contains its descendants even if
            // the leader has already exited. Killing only `child` would leave them running.
            if unsafe { libc::killpg(self.group_id, libc::SIGKILL) } != 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::ESRCH) {
                    return Err(err).context("cannot kill OMP process group");
                }
            }
            let status = match exited {
                Some(status) => status,
                None => child.wait().context("cannot reap OMP process")?,
            };
            let deadline = Instant::now() + TERMINATE_GRACE;
            while unix_group_has_live_members(self.group_id)? {
                ensure!(Instant::now() < deadline, "OMP process group did not exit");
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(status)
        }
    }
}

/// Runs a bounded finite command under the same containment used by RPC runtimes.
/// The blocking owner always joins its reader after terminating the entire tree.
pub(crate) fn finite_output(
    command: &mut Command,
    timeout: Duration,
    limit: u64,
) -> Result<Vec<u8>> {
    use std::io::Read;
    let process = Process::spawn(command)?;
    let stdout = process.child.lock().stdout.take();
    let stdout = match stdout {
        Some(stdout) => stdout,
        None => {
            process.terminate(Duration::ZERO)?;
            bail!("OMP stdout unavailable");
        }
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut output = Vec::new();
        let result = stdout
            .take(limit + 1)
            .read_to_end(&mut output)
            .map(|_| output);
        let _ = tx.send(result);
    });
    let started = Instant::now();
    let output = rx
        .recv_timeout(timeout)
        .context("OMP command timed out")
        .and_then(|result| result.context("cannot read OMP command output"));
    let output = output.and_then(|output| {
        ensure!(output.len() as u64 <= limit, "OMP command output too large");
        loop {
            if let Some(status) = process.child.lock().try_wait()? {
                ensure!(status.success(), "OMP command failed: {status}");
                return Ok(output);
            }
            ensure!(started.elapsed() < timeout, "OMP command timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let cleanup = process.terminate(Duration::ZERO);
    reader
        .join()
        .map_err(|_| anyhow::anyhow!("OMP command reader panicked"))?;
    cleanup?;
    output
}

/// Identifies this Linux boot so persisted process groups cannot outlive a reboot.
#[cfg(target_os = "linux")]
pub(crate) fn linux_boot_id() -> Result<String> {
    let mut boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .context("cannot read Linux boot ID")?;
    boot_id.truncate(boot_id.trim_end().len());
    let leading = boot_id.len() - boot_id.trim_start().len();
    boot_id.drain(..leading);
    ensure!(!boot_id.is_empty(), "Linux boot ID is empty");
    Ok(boot_id)
}

/// Proves a persisted runtime is gone without signalling it or ignoring descendants.
#[cfg(target_os = "linux")]
pub(crate) fn linux_runtime_exited(boot_id: &str, group_id: i32) -> Result<bool> {
    ensure!(group_id > 0, "invalid OMP process group ID");
    ensure!(!boot_id.trim().is_empty(), "missing Linux boot ID");
    if linux_boot_id()? != boot_id {
        return Ok(true);
    }
    // A leader's exit alone is insufficient. Only ESRCH proves the entire group absent;
    // unlike termination cleanup, even a group containing only zombies stays fail-closed.
    if unsafe { libc::killpg(group_id, 0) } == 0 {
        return Ok(false);
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::ESRCH) {
        return Ok(true);
    }
    Err(err).context("cannot inspect persisted OMP process group")
}

#[cfg(unix)]
fn unix_group_has_live_members(group_id: i32) -> Result<bool> {
    #[cfg(target_os = "macos")]
    {
        // Darwin can return EPERM for killpg(group, 0) while only zombies remain.
        // Inspect members instead, so a dead descendant does not retain the lease.
        mac_group_has_live_members(group_id)
    }
    #[cfg(not(target_os = "macos"))]
    {
        if unsafe { libc::killpg(group_id, 0) } != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                return Ok(false);
            }
            return Err(err).context("cannot inspect OMP process group");
        }
        #[cfg(target_os = "linux")]
        {
            // Linux can retain adopted zombie grandchildren when PID 1 does not reap promptly.
            // Zombies cannot execute, so they must not keep a stopped runtime lease occupied.
            for entry in std::fs::read_dir("/proc").context("cannot inspect OMP process group")? {
                let entry = entry?;
                if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
                    continue;
                }
                let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                    continue;
                };
                let Some((_, fields)) = stat.rsplit_once(") ") else {
                    continue;
                };
                let mut fields = fields.split_whitespace();
                let state = fields.next();
                let _parent = fields.next();
                let process_group = fields.next().and_then(|value| value.parse::<i32>().ok());
                if process_group == Some(group_id) && state != Some("Z") && state != Some("X") {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(true)
        }
    }
}

#[cfg(target_os = "macos")]
fn mac_group_has_live_members(group_id: i32) -> Result<bool> {
    use std::{mem::MaybeUninit, ptr};

    let count = unsafe {
        *libc::__error() = 0;
        libc::proc_listpgrppids(group_id, ptr::null_mut(), 0)
    };
    check_mac_process_list(count)?;
    let mut pids = vec![0_i32; count as usize + 32];
    loop {
        let bytes = (pids.len() * std::mem::size_of::<i32>()) as i32;
        let count = unsafe {
            *libc::__error() = 0;
            libc::proc_listpgrppids(group_id, pids.as_mut_ptr().cast(), bytes)
        };
        check_mac_process_list(count)?;
        if count as usize >= pids.len() {
            ensure!(
                pids.len() < 100_000,
                "OMP process group grew too large to inspect"
            );
            pids.resize(pids.len() * 2, 0);
            continue;
        }
        for &pid in pids.iter().take(count as usize).filter(|&&pid| pid > 0) {
            let mut info = MaybeUninit::<libc::proc_bsdshortinfo>::uninit();
            let size = std::mem::size_of::<libc::proc_bsdshortinfo>() as i32;
            let read = unsafe {
                *libc::__error() = 0;
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDT_SHORTBSDINFO,
                    0,
                    info.as_mut_ptr().cast(),
                    size,
                )
            };
            if read == 0 {
                let err = std::io::Error::last_os_error();
                if matches!(err.raw_os_error(), Some(0) | Some(libc::ESRCH)) {
                    continue;
                }
                return Err(err).context("cannot inspect OMP process group member");
            }
            ensure!(
                read == size,
                "cannot inspect OMP process group member {pid}"
            );
            let info = unsafe { info.assume_init() };
            if info.pbsi_pgid == group_id as u32 && info.pbsi_status != libc::SZOMB {
                return Ok(true);
            }
        }
        return Ok(false);
    }
}

#[cfg(target_os = "macos")]
fn check_mac_process_list(count: i32) -> Result<()> {
    ensure!(count >= 0, "cannot list OMP process group");
    if count == 0 {
        let err = std::io::Error::last_os_error();
        if !matches!(err.raw_os_error(), Some(0) | Some(libc::ESRCH)) {
            return Err(err).context("cannot list OMP process group");
        }
    }
    Ok(())
}

/// Single termination point shared by the reader thread, the writer thread and [`Runtime::stop`].
struct Shutdown {
    process: Arc<Process>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<Value>>>>,
    requested: watch::Sender<bool>,
    exited: watch::Sender<bool>,
    output: mpsc::Sender<Output>,
    finished: Mutex<bool>,
    progress: watch::Sender<Progress>,
}

impl Shutdown {
    /// Idempotent: ends the process, releases every pending request and reports the outcome once.
    fn finish(&self, reason: Option<TransportError>) {
        // Claim the outcome before termination wakes a competing reader with EOF.
        let mut finished = self.finished.lock();
        if *finished {
            return;
        }
        // Fail readiness immediately; process reaping and pending-request release still
        // wait for confirmed termination below.
        if let Some(error) = reason.as_ref() {
            self.progress.send_replace(Progress {
                phase: Phase::Failed(error.clone()),
                deadline: None,
            });
        }
        let status = match self.process.terminate(TERMINATE_GRACE) {
            Ok(status) => status,
            Err(err) => {
                eprintln!("Could not confirm OMP exit: {err:#}");
                return;
            }
        };
        *finished = true;
        drop(finished);
        // A stop we requested is not a crash; `session::exit` already reports it as stopped.
        let reason = reason.or_else(|| {
            (!*self.requested.borrow() && !status.success()).then(|| {
                TransportError::new(TransportErrorKind::Io, "OMP process exited unexpectedly")
            })
        });
        self.progress.send_replace(Progress {
            phase: Phase::Failed(
                reason
                    .clone()
                    .unwrap_or_else(|| TransportError::new(TransportErrorKind::Io, "OMP exited")),
            ),
            deadline: None,
        });
        self.pending.lock().clear();
        let _ = self.exited.send(true);
        let _ = self
            .output
            .blocking_send(Output::Exited(reason.map(|error| error.to_string())));
    }
}

pub struct Runtime {
    input: mpsc::Sender<(Value, oneshot::Sender<Result<()>>)>,
    output: mpsc::WeakSender<Output>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<Value>>>>,
    progress: watch::Receiver<Progress>,
    exited: watch::Receiver<bool>,
    stop: watch::Sender<bool>,
    process: Arc<Process>,
}

impl Runtime {
    #[cfg(target_os = "linux")]
    pub(crate) fn process_group_id(&self) -> i32 {
        self.process.group_id
    }

    pub fn spawn(
        executable: &str,
        args: &[String],
        cwd: &Path,
    ) -> Result<(Arc<Self>, mpsc::Receiver<Output>)> {
        Self::spawn_contained(
            executable,
            args,
            cwd,
            #[cfg(windows)]
            None,
        )
    }

    #[cfg(windows)]
    pub(crate) fn spawn_in_job(
        executable: &str,
        args: &[String],
        cwd: &Path,
        job: crate::windows_job::Job,
    ) -> Result<(Arc<Self>, mpsc::Receiver<Output>)> {
        Self::spawn_contained(executable, args, cwd, Some(job))
    }

    fn spawn_contained(
        executable: &str,
        args: &[String],
        cwd: &Path,
        #[cfg(windows)] job: Option<crate::windows_job::Job>,
    ) -> Result<(Arc<Self>, mpsc::Receiver<Output>)> {
        let mut command = Command::new(executable);
        command
            // `Stdio::piped()` is the only pipe path either `std` or tokio offers here: tokio's
            // process spawn extracts the very same `CreatePipe` handles `std` created, so an
            // explicit `CreatePipe` wrapper (removed in favour of this) would change nothing
            // about how OMP's pipes are allocated. ERROR_PIPE_BUSY (231) is unrelated to that
            // choice and stays an open observation on saturated pipe namespaces.
            .args(["--mode", "rpc-ui"])
            .args(args)
            .current_dir(crate::workspace::display(cwd))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let process = Arc::new(
            Process::spawn_contained(
                &mut command,
                #[cfg(windows)]
                job,
            )
            .with_context(|| format!("cannot start OMP at {executable} in {}", cwd.display()))?,
        );
        let mut child = process.child.lock();
        let stdin = child.stdin.take().context("OMP stdin unavailable")?;
        let stdout = child.stdout.take().context("OMP stdout unavailable")?;
        let (input, mut commands) = mpsc::channel::<(Value, oneshot::Sender<Result<()>>)>(32);
        // Only one parsed logical frame may queue: v2 frames can reach 64 MiB.
        // The reader retains at most one additional frame under backpressure.
        let (output, receiver) = mpsc::channel(1);
        let (progress_tx, progress) = watch::channel(Progress::starting());
        let (exit_tx, exited) = watch::channel(false);
        let (stop, mut stopping) = watch::channel(false);
        let pending = Arc::new(Mutex::new(HashMap::<String, oneshot::Sender<Value>>::new()));
        drop(child);
        let shutdown = Arc::new(Shutdown {
            process: process.clone(),
            pending: pending.clone(),
            requested: stop.clone(),
            exited: exit_tx,
            output: output.clone(),
            finished: Mutex::new(false),
            progress: progress_tx.clone(),
        });
        let reader = shutdown.clone();
        let reader_output = output.clone();
        let reader_pending = pending.clone();
        let mut supervisor = progress.clone();
        let supervisor_shutdown = shutdown.clone();
        tokio::spawn(async move {
            loop {
                let state = supervisor.borrow_and_update().clone();
                if matches!(state.phase, Phase::Failed(_)) {
                    break;
                }
                tokio::select! {
                    changed = supervisor.changed() => if changed.is_err() { break; },
                    _ = async {
                        if let Some(deadline) = state.deadline {
                            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        // Completion wins if the reader published progress at the deadline.
                        if supervisor.has_changed().unwrap_or(false) { continue; }
                        let error = state.timeout_error();
                        let _ = tokio::task::spawn_blocking(move || supervisor_shutdown.finish(Some(error))).await;
                        break;
                    }
                }
            }
        });
        let protocol_input = input.clone();
        std::thread::spawn(move || {
            let mut source = BufReader::new(stdout);
            let mut frame = Vec::with_capacity(8 * 1024);
            let mut protocol = Protocol::new(progress_tx);
            let reason = loop {
                frame.clear();
                match read_frame(&mut source, &mut frame, protocol.frame_limit()) {
                    Ok(0) => {
                        break (protocol.incomplete() && !*reader.requested.borrow()).then(|| {
                            TransportError::new(
                                TransportErrorKind::IncompleteChunk,
                                "OMP EOF during rpc chunk sequence",
                            )
                        });
                    }
                    Ok(_) if frame.len() > protocol.frame_limit() => {
                        break Some(TransportError::new(
                            TransportErrorKind::PhysicalFrameTooLarge,
                            "OMP exceeded the NDJSON transport limit",
                        ));
                    }
                    Ok(_) if frame.last() != Some(&b'\n') => {
                        break Some(TransportError::new(
                            TransportErrorKind::InvalidFrame,
                            "OMP EOF in NDJSON physical frame",
                        ));
                    }
                    Ok(_) => {}
                    Err(error) => {
                        break Some(TransportError::new(
                            TransportErrorKind::Io,
                            format!("OMP output transport failed: {error}"),
                        ));
                    }
                }
                let value = match protocol.accept(&frame) {
                    Ok(Action::Frame(value)) => value,
                    Ok(Action::Pending) => continue,
                    Ok(Action::Command(command)) => {
                        // Only the writer waits on stdin. The reader keeps reading the handshake
                        // response; write failures already converge on Shutdown.
                        let (ack, _written) = oneshot::channel();
                        if protocol_input.blocking_send((command, ack)).is_err() {
                            break Some(TransportError::new(
                                TransportErrorKind::Io,
                                "OMP protocol input closed",
                            ));
                        }
                        continue;
                    }
                    Err(error) => break Some(error),
                };
                if string(&value, "type") == "response"
                    && let Some(responder) = reader_pending.lock().remove(string(&value, "id"))
                {
                    let _ = responder.send(value);
                    continue;
                }
                // All events, including additive text deltas, use lossless backpressure.
                if reader_output.blocking_send(Output::Frame(value)).is_err() {
                    break None;
                }
            };
            drop(protocol);
            reader.finish(reason);
        });
        let writer = shutdown.clone();
        // Writes are blocking, so they run on a dedicated thread and never on a runtime worker.
        // The handle must be resolved here, on the runtime thread: calling `Handle::current()`
        // inside the spawned thread panics and silently kills the writer.
        let runtime = tokio::runtime::Handle::current();
        let writer_progress = progress.clone();
        std::thread::spawn(move || {
            let (reason, stdin) = runtime.block_on(async move {
                let stdin: Arc<Mutex<Option<Box<dyn Write + Send>>>> =
                    Arc::new(Mutex::new(Some(Box::new(stdin))));
                let reason = loop {
                    let command = tokio::select! {
                        _ = stopping.changed() => None,
                        command = commands.recv() => command,
                    };
                    let Some((value, ack)) = command else {
                        break None;
                    };
                    let limit = writer_progress.borrow().frame_limit();
                    let result = write_frame(&stdin, value, limit).await;
                    let failure = result.as_ref().err().map(|err| {
                        TransportError::new(
                            TransportErrorKind::Io,
                            format!("OMP input transport failed: {err:#}"),
                        )
                    });
                    let _ = ack.send(result);
                    if failure.is_some() {
                        break failure;
                    }
                };
                (reason, stdin)
            });
            if reason.is_some() {
                // A timed-out spawn_blocking write can still own `stdin`'s mutex.
                // Terminating OMP first releases that blocked write.
                writer.finish(reason.clone());
            }
            // Releasing the last stdin handle asks OMP to exit on its own.
            let _ = stdin.lock().take();
            writer.finish(reason);
        });
        Ok((
            Arc::new(Self {
                input,
                output: output.downgrade(),
                pending,
                progress,
                exited,
                stop,
                process,
            }),
            receiver,
        ))
    }

    pub async fn wait_ready(&self) -> Result<()> {
        let mut progress = self.progress.clone();
        loop {
            match &progress.borrow_and_update().phase {
                Phase::Ready(_) => return Ok(()),
                Phase::Failed(error) => return Err(error.clone().into()),
                _ => {}
            }
            progress
                .changed()
                .await
                .context("OMP protocol progress closed")?;
        }
    }

    pub async fn write(&self, frame: Value) -> Result<()> {
        self.wait_ready().await?;
        self.write_stdin(frame).await
    }

    pub(crate) async fn cancel_form(&self, request_id: String) -> Result<()> {
        self.write_stdin(json!({"type":"extension_ui_response","id":request_id,"cancelled":true}))
            .await
    }

    async fn write_stdin(&self, frame: Value) -> Result<()> {
        let (ack, rx) = oneshot::channel();
        self.input
            .send((frame, ack))
            .await
            .context("OMP no longer attached")?;
        rx.await.context("OMP input closed")?
    }

    pub async fn request(&self, frame: Value) -> Result<Value> {
        self.request_with_id(id("req_"), frame).await
    }

    pub async fn request_after_write(
        &self,
        frame: Value,
        after_write: impl FnOnce(),
    ) -> Result<Value> {
        self.request_with_id_after_write(id("req_"), frame, after_write)
            .await
    }

    /// A caller-supplied id lets the session controller correlate a later `prompt_result` with
    /// the durable command receipt. OMP echoes this id in the immediate response and terminal
    /// result; it is scoped to this process and never accepted from a client as a raw RPC frame.
    pub async fn request_with_id(&self, request_id: String, frame: Value) -> Result<Value> {
        self.request_with_id_after_write(request_id, frame, || {})
            .await
    }

    /// Reports when the frame reaches OMP, before waiting for its RPC reply.
    pub async fn request_with_id_after_write(
        &self,
        request_id: String,
        mut frame: Value,
        after_write: impl FnOnce(),
    ) -> Result<Value> {
        frame["id"] = json!(request_id);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(request_id.clone(), tx);
        let result = async {
            self.write(frame).await?;
            after_write();
            let response = tokio::time::timeout(Duration::from_secs(15), rx)
                .await
                .map_err(|_| {
                    TransportError::new(TransportErrorKind::Timeout, "OMP response timed out")
                })?
                .map_err(|_| match &self.progress.borrow().phase {
                    Phase::Failed(error) => anyhow::Error::new(error.clone()),
                    _ => anyhow::Error::new(TransportError::new(
                        TransportErrorKind::Io,
                        "OMP exited before response",
                    )),
                })?;
            ensure!(
                response["success"] == true,
                "OMP rejected command: {}",
                string(&response, "error")
            );
            Ok(response)
        }
        .await;
        self.pending.lock().remove(&request_id);
        result
    }

    /// Call after an RPC response, outside controller ordering locks. Responses bypass
    /// the event queue, but every preceding stdout event has already entered it.
    pub(crate) async fn drain_output(&self) -> Result<()> {
        let (ack, drained) = oneshot::channel();
        let output = self
            .output
            .upgrade()
            .context("OMP output producer exited before drain")?;
        output
            .send(Output::Barrier(ack))
            .await
            .context("OMP output consumer closed before drain")?;
        drained
            .await
            .context("OMP output consumer exited before drain")
    }

    /// Ends the OMP process. Bounded by [`TERMINATE_GRACE`]: termination is owned by [`Process`],
    /// so it works even while a write is blocked or a client has stopped draining events.
    pub async fn stop_confirmed(&self) -> Result<()> {
        let _ = self.stop.send(true);
        let process = self.process.clone();
        tokio::time::timeout(
            Duration::from_secs(12),
            tokio::task::spawn_blocking(move || process.terminate(TERMINATE_GRACE)),
        )
        .await
        .context("OMP termination did not finish")?
        .context("OMP terminator failed")??;
        let mut exited = self.exited.clone();
        tokio::time::timeout(Duration::from_secs(12), async {
            while !*exited.borrow() {
                exited
                    .changed()
                    .await
                    .context("OMP exit observation closed")?;
            }
            Ok::<(), anyhow::Error>(())
        })
        .await
        .context("OMP exit was not confirmed")??;
        Ok(())
    }

    pub async fn stop(&self) {
        let _ = self.stop_confirmed().await;
    }

    pub fn alive(&self) -> bool {
        !*self.exited.borrow()
    }
}

impl Drop for Runtime {
    /// Takes the place of tokio's `kill_on_drop`: the last handle must not leave an orphaned OMP.
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        if let Err(err) = self.process.terminate(Duration::ZERO) {
            eprintln!("Could not confirm OMP exit during drop: {err:#}");
        }
    }
}

/// Reads one NDJSON frame without ever buffering more than `MAX_LINE + 1` bytes, so a line that
/// never ends fails the transport instead of growing until the Gateway runs out of memory.
fn read_frame<R: BufRead>(
    source: &mut R,
    frame: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<usize> {
    let mut bounded = std::io::Read::take(&mut *source, (limit + 1) as u64);
    bounded.read_until(b'\n', frame)
}

async fn write_frame(
    pipe: &Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    value: Value,
    limit: usize,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    ensure!(bytes.len() < limit, "OMP frame too large");
    bytes.push(b'\n');
    let pipe = pipe.clone();
    let write = tokio::task::spawn_blocking(move || -> Result<()> {
        let mut guard = pipe.lock();
        let stream = guard.as_mut().context("OMP stdin is closed")?;
        stream.write_all(&bytes)?;
        stream.flush()?;
        Ok(())
    });
    match tokio::time::timeout(WRITE_TIMEOUT, write).await {
        Ok(Ok(result)) => result,
        Ok(Err(join)) => Err(join).context("OMP write task failed"),
        Err(_) => bail!("OMP write timed out after {WRITE_TIMEOUT:?}"),
    }
}

pub fn string<'a>(frame: &'a Value, key: &str) -> &'a str {
    frame.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn text_content(message: &Value) -> String {
    message["content"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|v| v["type"] == "text")
                .map(|v| string(v, "text"))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_else(|| string(message, "content").to_owned())
}

#[cfg(all(test, target_os = "linux"))]
mod linux_exit_tests {
    use super::*;

    struct IsolatedChild(Child);

    impl IsolatedChild {
        fn spawn() -> Self {
            Self(
                Command::new("/bin/sh")
                    .args(["-c", "read line"])
                    .process_group(0)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn isolated child"),
            )
        }

        fn group_id(&self) -> i32 {
            self.0.id() as i32
        }

        fn reap(&mut self) {
            drop(self.0.stdin.take());
            self.0.wait().expect("reap isolated child");
        }
    }

    impl Drop for IsolatedChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn boot_change_proves_runtime_exited_even_with_live_group() {
        let child = IsolatedChild::spawn();
        let old_boot_id = format!("{}-previous", linux_boot_id().unwrap());
        assert!(linux_runtime_exited(&old_boot_id, child.group_id()).unwrap());
    }

    #[test]
    fn invalid_group_cannot_prove_runtime_exited() {
        let boot_id = linux_boot_id().unwrap();
        for group_id in [0, -1, i32::MIN] {
            assert!(linux_runtime_exited(&boot_id, group_id).is_err());
            assert!(linux_runtime_exited("previous-boot", group_id).is_err());
        }
        assert!(linux_runtime_exited("", 1).is_err());
    }

    #[test]
    fn live_group_does_not_prove_runtime_exited() {
        let child = IsolatedChild::spawn();
        let boot_id = linux_boot_id().unwrap();
        assert!(!linux_runtime_exited(&boot_id, child.group_id()).unwrap());
        assert!(child.0.stdin.is_some());
    }

    #[test]
    fn reaped_absent_group_proves_runtime_exited() {
        let mut child = IsolatedChild::spawn();
        let boot_id = linux_boot_id().unwrap();
        let group_id = child.group_id();
        child.reap();
        assert!(linux_runtime_exited(&boot_id, group_id).unwrap());
    }
}
