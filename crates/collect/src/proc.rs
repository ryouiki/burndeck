//! Child processes for the collectors.
//!
//! Provider children are started without a shell or console window,
//! with piped stdio, inside a job object that kills the whole process tree
//! when the job handle is closed. Nothing started here can outlive the call
//! (or the [`Session`]) that started it, even if burndeck itself crashes.
//!
//! Modes:
//!
//! - [`run`]: start, optionally feed stdin, close stdin, collect stdout
//!   (size-capped) until the process exits or the timeout passes.
//! - `run_streamed`: close stdin and inspect both streams line by line.
//! - [`Session`]: an interactive line-delimited JSON conversation: write a
//!   line, read lines until a predicate matches or a deadline passes.
//!
//! Output of a child may hold identities (e-mail, host name, paths). It is
//! returned to the collector for parsing and classification only; it must
//! not be copied into a `FetchError` detail or a log.

use std::ffi::{c_void, OsStr, OsString};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::{ChildExt, CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use burndeck_core::model::FetchError;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::{
    ResumeThread, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED,
};

/// Default hard limit for one child.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default cap for collected stdout.
pub const DEFAULT_STDOUT_CAP: usize = 4 * 1024 * 1024;
/// How much of stderr is kept (the end of it).
pub const STDERR_TAIL_CAP: usize = 16 * 1024;
/// Longest line a [`Session`] hands out; longer lines are dropped.
pub const MAX_LINE: usize = 4 * 1024 * 1024;

/// After the main process has exited, how long its pipes may stay open
/// (a descendant still holding them) before the tree is killed.
const PIPE_GRACE: Duration = Duration::from_millis(750);
/// How long to wait for a killed tree to disappear.
const KILL_WAIT: Duration = Duration::from_secs(3);

/// Per-owner cancellation, shared by the synchronous and session APIs.
/// Weak references leave normal kill-on-drop ownership with the caller.
#[derive(Clone, Default)]
pub struct Children(Arc<Mutex<Group>>);

#[derive(Default)]
struct Group {
    cancelled: bool,
    jobs: Vec<Weak<Job>>,
}

impl Children {
    pub fn cancel(&self) {
        let mut group = self.0.lock().unwrap_or_else(|p| p.into_inner());
        group.cancelled = true;
        for job in group.jobs.drain(..).filter_map(|job| job.upgrade()) {
            job.terminate();
        }
    }

    pub fn cancelled(&self) -> bool {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).cancelled
    }

    fn register(&self, job: &Arc<Job>) -> bool {
        let mut group = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if group.cancelled {
            return false;
        }
        group.jobs.retain(|j| j.strong_count() != 0);
        group.jobs.push(Arc::downgrade(job));
        true
    }
}

/// What to start and how.
#[derive(Clone)]
pub struct Cmd {
    exe: PathBuf,
    args: Vec<OsString>,
    envs: Vec<(String, String)>,
    env_remove: Vec<String>,
    env_remove_prefixes: Vec<String>,
    cwd: Option<PathBuf>,
    timeout: Duration,
    stdout_cap: usize,
    stdin: Vec<u8>,
    group: Option<Children>,
    statusline: bool,
}

fn git_bash() -> Option<PathBuf> {
    let env_path = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let mut candidates = Vec::new();
    candidates.extend(env_path("CLAUDE_CODE_GIT_BASH_PATH"));
    for root in ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(env_path)
    {
        candidates.push(root.join(r"Git\bin\bash.exe"));
    }
    if let Some(local) = env_path("LOCALAPPDATA") {
        candidates.push(local.join(r"Programs\Git\bin\bash.exe"));
    }
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        if dir.is_absolute() && dir.join("git.exe").is_file() {
            candidates.push(dir.join("bash.exe"));
            candidates.push(dir.join(r"..\bin\bash.exe"));
        }
    }
    candidates
        .into_iter()
        .find(|p| p.is_absolute() && p.is_file())
}

impl Cmd {
    pub fn new(exe: impl Into<PathBuf>) -> Self {
        Cmd {
            exe: exe.into(),
            args: Vec::new(),
            envs: Vec::new(),
            env_remove: Vec::new(),
            env_remove_prefixes: Vec::new(),
            cwd: None,
            timeout: DEFAULT_TIMEOUT,
            stdout_cap: DEFAULT_STDOUT_CAP,
            stdin: Vec::new(),
            group: None,
            statusline: false,
        }
    }

    pub(crate) fn in_group(mut self, group: &Children) -> Self {
        self.group = Some(group.clone());
        self
    }

    /// Match Claude Code's Windows shell. Pass the entire original text as
    /// one argument, including all whitespace, quotes and pipeline stages.
    pub fn statusline_chain(command: &str) -> Option<Self> {
        Self::chain_in(command, git_bash())
    }

