//! Runs one program on the person's computer and returns what it printed.
//! The real runner starts it with an empty environment plus exactly the
//! variables it is given, in a folder of Zbase's own, feeds it the input, reads
//! at most a fixed amount of output, and ends it (with everything it started,
//! on Mac and Linux) when time runs out or the work is cancelled. Error output
//! is discarded: it is never read, kept or logged.
use std::{
    ffi::OsString,
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// The most output one run may print; more is a failure, never a partial
/// answer.
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// The name of the one folder Zbase runs the assistant in, under a base folder.
const RUN_FOLDER_NAME: &str = "zbase-catch-up-run";

/// How often a running program is checked for time-out and cancel.
const POLL: Duration = Duration::from_millis(50);

/// How long output may keep arriving after the program itself has ended (a
/// process it started may hold the pipe open) before that group is ended too.
const EXIT_GRACE: Duration = Duration::from_millis(500);

/// How long, after the program is ended, to wait for its last output.
const READER_WAIT: Duration = Duration::from_secs(2);

/// Every program group Zbase has started and not yet ended: the process id of
/// the group's leader (which is also the group's id) and the run folder it
/// works in. An entry is removed in the same step in which its leader is
/// reaped, so a group is only ever ended while Zbase still holds the leader
/// and its id cannot have been given to anything else.
struct Registered {
    pid: u32,
    folder: PathBuf,
}

struct Register {
    groups: Vec<Registered>,
    /// Set when the app is closing: nothing new is started after this.
    closing: bool,
}

static REGISTER: Mutex<Register> = Mutex::new(Register {
    groups: Vec::new(),
    closing: false,
});

fn register() -> MutexGuard<'static, Register> {
    REGISTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Ends every program group that is running, on the calling thread, and then
/// empties the folder each worked in.
pub fn end_all_runs() {
    let mut register = register();
    end_groups(&mut register, None);
}

/// The same for the app closing: nothing is started afterward either.
pub fn end_all_runs_for_quit() {
    let mut register = register();
    register.closing = true;
    end_groups(&mut register, None);
}

/// The same, only for runs working under `base`: lets a test end its own runs
/// through exactly the code the app uses, without touching other tests' runs.
#[cfg(test)]
pub fn end_runs_under(base: &Path) {
    let mut register = register();
    end_groups(&mut register, Some(base));
}

fn end_groups(register: &mut Register, only_under: Option<&Path>) {
    let (ended, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut register.groups)
        .into_iter()
        .partition(|group| only_under.is_none_or(|base| group.folder.starts_with(base)));
    register.groups = kept;
    for group in ended {
        kill_process_group(group.pid);
        empty_run_folder(&group.folder);
    }
}

/// One run: the program, its arguments and environment (nothing else is
/// passed on), the folder it starts in, what it reads, and how long it has.
pub struct RunRequest {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    pub cwd: PathBuf,
    pub stdin: Vec<u8>,
    pub timeout: Duration,
}

impl std::fmt::Debug for RunRequest {
    /// Shows sizes and the program, never the environment or the input.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunRequest")
            .field("program", &self.program)
            .field("args", &self.args.len())
            .field("env", &self.env.len())
            .field("stdin_bytes", &self.stdin.len())
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// What a finished run printed. `exit_code` is `None` when it was ended by a
/// signal.
pub struct RunOutput {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
}

impl std::fmt::Debug for RunOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunOutput")
            .field("exit_code", &self.exit_code)
            .field("stdout_bytes", &self.stdout.len())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunError {
    CouldNotStart,
    TimedOut,
    TooMuchOutput,
    Cancelled,
}

pub trait ProcessRunner: Send + Sync {
    /// Runs the request. Never starts the program if `cancel` is already set;
    /// ends it when `cancel` becomes set or the time is up.
    fn run(&self, request: RunRequest, cancel: &AtomicBool) -> Result<RunOutput, RunError>;
}

/// The real runner.
pub struct SystemRunner;

impl ProcessRunner for SystemRunner {
    fn run(&self, request: RunRequest, cancel: &AtomicBool) -> Result<RunOutput, RunError> {
        if cancel.load(Ordering::SeqCst) {
            return Err(RunError::Cancelled);
        }
        let mut command = Command::new(&request.program);
        command
            .args(&request.args)
            .env_clear()
            .envs(request.env.iter().map(|(name, value)| (name, value)))
            .current_dir(&request.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Its own process group, so ending the run ends what it started.
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window.
            command.creation_flags(0x0800_0000);
        }
        // Registered before anything else can end it, and refused if the app
        // is already closing.
        let mut child = {
            let mut register = register();
            if register.closing {
                return Err(RunError::Cancelled);
            }
            let child = command.spawn().map_err(|_| RunError::CouldNotStart)?;
            register.groups.push(Registered {
                pid: child.id(),
                folder: request.cwd.clone(),
            });
            child
        };

        // The input is written on its own thread so a program that does not
        // read cannot hold this one up; a closed pipe is not an error here.
        if let Some(mut stdin) = child.stdin.take() {
            let input = request.stdin;
            thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }

        let overflow = Arc::new(AtomicBool::new(false));
        let (output_tx, output_rx) = mpsc::channel::<Vec<u8>>();
        if let Some(mut stdout) = child.stdout.take() {
            let overflow = overflow.clone();
            thread::spawn(move || {
                let mut collected: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 16 * 1024];
                loop {
                    match stdout.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            collected.extend_from_slice(&chunk[..read]);
                            if collected.len() > MAX_OUTPUT_BYTES {
                                overflow.store(true, Ordering::SeqCst);
                                break;
                            }
                        }
                    }
                }
                let _ = output_tx.send(collected);
            });
        } else {
            let _ = output_tx.send(Vec::new());
        }
        let pid = child.id();

        let started = Instant::now();
        let mut exit_code: Option<Option<i32>> = None;
        let mut exited_at: Option<Instant> = None;
        let mut stdout: Option<Vec<u8>> = None;
        let failure = loop {
            if cancel.load(Ordering::SeqCst) {
                break Some(RunError::Cancelled);
            }
            if overflow.load(Ordering::SeqCst) {
                break Some(RunError::TooMuchOutput);
            }
            if exit_code.is_none() {
                // Reaping and leaving the register happen in one step.
                let mut register = register();
                match child.try_wait() {
                    Ok(Some(status)) => {
                        register.groups.retain(|group| group.pid != pid);
                        exit_code = Some(status.code());
                        exited_at = Some(Instant::now());
                    }
                    Ok(None) => {}
                    Err(_) => {
                        drop(register);
                        break Some(RunError::CouldNotStart);
                    }
                }
            }
            if stdout.is_none() {
                match output_rx.try_recv() {
                    Ok(bytes) => stdout = Some(bytes),
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(mpsc::TryRecvError::Disconnected) => stdout = Some(Vec::new()),
                }
            }
            if exit_code.is_some() && stdout.is_some() {
                break None;
            }
            if let Some(at) = exited_at
                && at.elapsed() > EXIT_GRACE
            {
                // The program ended but something it started still holds the
                // output open: take what arrived and go on without waiting.
                break None;
            }
            if started.elapsed() >= request.timeout {
                break Some(RunError::TimedOut);
            }
            thread::sleep(POLL);
        };

        // A program still running is ended with everything in its group while
        // Zbase still holds it. After a normal exit the group is not touched:
        // its id may belong to something else by now.
        if exit_code.is_none() {
            end_registered_group(&mut child);
            exit_code = Some(None);
        }
        if let Some(error) = failure {
            return Err(error);
        }
        // Waits only a moment for the last output; a process outside the group
        // that still holds the pipe cannot hold this run up.
        let stdout = match stdout {
            Some(bytes) => bytes,
            None => output_rx.recv_timeout(READER_WAIT).unwrap_or_default(),
        };
        if overflow.load(Ordering::SeqCst) || stdout.len() > MAX_OUTPUT_BYTES {
            return Err(RunError::TooMuchOutput);
        }
        Ok(RunOutput {
            exit_code: exit_code.flatten(),
            stdout,
        })
    }
}

