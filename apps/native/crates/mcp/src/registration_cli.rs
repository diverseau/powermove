//! Real native Claude Code registration adapter. Run on the Settings worker.
//! Uses argv directly, bounded nonblocking pipes, no shell or credential copying.
use crate::{Error, Result, registration::ClaudeCli};
use std::{
    collections::BTreeMap,
    io::{self, Read},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
const OUTPUT_LIMIT: usize = 1024 * 1024;
pub struct NativeClaudeCli {
    executable: PathBuf,
    cwd: PathBuf,
    environment: BTreeMap<String, String>,
    timeout: Duration,
}
impl NativeClaudeCli {
    /// The application supplies its discovered native CLI and explicit user
    /// configuration environment. This constructor performs no registration.
    pub fn new(executable: PathBuf, cwd: PathBuf, environment: BTreeMap<String, String>) -> Self {
        Self {
            executable,
            cwd,
            environment,
            timeout: Duration::from_secs(60),
        }
    }
    /// Hosts/tests may shorten the deadline, never extend the shipped ceiling.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.min(Duration::from_secs(60));
        self
    }
}
#[cfg(unix)]
fn nonblocking(pipe: &impl std::os::fd::AsRawFd) -> io::Result<()> {
    // SAFETY: the borrowed fd is live; F_GETFL/F_SETFL change only its status flags.
    let flags = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL) };
    if flags == -1
        || unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(unix)]
fn drain(pipe: &mut impl Read, output: &mut Vec<u8>) -> io::Result<bool> {
    let mut buffer = [0; 8192];
    // Bound each poll even if a broken CLI writes continuously.
    for _ in 0..32 {
        match pipe.read(&mut buffer) {
            Ok(0) => return Ok(true),
            Ok(n) => {
                if output.len() + n > OUTPUT_LIMIT {
                    return Err(io::Error::other(
                        "Claude Code registration output exceeded 1 MiB",
                    ));
                }
                output.extend_from_slice(&buffer[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}
/// The CLI's last line of output (at most 240 UTF-16 units), or a general
/// message when it said nothing.
fn failure(out: &[u8], err: &[u8]) -> Error {
    let message = format!(
        "{}\n{}",
        String::from_utf8_lossy(out),
        String::from_utf8_lossy(err)
    );
    let last = pm_model::json::js_trim(&message)
        .split('\n')
        .next_back()
        .unwrap_or("");
    Error::invalid(if last.is_empty() {
        "Claude Code could not change its settings.".into()
    } else {
        let mut units = 0;
        last.chars()
            .take_while(|c| {
                units += c.len_utf16();
                units <= 240
            })
            .collect::<String>()
    })
}
/// Windows: the CLI runs in a job (Windows' process group), its pipes read
/// to their end on threads, at most 1 MiB each; at the deadline the job and
/// everything in it ends.
#[cfg(windows)]
impl ClaudeCli for NativeClaudeCli {
    fn run_mcp(&self, args: &[String]) -> Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let job = pm_os::process::Job::new()?;
        let mut child = Command::new(&self.executable)
            .arg("mcp")
            .args(args)
            .current_dir(&self.cwd)
            .env_clear()
            .envs(&self.environment)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        if let Err(e) = job.assign(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.into());
        }
        let (sender, results) = std::sync::mpsc::channel();
        let pipes: [(usize, Box<dyn Read + Send>); 2] = [
            (0, Box::new(child.stdout.take().expect("piped stdout"))),
            (1, Box::new(child.stderr.take().expect("piped stderr"))),
        ];
        for (stream, pipe) in pipes {
            let sender = sender.clone();
            thread::spawn(move || {
                let mut output = Vec::new();
                let read = pipe
                    .take(OUTPUT_LIMIT as u64 + 1)
                    .read_to_end(&mut output)
                    .map(|_| output);
                let _ = sender.send((stream, read));
            });
        }
        drop(sender);
        let deadline = Instant::now() + self.timeout;
        let mut outputs: [Option<Vec<u8>>; 2] = [None, None];
        let outcome = (|| -> Result<()> {
            // Both pipes closed: the CLI and whatever inherited them are done.
            while outputs.iter().any(Option::is_none) {
                let left = deadline.saturating_duration_since(Instant::now());
                match results.recv_timeout(left) {
                    Ok((stream, read)) => {
                        let output = read?;
                        if output.len() > OUTPUT_LIMIT {
                            return Err(Error::invalid(
                                "Claude Code registration output exceeded 1 MiB",
                            ));
                        }
                        outputs[stream] = Some(output);
                    }
                    Err(_) => return Err(Error::invalid("Claude Code registration timed out.")),
                }
            }
            loop {
                if let Some(status) = child.try_wait()? {
                    if status.success() {
                        return Ok(());
                    }
                    let [out, err] = &outputs;
                    return Err(failure(
                        out.as_deref().unwrap_or_default(),
                        err.as_deref().unwrap_or_default(),
                    ));
                }
                if Instant::now() >= deadline {
                    return Err(Error::invalid("Claude Code registration timed out."));
                }
                thread::sleep(Duration::from_millis(2));
            }
        })();
        if outcome.is_err() {
            job.terminate();
        }
        let _ = child.wait();
        outcome
    }
}
#[cfg(unix)]
impl ClaudeCli for NativeClaudeCli {
    fn run_mcp(&self, args: &[String]) -> Result<()> {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new(&self.executable)
            .arg("mcp")
            .args(args)
            .current_dir(&self.cwd)
            .env_clear()
            .envs(&self.environment)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()?;
        let mut reaped = false;
        let outcome = (|| -> Result<()> {
            let mut stdout = child.stdout.take().expect("piped stdout");
            let mut stderr = child.stderr.take().expect("piped stderr");
            nonblocking(&stdout)?;
            nonblocking(&stderr)?;
            let mut out = Vec::new();
            let mut err = Vec::new();
            let deadline = Instant::now() + self.timeout;
            loop {
                let out_done = drain(&mut stdout, &mut out)?;
                let err_done = drain(&mut stderr, &mut err)?;
                // Do not reap while inherited pipes are still open: a timed-out
                // process group must keep its leader pid reserved until kill.
                if out_done
                    && err_done
                    && let Some(status) = child.try_wait()?
                {
                    reaped = true;
                    if status.success() {
                        return Ok(());
                    }
                    return Err(failure(&out, &err));
                }
                if Instant::now() >= deadline {
                    return Err(Error::invalid("Claude Code registration timed out."));
                }
                thread::sleep(Duration::from_millis(2));
            }
        })();
        if outcome.is_err() && !reaped {
            // The worker owns this process group. Stop descendants before reaping;
            // cleanup failure never replaces the original CLI/storage diagnostic.
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.kill();
        }
        let _ = child.wait();
        outcome
    }
}