    fn chain_in(command: &str, bash: Option<PathBuf>) -> Option<Self> {
        let mut cmd = if let Some(bash) = bash {
            Self::new(bash).args(["-c", command])
        } else {
            let system = PathBuf::from(std::env::var_os("SystemRoot")?);
            Self::new(system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe")).args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                command,
            ])
        };
        cmd.statusline = true;
        Some(cmd)
    }

    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.args.push(arg.as_ref().to_os_string());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args
            .extend(args.into_iter().map(|a| a.as_ref().to_os_string()));
        self
    }

    /// Set a variable for the child, on top of the inherited environment.
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.envs.push((key.into(), value.into()));
        self
    }

    /// Do not pass this inherited variable on.
    pub fn env_remove(mut self, key: impl Into<String>) -> Self {
        self.env_remove.push(key.into());
        self
    }

    /// Do not pass on any inherited variable whose name starts with
    /// `prefix` (ASCII case ignored). Variables set with [`env`](Self::env)
    /// are applied afterwards and survive.
    pub fn env_remove_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.env_remove_prefixes.push(prefix.into());
        self
    }

    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Hard limit. For [`run`] the whole call, for a [`Session`] its
    /// lifetime: no read succeeds after it.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Keep at most this many bytes of stdout ([`run`] only).
    pub fn stdout_cap(mut self, bytes: usize) -> Self {
        self.stdout_cap = bytes;
        self
    }

    /// Bytes written to the child's stdin before it is closed ([`run`] only).
    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = bytes.into();
        self
    }

    pub fn exe(&self) -> &Path {
        &self.exe
    }

    fn to_command(&self) -> Command {
        let mut command = Command::new(&self.exe);
        command.args(&self.args);
        for key in &self.env_remove {
            command.env_remove(key);
        }
        if !self.env_remove_prefixes.is_empty() {
            for (name, _) in std::env::vars_os() {
                let text = name.to_string_lossy();
                let hit = self.env_remove_prefixes.iter().any(|p| {
                    text.get(..p.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(p))
                });
                if hit {
                    command.env_remove(&name);
                }
            }
        }
        for (key, value) in &self.envs {
            command.env(key, value);
        }
        if let Some(dir) = &self.cwd {
            command.current_dir(dir);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW.0 | CREATE_SUSPENDED.0);
        command
    }
}

/// Why a child could not be started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcError {
    /// The executable does not exist.
    NotFound,
    /// The system refused to start it.
    Spawn(io::ErrorKind),
    /// The job object that guarantees the tree kill could not be set up;
    /// the child was not allowed to run.
    Job,
}

impl ProcError {
    /// The matching fetch error, with a fixed phrase.
    pub fn to_fetch_error(self) -> FetchError {
        match self {
            ProcError::NotFound => FetchError::unsupported("executable not found"),
            ProcError::Spawn(_) => FetchError::unsupported("executable could not be started"),
            ProcError::Job => FetchError::unknown("process sandbox could not be created"),
        }
    }
}

impl core::fmt::Display for ProcError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ProcError::NotFound => f.write_str("executable not found"),
            ProcError::Spawn(kind) => write!(f, "spawn failed: {kind:?}"),
            ProcError::Job => f.write_str("job object setup failed"),
        }
    }
}

impl std::error::Error for ProcError {}

/// Result of [`run`].
#[derive(Debug, Clone)]
pub struct Output {
    /// Exit code; `None` when the child was killed by the timeout.
    pub exit_code: Option<i32>,
    /// At most the configured cap of stdout (the beginning).
    pub stdout: Vec<u8>,
    /// The end of stderr, at most [`STDERR_TAIL_CAP`] bytes.
    pub stderr: Vec<u8>,
    /// The timeout passed and the process tree was killed.
    pub timed_out: bool,
    /// stdout was longer than the cap.
    pub stdout_truncated: bool,
    pub elapsed: Duration,
}

impl Output {
    pub fn success(&self) -> bool {
        !self.timed_out && self.exit_code == Some(0)
    }

    /// stdout as text (lossy UTF-8, BOM dropped, trimmed).
    pub fn stdout_text(&self) -> String {
        crate::util::lossy_text(&self.stdout)
    }

    /// stderr as text. For classification only: it may hold identities.
    pub fn stderr_text(&self) -> String {
        crate::util::lossy_text(&self.stderr)
    }
}

/// Run a child to completion.
///
/// stdin receives [`Cmd::stdin`] and is closed. The call returns when the
/// process exits or the timeout passes; in both cases every process the
/// child started is gone when it returns.
pub fn run(cmd: &Cmd) -> Result<Output, ProcError> {
    run_inner(cmd, &mut |_| {})
}

