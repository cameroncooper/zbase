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
pub const READER_WAIT: Duration = Duration::from_secs(2);

/// How long to wait for an ended program to be reaped.
const REAP_WAIT: Duration = Duration::from_secs(2);

/// Every program Zbase has started and not yet reaped. The register owns the
/// child itself, so a run can be ended the same way on every platform: the
/// group (Mac and Linux) and the program are signalled, never waited for under
/// the lock. An entry leaves the register in the same step in which its leader
/// is reaped, so a program is only ever signalled while Zbase still holds it
/// and its id cannot have been given to anything else.
struct Registered {
    pid: u32,
    folder: PathBuf,
    child: Child,
    /// Set when Zbase ended it (turning off, sign-out, quit): the run reports
    /// "cancelled", never a failure to explain.
    ended_by_zbase: bool,
    /// Its run stopped waiting for it to be reaped: the next start reaps it.
    abandoned: bool,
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

/// Ends every program that is running: signals each (and its group), marks it
/// as ended by Zbase and empties its folder. Never waits for anything to
/// exit, so it is safe on the window's thread.
pub fn end_all_runs() {
    // Tests of the window run beside tests that run real programs in the same
    // process, so in a test build the app-wide call does nothing; tests end
    // their own runs through `end_runs_under`, which shares `end_groups`.
    #[cfg(not(test))]
    {
        let mut register = register();
        end_groups(&mut register, None);
    }
}

/// The same for the app closing: nothing is started afterward either.
pub fn end_all_runs_for_quit() {
    // As above: a test build never closes the whole process's register.
    #[cfg(not(test))]
    {
        {
            let mut register = register();
            register.closing = true;
            end_groups(&mut register, None);
        }
        // A short, bounded wait for the ended programs to be reaped, so their
        // folders are emptied before the app goes.
        let give_up = Instant::now() + Duration::from_secs(1);
        loop {
            let mut register = register();
            reap_ended(&mut register);
            let left = register.groups.iter().any(|group| group.ended_by_zbase);
            drop(register);
            if !left || Instant::now() >= give_up {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

/// The same, only for runs working under `base`: lets a test end its own runs
/// through exactly the code the app uses, without touching other tests' runs.
#[cfg(test)]
pub fn end_runs_under(base: &Path) {
    let mut register = register();
    end_groups(&mut register, Some(base));
}

/// How many programs are registered (not yet reaped), for tests.
#[cfg(test)]
pub fn registered_under(base: &Path) -> usize {
    register()
        .groups
        .iter()
        .filter(|group| group.folder.starts_with(base))
        .count()
}

fn end_groups(register: &mut Register, only_under: Option<&Path>) {
    for group in &mut register.groups {
        if only_under.is_none_or(|base| group.folder.starts_with(base)) {
            group.ended_by_zbase = true;
            signal_end(group.pid, &mut group.child);
        }
    }
}

/// Reaps every program that was ended by Zbase and has now exited, emptying
/// its folder only after the reap, so nothing it wrote in between stays.
fn reap_ended(register: &mut Register) {
    let mut at = 0;
    while at < register.groups.len() {
        let group = &mut register.groups[at];
        if group.ended_by_zbase && matches!(group.child.try_wait(), Ok(Some(_))) {
            let group = register.groups.remove(at);
            empty_run_folder(&group.folder);
        } else {
            at += 1;
        }
    }
}

/// Signals the program and, on Mac and Linux, its whole group. Only called
/// with the register lock held, on a program that has not been reaped.
fn signal_end(pid: u32, child: &mut Child) {
    kill_process_group(pid);
    let _ = child.kill();
}

/// What a look at a registered program found.
enum Polled {
    Running,
    /// Reaped (and removed): its exit code and whether Zbase ended it.
    Exited(Option<i32>, bool),
    /// Could not be asked: left registered, never signalled.
    Failed,
}

fn poll(pid: u32) -> Polled {
    let mut register = register();
    let Some(at) = register.groups.iter().position(|group| group.pid == pid) else {
        return Polled::Failed;
    };
    match register.groups[at].child.try_wait() {
        Ok(Some(status)) => {
            let group = register.groups.remove(at);
            if group.ended_by_zbase {
                // Only now, with the program reaped, is its folder emptied.
                empty_run_folder(&group.folder);
            }
            Polled::Exited(status.code(), group.ended_by_zbase)
        }
        Ok(None) => Polled::Running,
        Err(_) => {
            // Unknown whether it was reaped: nothing is signalled, and the
            // entry (and the child) stay, so quit can still end it and the
            // next start can try to reap it. Only the outcome is logged.
            register.groups[at].abandoned = true;
            tracing::info!(outcome = "try_wait_error", "catch_up.runner.poll");
            Polled::Failed
        }
    }
}

/// Ends this run's own program (time limit, cancel, too much output): signals
/// under the lock, then waits outside it, for a short time only, for it to be
/// reaped.
fn end_own(pid: u32) {
    {
        let mut register = register();
        if let Some(group) = register.groups.iter_mut().find(|group| group.pid == pid) {
            signal_end(pid, &mut group.child);
        } else {
            return;
        }
    }
    let give_up = Instant::now() + REAP_WAIT;
    loop {
        match poll(pid) {
            Polled::Running if Instant::now() < give_up => thread::sleep(Duration::from_millis(10)),
            Polled::Running => {
                // Too slow: left for the next start to reap.
                if let Some(group) = register().groups.iter_mut().find(|g| g.pid == pid) {
                    group.abandoned = true;
                }
                return;
            }
            _ => return,
        }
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

    /// The same, giving each output line (without its line end) to `watch` as
    /// it arrives. When `watch` returns false the program is ended at once and
    /// the run returns `Ok` with no exit code and what was read so far. The
    /// default runs to the end and feeds the lines afterward, so a runner
    /// that only knows `run` still works.
    fn run_watched(
        &self,
        request: RunRequest,
        cancel: &AtomicBool,
        watch: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<RunOutput, RunError> {
        let output = self.run(request, cancel)?;
        Ok(feed_lines(output, watch))
    }
}

/// Gives every line of a finished output to `watch`; stops at the first line
/// it refuses, returning what was read up to and including that line.
fn feed_lines(output: RunOutput, watch: &mut dyn FnMut(&[u8]) -> bool) -> RunOutput {
    let mut read: Vec<u8> = Vec::new();
    for line in output.stdout.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        read.extend_from_slice(line);
        read.push(b'\n');
        if !watch(line) {
            return RunOutput {
                exit_code: None,
                stdout: read,
            };
        }
    }
    output
}

/// The real runner.
pub struct SystemRunner;

impl ProcessRunner for SystemRunner {
    fn run(&self, request: RunRequest, cancel: &AtomicBool) -> Result<RunOutput, RunError> {
        run_program(request, cancel, None)
    }

    fn run_watched(
        &self,
        request: RunRequest,
        cancel: &AtomicBool,
        watch: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<RunOutput, RunError> {
        run_program(request, cancel, Some(watch))
    }
}

/// A watch over a run's output lines: false stops the run.
type LineWatch<'a> = &'a mut dyn FnMut(&[u8]) -> bool;

/// The one real run, with or without a watch over its output lines.
fn run_program(
    request: RunRequest,
    cancel: &AtomicBool,
    mut watch: Option<LineWatch<'_>>,
) -> Result<RunOutput, RunError> {
    {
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
        // Refused if the app is already closing; started outside the lock and
        // registered at once, and ended again if the app began closing in
        // between. Programs left unreaped by an earlier run are reaped here.
        {
            let mut register = register();
            if register.closing {
                return Err(RunError::Cancelled);
            }
            register.groups.retain_mut(|group| {
                !group.abandoned || !matches!(group.child.try_wait(), Ok(Some(_)))
            });
        }
        let mut child = command.spawn().map_err(|_| RunError::CouldNotStart)?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        {
            let mut register = register();
            if register.closing {
                signal_end(pid, &mut child);
                drop(register);
                let _ = child.wait();
                return Err(RunError::Cancelled);
            }
            register.groups.push(Registered {
                pid,
                folder: request.cwd.clone(),
                child,
                ended_by_zbase: false,
                abandoned: false,
            });
        }

        // The input is written on its own thread so a program that does not
        // read cannot hold this one up; a closed pipe is not an error here.
        if let Some(mut stdin) = stdin {
            let input = request.stdin;
            thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }

        let overflow = Arc::new(AtomicBool::new(false));
        let (output_tx, output_rx) = mpsc::channel::<Vec<u8>>();
        // Each complete output line, for a watched run, as it arrives.
        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
        let watched = watch.is_some();
        if let Some(mut stdout) = stdout {
            let overflow = overflow.clone();
            thread::spawn(move || {
                let mut collected: Vec<u8> = Vec::new();
                let mut line: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 16 * 1024];
                loop {
                    match stdout.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            collected.extend_from_slice(&chunk[..read]);
                            if watched {
                                for byte in &chunk[..read] {
                                    if *byte == b'\n' {
                                        let _ = line_tx.send(std::mem::take(&mut line));
                                    } else {
                                        line.push(*byte);
                                    }
                                }
                            }
                            if collected.len() > MAX_OUTPUT_BYTES {
                                overflow.store(true, Ordering::SeqCst);
                                break;
                            }
                        }
                    }
                }
                if watched && !line.is_empty() {
                    let _ = line_tx.send(line);
                }
                let _ = output_tx.send(collected);
            });
        } else {
            let _ = output_tx.send(Vec::new());
        }
        // What the watch has been given, and whether it ended the run.
        let mut fed: Vec<u8> = Vec::new();
        let mut stopped = false;
        let started = Instant::now();
        let mut exit_code: Option<Option<i32>> = None;
        let mut exited_at: Option<Instant> = None;
        let mut stdout: Option<Vec<u8>> = None;
        // Whether the program is still registered (not yet reaped).
        let mut registered = true;
        let failure = loop {
            if cancel.load(Ordering::SeqCst) {
                break Some(RunError::Cancelled);
            }
            if overflow.load(Ordering::SeqCst) {
                break Some(RunError::TooMuchOutput);
            }
            if exit_code.is_none() {
                match poll(pid) {
                    Polled::Running => {}
                    Polled::Exited(code, ended_by_zbase) => {
                        registered = false;
                        if ended_by_zbase {
                            break Some(RunError::Cancelled);
                        }
                        exit_code = Some(code);
                        exited_at = Some(Instant::now());
                    }
                    Polled::Failed => {
                        registered = false;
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
            if let Some(watch) = watch.as_mut() {
                while let Ok(line) = line_rx.try_recv() {
                    if line.is_empty() {
                        continue;
                    }
                    fed.extend_from_slice(&line);
                    fed.push(b'\n');
                    if !watch(&line) {
                        stopped = true;
                        break;
                    }
                }
                if stopped {
                    break None;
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
        // Zbase still holds it. After a normal exit nothing is signalled: its
        // id may belong to something else by now.
        if registered {
            end_own(pid);
        }
        if let Some(error) = failure {
            return Err(error);
        }
        // The watch ended the run: what it was given is what was read.
        if stopped {
            return Ok(RunOutput {
                exit_code: None,
                stdout: fed,
            });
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
        let output = RunOutput {
            exit_code: exit_code.flatten(),
            stdout,
        };
        // The lines that arrived after the last look are given to the watch
        // too, so it sees every line of a run that finished by itself.
        if let Some(watch) = watch.as_mut() {
            while let Ok(line) = line_rx.try_recv() {
                if line.is_empty() {
                    continue;
                }
                fed.extend_from_slice(&line);
                fed.push(b'\n');
                if !watch(&line) {
                    return Ok(RunOutput {
                        exit_code: None,
                        stdout: fed,
                    });
                }
            }
        }
        Ok(output)
    }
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
    if fs::symlink_metadata(&dir).is_err() {
        fs::create_dir_all(base)?;
        create_private_dir(&dir)?;
    }
    // Whatever stands there now, looked at without following links: only a
    // real folder that is the person's own is used or changed.
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.file_type().is_symlink() || !is_ours(&meta) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

/// Whether `path` is a real folder (not a link) that belongs to the person
/// running Zbase and, on Unix, that no one else can write to. Trailing separators are
/// dropped first: with one, the system follows a link.
pub fn is_own_real_folder(path: &Path) -> bool {
    let path = without_trailing_separators(path);
    fs::symlink_metadata(&path).is_ok_and(|meta| {
        meta.is_dir()
            && !meta.file_type().is_symlink()
            && is_ours(&meta)
            && !others_can_write(&meta)
    })
}

/// The same path with no trailing separator (`a/b/` becomes `a/b`).
fn without_trailing_separators(path: &Path) -> PathBuf {
    path.components().collect()
}

fn others_can_write(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o022 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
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
    if !is_own_real_folder(base) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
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