/// Ends the program and, on Mac and Linux, every process in its group, then
/// reaps it. The register lock is held from the signal to the reaping, so the
/// leader's id cannot be reused in between.
fn end_registered_group(child: &mut Child) {
    let pid = child.id();
    let mut register = register();
    kill_process_group(pid);
    let _ = child.kill();
    let _ = child.wait();
    register.groups.retain(|group| group.pid != pid);
}

/// Ends every process left in the group the run created (Mac and Linux).
fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: killpg only sends a signal to the group this run created.
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// The one fixed run folder under `base`, created owner-only (0700 on Unix)
/// and emptied. A link or a file standing where the folder should be is
/// removed (never followed) and replaced by a real folder. A folder that
/// belongs to someone else is an error, never used.
pub fn prepare_run_folder(base: &Path) -> io::Result<PathBuf> {
    prepare_named_folder(base, RUN_FOLDER_NAME)
}

fn prepare_named_folder(base: &Path, name: &str) -> io::Result<PathBuf> {
    let dir = base.join(name);
    match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            if !is_ours(&meta) {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            empty_run_folder(&dir);
        }
        Ok(_) => {
            // A link, a file or anything else: remove what stands there
            // without following it.
            fs::remove_file(&dir).or_else(|_| fs::remove_dir(&dir))?;
        }
        Err(_) => {}
    }
    if !dir.is_dir() {
        fs::create_dir_all(base)?;
        create_private_dir(&dir)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

/// Whether the person running Zbase owns this (always true off Unix).
fn is_ours(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and cannot fail.
        meta.uid() == unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

/// The run folder for one run, held for the run's whole length: on Mac and
/// Linux an exclusive file lock beside the folder keeps a second copy of the
/// app out of it. Emptied when dropped.
pub struct RunFolder {
    path: PathBuf,
    _lock: Option<fs::File>,
}

impl RunFolder {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RunFolder {
    fn drop(&mut self) {
        empty_run_folder(&self.path);
    }
}

/// Takes the run folder and its file lock, one fixed name for the person.
/// `base` must be a full path (and is the person's own folder: see the
/// summarizer's surroundings). Waiting for another copy of the app counts
/// against `deadline` (`TimedOut`) and ends at once if `cancel` is set
/// (`Interrupted`); a folder or lock file that is not the person's own, or
/// any lock error, is an error and never a retry.
pub fn acquire_run_folder(
    base: &Path,
    cancel: &AtomicBool,
    deadline: Instant,
) -> io::Result<RunFolder> {
    if !base.is_absolute() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    fs::create_dir_all(base)?;
    let lock = lock_beside(base, RUN_FOLDER_NAME, cancel, deadline)?;
    let path = prepare_named_folder(base, RUN_FOLDER_NAME)?;
    Ok(RunFolder { path, _lock: lock })
}

/// The exclusive lock file `<name>.lock` beside the run folder (Unix only).
#[cfg(unix)]
fn lock_beside(
    base: &Path,
    name: &str,
    cancel: &AtomicBool,
    deadline: Instant,
) -> io::Result<Option<fs::File>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::os::unix::io::AsRawFd;
    let path = base.join(format!("{name}.lock"));
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    let meta = file.metadata()?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    loop {
        // SAFETY: the descriptor is open for as long as `file` lives.
        let taken = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if taken == 0 {
            return Ok(Some(file));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::WouldBlock {
            // Any lock error other than "held by another" is final.
            return Err(error);
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        thread::sleep(POLL);
    }
}

#[cfg(not(unix))]
fn lock_beside(_: &Path, _: &str, _: &AtomicBool, _: Instant) -> io::Result<Option<fs::File>> {
    Ok(None)
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(dir)
    }
}

/// Removes everything inside the run folder. Links are removed, never
/// followed. Does nothing if `dir` itself is a link.
pub fn empty_run_folder(dir: &Path) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
                let _ = fs::remove_dir_all(&path);
            }
            Ok(_) => {
                let _ = fs::remove_file(&path);
            }
            Err(_) => {}
        }
    }
}