/// Observe bounded lines on both reader threads without retaining output.
/// Readers finish before this returns. None means the deadline expired.
pub(crate) fn run_streamed(
    cmd: &Cmd,
    on_line: impl Fn(&[u8]) + Sync,
) -> Result<Option<i32>, ProcError> {
    let started = Instant::now();
    let (mut child, job) = spawn_in_job(cmd)?;
    drop(child.stdin.take());
    let read = |pipe: Box<dyn Read + Send>| {
        split_lines(BufReader::new(pipe), 32 * 1024, |line| {
            on_line(&line);
            true
        });
    };
    std::thread::scope(|scope| {
        let pipes: [Box<dyn Read + Send>; 2] = [
            Box::new(child.stdout.take().expect("piped stdout")),
            Box::new(child.stderr.take().expect("piped stderr")),
        ];
        for pipe in pipes {
            if let Err(error) = std::thread::Builder::new().spawn_scoped(scope, move || read(pipe))
            {
                job.terminate();
                return Err(ProcError::Spawn(error.kind()));
            }
        }
        let exited = wait_exit(&child, cmd.timeout.saturating_sub(started.elapsed()));
        // Also close pipes held by descendants before joining the readers.
        job.terminate();
        if !exited {
            wait_exit(&child, KILL_WAIT);
            return Ok(None);
        }
        let status = child.wait().map_err(|e| ProcError::Spawn(e.kind()))?;
        Ok(Some(status.code().unwrap_or(1)))
    })
}

fn run_inner(cmd: &Cmd, before_kill: &mut dyn FnMut(&Job)) -> Result<Output, ProcError> {
    let started = Instant::now();
    let (mut child, job) = spawn_in_job(cmd)?;

    // stdin: write what was asked for, then close. On a thread so that a
    // child that never reads cannot block us.
    if let Some(mut stdin) = child.stdin.take() {
        if !cmd.stdin.is_empty() {
            let input = cmd.stdin.clone();
            std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }
    }

    let (tx, rx) = mpsc::channel::<(bool, Vec<u8>, bool)>();
    let mut pending = 0;
    if let Some(stdout) = child.stdout.take() {
        let tx = tx.clone();
        let cap = cmd.stdout_cap;
        pending += 1;
        std::thread::spawn(move || {
            let (bytes, truncated) = read_head(stdout, cap);
            let _ = tx.send((true, bytes, truncated));
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let tx = tx.clone();
        pending += 1;
        std::thread::spawn(move || {
            let bytes = read_tail(stderr, STDERR_TAIL_CAP);
            let _ = tx.send((false, bytes, false));
        });
    }
    drop(tx);

    // For a statusline chain even process startup and pipe draining count
    // against the helper's short time budget.
    let budget = |limit| {
        if cmd.statusline {
            cmd.timeout.saturating_sub(started.elapsed()).min(limit)
        } else {
            limit
        }
    };
    let timed_out = !wait_exit(&child, budget(cmd.timeout));
    if timed_out {
        before_kill(&job);
        job.terminate();
        wait_exit(&child, budget(KILL_WAIT));
    }

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut stdout_truncated = false;
    let mut take = |deadline: Instant, pending: &mut usize| {
        while *pending > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok((true, bytes, truncated)) => {
                    stdout = bytes;
                    stdout_truncated = truncated;
                }
                Ok((false, bytes, _)) => stderr = bytes,
                Err(_) => break,
            }
            *pending -= 1;
        }
    };
    // Normally the pipes reach end-of-file right after the exit. If a
    // descendant keeps them open, it is killed and they close.
    take(Instant::now() + budget(PIPE_GRACE), &mut pending);
    job.terminate();
    take(Instant::now() + budget(KILL_WAIT), &mut pending);

    let exit_code = if timed_out {
        None
    } else {
        child.wait().ok().and_then(|status| status.code())
    };
    Ok(Output {
        exit_code,
        stdout,
        stderr,
        timed_out,
        stdout_truncated,
        elapsed: started.elapsed(),
    })
}

/// Why a [`Session`] read or write did not succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    /// The deadline (or the session's hard timeout) passed.
    Timeout,
    /// The child closed its stdout / exited, or its stdin is gone.
    Closed,
}

impl SessionError {
    /// The matching fetch error, with a fixed phrase.
    pub fn to_fetch_error(self) -> FetchError {
        match self {
            SessionError::Timeout => FetchError::network("no answer from the CLI in time"),
            SessionError::Closed => FetchError::unknown("the CLI exited before answering"),
        }
    }
}

/// How a [`Session`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shutdown {
    /// The child exited by itself after stdin was closed.
    pub graceful: bool,
    /// Exit code when it exited by itself.
    pub exit_code: Option<i32>,
}

/// An interactive child speaking one JSON document per line.
///
/// Dropping the session closes stdin and kills the process tree. Use
/// [`finish`](Self::finish) to give the child a moment to exit by itself
/// first.
pub struct Session {
    child: Child,
    job: Arc<Job>,
    stdin: Option<SyncSender<Vec<u8>>>,
    written: Receiver<io::Result<()>>,
    lines: Receiver<Vec<u8>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    hard_deadline: Instant,
    started: Instant,
    finished: bool,
}

impl Session {
    /// Start the child. [`Cmd::timeout`] becomes the session's hard limit.
    pub fn spawn(cmd: &Cmd) -> Result<Session, ProcError> {
        let started = Instant::now();
        let (mut child, job) = spawn_in_job(cmd)?;
        let (ack, written) = mpsc::sync_channel(1);
        let stdin = child.stdin.take().map(|mut pipe| {
            let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
            std::thread::spawn(move || {
                for bytes in rx {
                    let result = pipe.write_all(&bytes).and_then(|()| pipe.flush());
                    if ack.send(result).is_err() {
                        break;
                    }
                }
            });
            tx
        });

        // One queued line plus the reader's in-progress line: at most 8 MiB.
        let (tx, lines) = line_queue();
        if let Some(stdout) = child.stdout.take() {
            std::thread::spawn(move || pump_lines(stdout, tx, MAX_LINE));
        }
        let stderr = Arc::new(Mutex::new(Vec::new()));
        if let Some(pipe) = child.stderr.take() {
            let sink = Arc::clone(&stderr);
            std::thread::spawn(move || pump_tail(pipe, sink, STDERR_TAIL_CAP));
        }
        Ok(Session {
            child,
            job,
            stdin,
            written,
            lines,
            stderr,
            hard_deadline: started + cmd.timeout,
            started,
            finished: false,
        })
    }

    /// Write one line. `line` must not contain a line break.
    pub fn send_line(&mut self, line: &str) -> Result<(), SessionError> {
        if Instant::now() >= self.hard_deadline {
            self.job.terminate();
            return Err(SessionError::Timeout);
        }
        let stdin = self.stdin.as_ref().ok_or(SessionError::Closed)?;
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend(line.bytes().filter(|b| *b != b'\n' && *b != b'\r'));
        bytes.push(b'\n');
        stdin.try_send(bytes).map_err(|_| SessionError::Closed)?;
        let left = self.hard_deadline.saturating_duration_since(Instant::now());
        match self.written.recv_timeout(left) {
            Ok(Ok(())) if Instant::now() < self.hard_deadline => Ok(()),
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => Err(SessionError::Closed),
            _ => {
                self.job.terminate();
                Err(SessionError::Timeout)
            }
        }
    }

    /// Write one JSON document as a line.
    pub fn send_json(&mut self, value: &serde_json::Value) -> Result<(), SessionError> {
        self.send_line(&value.to_string())
    }

    /// The next non-empty line, waiting until `deadline` at most.
    pub fn read_line(&mut self, deadline: Instant) -> Result<String, SessionError> {
        let deadline = deadline.min(self.hard_deadline);
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            if Instant::now() >= self.hard_deadline {
                self.job.terminate();
            }
            return Err(SessionError::Timeout);
        }
        let result = self.lines.recv_timeout(left);
        if Instant::now() >= deadline {
            if Instant::now() >= self.hard_deadline {
                self.job.terminate();
            }
            return Err(SessionError::Timeout);
        }
        match result {
            Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
            Err(RecvTimeoutError::Timeout) => Err(SessionError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(SessionError::Closed),
        }
    }

    /// Read lines until one is a JSON document for which `matches` returns
    /// true, and return it. Lines that are not JSON and documents that do
    /// not match are skipped.
    pub fn read_json_until(
        &mut self,
        deadline: Instant,
        mut matches: impl FnMut(&serde_json::Value) -> bool,
    ) -> Result<serde_json::Value, SessionError> {
        loop {
            let line = self.read_line(deadline)?;
            let Ok(value) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
                continue;
            };
            if matches(&value) {
                return Ok(value);
            }
        }
    }

    /// Close the child's stdin (end-of-file is how a stdio server is asked
    /// to exit).
    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// The end of what the child wrote to stderr so far. For
    /// classification only: it may hold identities.
    pub fn stderr_tail(&self) -> String {
        let bytes = self.stderr.lock().map(|b| b.clone()).unwrap_or_default();
        crate::util::lossy_text(&bytes)
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// The instant after which no read succeeds.
    pub fn hard_deadline(&self) -> Instant {
        self.hard_deadline
    }

    /// Close stdin, wait up to `grace` for the child to exit by itself,
    /// then kill whatever is left of its process tree.
    pub fn finish(mut self, grace: Duration) -> Shutdown {
        self.shutdown(grace)
    }

    fn shutdown(&mut self, grace: Duration) -> Shutdown {
        if self.finished {
            return Shutdown {
                graceful: false,
                exit_code: None,
            };
        }
        self.finished = true;
        self.stdin = None;
        let graceful = wait_exit(
            &self.child,
            grace.min(self.hard_deadline.saturating_duration_since(Instant::now())),
        );
        self.job.terminate();
        if !graceful {
            wait_exit(&self.child, KILL_WAIT);
        }
        let status = self.child.try_wait().ok().flatten();
        Shutdown {
            graceful,
            exit_code: status.and_then(|s| s.code()).filter(|_| graceful),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shutdown(Duration::ZERO);
    }
}

// ---------------------------------------------------------------------------
// job object

/// A job object with kill-on-close. Closing the handle (drop, or the death
/// of this process) kills every process in it.
struct Job(HANDLE);

// SAFETY: a job handle is a process-wide kernel handle; using it from
// another thread is allowed.
unsafe impl Send for Job {}
// SAFETY: job methods only call thread-safe kernel operations. Arc keeps
// the handle open for the duration of a concurrent terminate call.
unsafe impl Sync for Job {}

impl Job {
    fn new() -> Result<Job, ProcError> {
        // SAFETY: plain Win32 calls with valid arguments; the handle is
        // owned by the returned value.
        unsafe {
            let handle = CreateJobObjectW(None, PCWSTR::null()).map_err(|_| ProcError::Job)?;
            let job = Job(handle);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .map_err(|_| ProcError::Job)?;
            Ok(job)
        }
    }

    fn assign(&self, child: &Child) -> bool {
        // SAFETY: both handles are valid for the duration of the call.
        unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle())).is_ok() }
    }

    /// Kill every process in the job. Harmless when it is already empty.
    fn terminate(&self) {
        // SAFETY: the handle is valid until drop.
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }

    /// Process ids currently in the job (the tree-kill test looks at them).
    #[cfg(test)]
    fn pids(&self) -> Vec<u32> {
        use windows::Win32::System::JobObjects::{
            JobObjectBasicProcessIdList, QueryInformationJobObject, JOBOBJECT_BASIC_PROCESS_ID_LIST,
        };
        // The list is a header followed by pointer-sized ids; a usize
        // buffer gives it the right alignment and room for SLOTS ids.
        const SLOTS: usize = 1024;
        let mut buffer = vec![0usize; 2 + SLOTS];
        // SAFETY: the buffer is as large as the size passed, and the header
        // and the ids are read back from inside that same buffer.
        unsafe {
            let ok = QueryInformationJobObject(
                self.0,
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr().cast::<c_void>(),
                (buffer.len() * size_of::<usize>()) as u32,
                None,
            )
            .is_ok();
            if !ok {
                return Vec::new();
            }
            let list = buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
            let listed = ((*list).NumberOfProcessIdsInList as usize).min(SLOTS);
            let ids = std::ptr::addr_of!((*list).ProcessIdList).cast::<usize>();
            std::slice::from_raw_parts(ids, listed)
                .iter()
                .map(|id| *id as u32)
                .collect()
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Start the child suspended, put it in a fresh job, then let it run: no
/// descendant can be created outside the job.
fn spawn_in_job(cmd: &Cmd) -> Result<(Child, Arc<Job>), ProcError> {
    let job = Arc::new(Job::new()?);
    if cmd.group.as_ref().is_some_and(Children::cancelled) {
        return Err(ProcError::Job);
    }
    let mut child = cmd.to_command().spawn().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => ProcError::NotFound,
        kind => ProcError::Spawn(kind),
    })?;
    if !job.assign(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ProcError::Job);
    }
    // Register while still suspended. A concurrent shutdown either sees the
    // assigned job or prevents the child from being resumed at all.
    if cmd.group.as_ref().is_some_and(|g| !g.register(&job)) {
        job.terminate();
        let _ = child.wait();
        return Err(ProcError::Job);
    }
    // SAFETY: the thread handle belongs to the child we just created.
    let resumed = unsafe { ResumeThread(HANDLE(child.main_thread_handle().as_raw_handle())) };
    if resumed == u32::MAX {
        job.terminate();
        let _ = child.wait();
        return Err(ProcError::Spawn(io::ErrorKind::Other));
    }
    Ok((child, job))
}

/// Wait for the process to exit. True when it has.
fn wait_exit(child: &Child, timeout: Duration) -> bool {
    // u32::MAX would mean "wait for ever".
    let millis = u32::try_from(timeout.as_millis())
        .unwrap_or(u32::MAX)
        .min(u32::MAX - 1);
    // SAFETY: the process handle is valid while `child` is alive.
    unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), millis) == WAIT_OBJECT_0 }
}

// ---------------------------------------------------------------------------
// pipe readers

/// Read to end-of-file, keeping the first `cap` bytes.
fn read_head(mut pipe: impl Read, cap: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = cap.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..n.min(room)]);
                truncated |= n > room;
            }
        }
    }
    (kept, truncated)
}

fn push_tail(kept: &mut Vec<u8>, chunk: &[u8], cap: usize) {
    kept.extend_from_slice(chunk);
    if kept.len() > cap {
        let cut = kept.len() - cap;
        kept.drain(..cut);
    }
}

/// Read to end-of-file, keeping the last `cap` bytes.
fn read_tail(mut pipe: impl Read, cap: usize) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 8 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => push_tail(&mut kept, &chunk[..n], cap),
        }
    }
    kept
}

fn pump_tail(mut pipe: ChildStderr, sink: Arc<Mutex<Vec<u8>>>, cap: usize) {
    let mut chunk = [0u8; 8 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if let Ok(mut kept) = sink.lock() {
                    push_tail(&mut kept, &chunk[..n], cap);
                }
            }
        }
    }
}

fn line_queue() -> (SyncSender<Vec<u8>>, Receiver<Vec<u8>>) {
    mpsc::sync_channel(1)
}

fn pump_lines(stdout: ChildStdout, tx: SyncSender<Vec<u8>>, max_line: usize) {
    split_lines(
        BufReader::with_capacity(64 * 1024, stdout),
        max_line,
        |line| tx.send(line).is_ok(),
    );
}

/// Feed every non-empty line (without its line break) to `emit` until it
/// returns false. A line longer than `max_line` is dropped as a whole.
fn split_lines(mut reader: impl BufRead, max_line: usize, mut emit: impl FnMut(Vec<u8>) -> bool) {
    let mut line: Vec<u8> = Vec::new();
    let mut oversize = false;
    loop {
        let buffer = match reader.fill_buf() {
            Ok(buffer) if !buffer.is_empty() => buffer,
            _ => break,
        };
        let newline = buffer.iter().position(|b| *b == b'\n');
        let part = &buffer[..newline.unwrap_or(buffer.len())];
        if !oversize {
            if line.len() + part.len() > max_line {
                oversize = true;
                line.clear();
            } else {
                line.extend_from_slice(part);
            }
        }
        let used = newline.map_or(buffer.len(), |i| i + 1);
        reader.consume(used);
        if newline.is_some() {
            let done = std::mem::take(&mut line);
            let was_oversize = std::mem::replace(&mut oversize, false);
            if !was_oversize && !emit_trimmed(done, &mut emit) {
                return;
            }
        }
    }
    if !oversize {
        emit_trimmed(line, &mut emit);
    }
}

fn emit_trimmed(mut line: Vec<u8>, emit: &mut impl FnMut(Vec<u8>) -> bool) -> bool {
    while line.last().is_some_and(|b| *b == b'\r') {
        line.pop();
    }
    if line.iter().all(|b| b.is_ascii_whitespace()) {
        return true;
    }
    emit(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};

    /// A Windows system tool by full path, so that a same-named tool
    /// earlier on PATH (Git Bash, MSYS) cannot be picked up.
    fn system32(name: &str) -> PathBuf {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        Path::new(&root).join("System32").join(name)
    }

    fn cmd_exe() -> Cmd {
        Cmd::new(system32("cmd.exe")).arg("/d").arg("/c")
    }

    fn ping_60s() -> String {
        format!("{} -n 60 127.0.0.1", system32("ping.exe").display())
    }

    fn process_is_alive(pid: u32) -> bool {
        // SAFETY: the handle is checked and closed here.
        unsafe {
            match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                Ok(handle) => {
                    let alive = WaitForSingleObject(handle, 0) != WAIT_OBJECT_0;
                    let _ = CloseHandle(handle);
                    alive
                }
                Err(_) => false,
            }
        }
    }

    #[test]
    fn statusline_shell_receives_one_unmodified_command() {
        let old = r#"  echo "OLD-$((1+2))" | Write-Output  "#;
        let ps = Cmd::chain_in(old, None).unwrap();
        assert_eq!(ps.args.last().unwrap(), old);
        let output = run(&ps.stdin(b"{}".to_vec())).unwrap();
        assert!(output.success(), "{:?}", output.stderr_text());
        assert_eq!(output.stdout_text(), "OLD-3");
        let bash = Cmd::chain_in(old, Some(PathBuf::from("bash.exe"))).unwrap();
        assert_eq!(bash.args, [OsString::from("-c"), OsString::from(old)]);
    }

    #[test]
    fn stdout_queue_backpressures_before_exceeding_eight_mib() {
        let (tx, rx) = line_queue();
        tx.try_send(vec![0; MAX_LINE]).unwrap();
        assert!(matches!(
            tx.try_send(vec![1; MAX_LINE]),
            Err(mpsc::TrySendError::Full(_))
        ));
        assert!(rx.recv().unwrap().len() + MAX_LINE <= 8 * 1024 * 1024);
    }

    #[test]
    fn session_deadline_bounds_blocked_write_and_buffered_reads() {
        let cmd = cmd_exe()
            .arg(format!("echo ready& {}", ping_60s()))
            .timeout(Duration::from_millis(200));
        let mut s = Session::spawn(&cmd).unwrap();
        assert_eq!(
            s.send_line(&"x".repeat(256 * 1024)),
            Err(SessionError::Timeout)
        );
        assert!(s.elapsed() < Duration::from_secs(2));
        assert_eq!(
            s.read_line(Instant::now() + Duration::from_secs(1)),
            Err(SessionError::Timeout)
        );
        let mut s = Session::spawn(&cmd_exe().arg("echo queued& echo two")).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(s.read_line(Instant::now()), Err(SessionError::Timeout));
        assert_eq!(s.read_line(s.hard_deadline()).unwrap(), "queued");
    }

    #[test]
    fn run_collects_stdout_and_exit_code() {
        let out = run(&cmd_exe().arg("echo hello& exit 3")).unwrap();
        assert_eq!(out.stdout_text(), "hello");
        assert_eq!(out.exit_code, Some(3));
        assert!(!out.timed_out);
        assert!(!out.success());
        assert!(!out.stdout_truncated);
    }

    #[test]
    fn run_passes_extra_env_and_removes_by_prefix() {
        std::env::set_var("BDTESTPFX_ONE", "leaked");
        std::env::set_var("BDTESTPFX_TWO", "leaked");
        let out = run(&cmd_exe()
            .arg("echo [%BD_EXTRA%][%BDTESTPFX_ONE%][%BDTESTPFX_TWO%]")
            .env("BD_EXTRA", "value 1")
            .env_remove_prefix("bdtestpfx_")
            .env("BDTESTPFX_TWO", "set again"))
        .unwrap();
        assert!(out.success());
        assert_eq!(
            out.stdout_text(),
            "[value 1][%BDTESTPFX_ONE%][set again]",
            "an unset variable is left unexpanded by cmd"
        );
    }

    #[test]
    fn run_feeds_stdin_and_closes_it() {
        // `sort` only prints after end-of-file on stdin.
        let out = run(&Cmd::new(system32("sort.exe")).stdin("b\r\na\r\n")).unwrap();
        assert!(out.success());
        assert_eq!(out.stdout_text().replace('\r', ""), "a\nb");
    }

    #[test]
    fn run_caps_stdout_and_keeps_stderr_apart() {
        let out = run(&cmd_exe()
            .arg("echo 0123456789& echo oops 1>&2")
            .stdout_cap(4))
        .unwrap();
        assert_eq!(out.stdout, b"0123");
        assert!(out.stdout_truncated);
        assert_eq!(out.stderr_text(), "oops");
        assert!(out.success());
    }

    #[test]
    fn missing_executable_is_not_found() {
        let err = run(&Cmd::new(r"C:\definitely\not\here\nothing.exe")).unwrap_err();
        assert_eq!(err, ProcError::NotFound);
        assert_eq!(
            err.to_fetch_error().class,
            burndeck_core::model::FetchErrorClass::Unsupported
        );
    }

    #[test]
    fn cancellation_stops_only_the_owners_jobs_and_blocks_followups() {
        let group = Children::default();
        let cmd = cmd_exe().arg(ping_60s()).in_group(&group);
        let mut session = Session::spawn(&cmd).unwrap();
        let pid = session.child.id();
        assert!(process_is_alive(pid));
        group.cancel();
        assert!(wait_exit(&session.child, KILL_WAIT));
        assert!(!process_is_alive(pid));
        assert!(session.send_line("ignored").is_err());
        assert!(run(&cmd).is_err());
        assert_eq!(run(&cmd_exe().arg("exit 0")).unwrap().exit_code, Some(0));
    }

    #[test]
    fn timeout_kills_the_whole_sleeping_tree() {
        // cmd.exe waits for ping.exe: a parent and a sleeping grandchild.
        let cmd = cmd_exe()
            .arg(format!("{} >NUL", ping_60s()))
            .timeout(Duration::from_millis(1500));
        let mut tree: Vec<u32> = Vec::new();
        let started = Instant::now();
        let out = run_inner(&cmd, &mut |job| tree = job.pids()).unwrap();
        assert!(out.timed_out);
        assert_eq!(out.exit_code, None);
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the call must not wait for the sleeping child"
        );
        assert!(
            tree.len() >= 2,
            "expected cmd.exe and ping.exe in the job, got {} process(es)",
            tree.len()
        );
        // Termination is asynchronous: allow a moment.
        let deadline = Instant::now() + Duration::from_secs(5);
        while tree.iter().any(|pid| process_is_alive(*pid)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let alive: Vec<&u32> = tree.iter().filter(|pid| process_is_alive(**pid)).collect();
        assert!(alive.is_empty(), "{} process(es) survived", alive.len());
    }

    #[test]
    fn a_descendant_holding_the_pipes_does_not_survive_a_normal_exit() {
        // The parent exits at once; the detached ping keeps stdout open.
        let cmd = cmd_exe()
            .arg(format!("start /b {} & echo parent done", ping_60s()))
            .timeout(Duration::from_secs(10));
        let started = Instant::now();
        let out = run(&cmd).unwrap();
        assert!(!out.timed_out);
        assert!(started.elapsed() < Duration::from_secs(8));
        assert!(out.stdout_text().contains("parent done"));
    }

    /// `cmd /q /k` as a stand-in for a line-oriented server: it executes
    /// each stdin line, so `echo <json>` answers with that JSON line.
    fn echo_server(timeout: Duration) -> Session {
        Session::spawn(
            &Cmd::new(system32("cmd.exe"))
                .args(["/d", "/q", "/k", "echo ready"])
                .env("PROMPT", "$_")
                .timeout(timeout),
        )
        .unwrap()
    }

    #[test]
    fn session_exchanges_json_lines() {
        let mut s = echo_server(Duration::from_secs(20));
        let deadline = Instant::now() + Duration::from_secs(10);
        s.send_line(r#"echo {"method":"noise"}"#).unwrap();
        s.send_line(r#"echo {"id":1,"result":{"ok":true}}"#)
            .unwrap();
        let reply = s
            .read_json_until(deadline, |v| v.get("id") == Some(&json!(1)))
            .unwrap();
        assert_eq!(reply["result"]["ok"], json!(true));

        s.send_line(r#"echo {"id":2,"result":"second"}"#).unwrap();
        let reply = s
            .read_json_until(deadline, |v| v.get("id") == Some(&json!(2)))
            .unwrap();
        assert_eq!(reply["result"], json!("second"));

        let pid = s.pid();
        let end = s.finish(Duration::from_secs(5));
        assert!(end.graceful, "cmd exits when its stdin reaches end-of-file");
        assert!(!process_is_alive(pid));
    }

    #[test]
    fn session_read_times_out_and_drop_kills() {
        let mut s = echo_server(Duration::from_secs(20));
        let started = Instant::now();
        let r = s.read_json_until(Instant::now() + Duration::from_millis(300), |v| {
            v.get("id").is_some()
        });
        assert_eq!(r.unwrap_err(), SessionError::Timeout);
        assert!(started.elapsed() < Duration::from_secs(5));
        let pid = s.pid();
        assert!(process_is_alive(pid));
        drop(s);
        let deadline = Instant::now() + Duration::from_secs(5);
        while process_is_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(!process_is_alive(pid));
    }

    #[test]
    fn session_hard_timeout_caps_every_deadline() {
        let mut s = echo_server(Duration::from_millis(400));
        let started = Instant::now();
        let r = s.read_line(Instant::now() + Duration::from_secs(30));
        // "ready" may or may not have been consumed; drain until the cap.
        let r = match r {
            Ok(_) => loop {
                match s.read_line(Instant::now() + Duration::from_secs(30)) {
                    Ok(_) => continue,
                    Err(e) => break e,
                }
            },
            Err(e) => e,
        };
        assert_eq!(r, SessionError::Timeout);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn session_reports_a_closed_child() {
        let mut s = Session::spawn(&cmd_exe().arg("echo bye")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let r = s.read_json_until(deadline, |_| true);
        assert_eq!(r.unwrap_err(), SessionError::Closed);
    }

    #[test]
    fn split_lines_handles_crlf_blank_and_oversize_lines() {
        let input = b"one\r\n\r\n  \ntwo\nthis line is far too long\nthree".to_vec();
        let mut seen: Vec<String> = Vec::new();
        split_lines(BufReader::with_capacity(4, &input[..]), 10, |line| {
            seen.push(String::from_utf8(line).unwrap());
            true
        });
        assert_eq!(seen, ["one", "two", "three"]);

        let mut first: Vec<String> = Vec::new();
        split_lines(&b"a\nb\nc\n"[..], 10, |line| {
            first.push(String::from_utf8(line).unwrap());
            false
        });
        assert_eq!(first, ["a"]);
    }

    #[test]
    fn head_and_tail_readers() {
        let (head, truncated) = read_head(&b"abcdefgh"[..], 3);
        assert_eq!(head, b"abc");
        assert!(truncated);
        let (head, truncated) = read_head(&b"ab"[..], 3);
        assert_eq!(head, b"ab");
        assert!(!truncated);
        assert_eq!(read_tail(&b"abcdefgh"[..], 3), b"fgh");
        assert_eq!(read_tail(&b"ab"[..], 3), b"ab");
    }
}
