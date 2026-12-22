//! Windows host PowerShell execution (synchronous and background jobs) for the
//! five hub agents. Output is capped and background logs persist under data/host-jobs.
use std::{
    collections::HashMap,
    fs::OpenOptions,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tokio::{
    process::Command,
    sync::{watch, Semaphore},
};

use crate::{capped, DEFAULT_TIMEOUT, MAX_TIMEOUT};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_BG_RUNNING: usize = 8;
const MAX_SCRIPT: usize = 64_000;
const DEFAULT_TAIL: usize = 80;
const MAX_TAIL: usize = 500;

static HOST_SLOTS: Semaphore = Semaphore::const_new(4);

fn plain(path: &Path) -> String {
    path.to_string_lossy().trim_start_matches(r"\\?\").to_string()
}

/// Validates an optional local drive folder (refuses UNC paths and the secrets folder).
fn resolve_cwd(cwd: Option<&str>, secrets: &Path) -> Result<Option<PathBuf>, String> {
    let Some(raw) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let bytes = raw.as_bytes();
    if !(bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/')) {
        return Err("cwd must be a full local path such as G:\\Repos\\project".into());
    }
    let path = Path::new(raw)
        .canonicalize()
        .map_err(|_| "cwd folder does not exist".to_string())?;
    if !path.is_dir() {
        return Err("cwd is not a folder".into());
    }
    if path.starts_with(secrets) {
        return Err("cwd cannot be inside the hub's secrets folder".into());
    }
    Ok(Some(path))
}

fn write_ps1(path: &Path, script: &str) -> Result<(), String> {
    // Prefix UTF-8 BOM so Windows PowerShell 5.1 reads non-ASCII characters reliably.
    let mut bytes = Vec::with_capacity(script.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(script.as_bytes());
    std::fs::write(path, bytes).map_err(|e| format!("could not write script: {e}"))
}

fn ps_command(script_path: &Path, cwd: Option<&Path>) -> Command {
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script_path)
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = cwd {
        cmd.current_dir(plain(dir));
    }
    cmd
}

struct BgJob {
    owner: String,
    pid: u32,
    started: Instant,
    log_path: PathBuf,
    /// None while running; Some(exit_code) once exited.
    exit: watch::Receiver<Option<i32>>,
}

pub struct Host {
    secrets: PathBuf,
    jobs_dir: PathBuf,
    next_id: Mutex<u64>,
    jobs: Mutex<HashMap<u64, BgJob>>,
}

impl Host {
    pub fn new(jobs_dir: PathBuf) -> std::io::Result<Self> {
        let exe = std::env::current_exe()?.canonicalize()?;
        let secrets = exe.parent().unwrap_or(&exe).to_path_buf();
        std::fs::create_dir_all(&jobs_dir)?;
        // Avoid colliding with log files from an earlier server run.
        let mut max_id = 0u64;
        if let Ok(entries) = std::fs::read_dir(&jobs_dir) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if let Some(rest) = name.strip_prefix("job-") {
                        if let Some(num) = rest.split('.').next().and_then(|n| n.parse::<u64>().ok()) {
                            max_id = max_id.max(num);
                        }
                    }
                }
            }
        }
        Ok(Self {
            secrets,
            jobs_dir,
            next_id: Mutex::new(max_id),
            jobs: Mutex::default(),
        })
    }

    /// Runs a PowerShell script on the Windows host and waits for it to finish.
    pub async fn run(&self, agent: &str, command: &str, cwd: Option<&str>, timeout_seconds: Option<u64>) -> Result<String, String> {
        if command.trim().is_empty() || command.len() > MAX_SCRIPT {
            return Err(format!("command must be 1 to {MAX_SCRIPT} bytes"));
        }
        let dir = resolve_cwd(cwd, &self.secrets)?;
        let seconds = timeout_seconds.unwrap_or(DEFAULT_TIMEOUT).clamp(1, MAX_TIMEOUT);
        let Ok(_slot) = HOST_SLOTS.acquire().await else {
            return Err("server is shutting down".into());
        };
        let mut nonce = [0u8; 8];
        let _ = getrandom::fill(&mut nonce);
        let tag: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let script_path = std::env::temp_dir().join(format!("gemini-hub-{agent}-{tag}.ps1"));
        write_ps1(&script_path, command)?;

        let mut cmd = ps_command(&script_path, dir.as_deref());
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let spawned = cmd.spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::remove_file(&script_path);
                return Err(format!("could not start PowerShell: {e}"));
            }
        };
        let pid = child.id();
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let work = async {
            let (out, err) = tokio::join!(capped(stdout), capped(stderr));
            (child.wait().await, out, err)
        };
        let result = match tokio::time::timeout(Duration::from_secs(seconds), work).await {
            Err(_) => {
                if let Some(pid) = pid {
                    kill_tree(pid).await;
                }
                Err(format!("timed out after {seconds}s"))
            }
            Ok((Err(e), ..)) => Err(format!("lost the process: {e}")),
            Ok((Ok(status), out, err)) => {
                let code = status.code().unwrap_or(-1);
                let text = format!("exit code {code}\n--- stdout\n{out}\n--- stderr\n{err}");
                if status.success() {
                    Ok(text)
                } else {
                    Err(text)
                }
            }
        };
        let _ = std::fs::remove_file(&script_path);
        result
    }

    /// Starts a long-running PowerShell job in the background with a persistent log file.
    pub fn start_bg(self: &Arc<Self>, agent: &str, command: &str, cwd: Option<&str>) -> Result<String, String> {
        if command.trim().is_empty() || command.len() > MAX_SCRIPT {
            return Err(format!("command must be 1 to {MAX_SCRIPT} bytes"));
        }
        let dir = resolve_cwd(cwd, &self.secrets)?;
        let mut jobs = self.jobs.lock().map_err(|_| "job list is broken".to_string())?;
        if jobs.values().filter(|j| j.exit.borrow().is_none()).count() >= MAX_BG_RUNNING {
            return Err(format!("at most {MAX_BG_RUNNING} background host jobs may run at once"));
        }
        let id = {
            let mut next = self.next_id.lock().map_err(|_| "id counter is broken".to_string())?;
            *next += 1;
            *next
        };
        let script_path = self.jobs_dir.join(format!("job-{id}.ps1"));
        let log_path = self.jobs_dir.join(format!("job-{id}.log"));
        write_ps1(&script_path, command)?;

        let out_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)
            .map_err(|e| format!("could not create log file: {e}"))?;
        let err_file = out_file
            .try_clone()
            .map_err(|e| format!("could not clone log handle: {e}"))?;

        let mut cmd = ps_command(&script_path, dir.as_deref());
        cmd.stdin(Stdio::null())
            .stdout(Stdio::from(out_file))
            .stderr(Stdio::from(err_file));
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("could not start background PowerShell job: {e}"))?;
        let pid = child.id().unwrap_or(0);
        let (done, exit) = watch::channel(None);
        jobs.insert(
            id,
            BgJob {
                owner: agent.into(),
                pid,
                started: Instant::now(),
                log_path: log_path.clone(),
                exit,
            },
        );
        println!("host bg job {id}: started by {agent} (pid {pid})");
        tokio::spawn(async move {
            let code = match child.wait().await {
                Ok(status) => status.code().unwrap_or(-1),
                Err(_) => -1,
            };
            println!("host bg job {id}: exited with code {code}");
            let _ = done.send(Some(code));
        });
        Ok(format!(
            "host job {id} started (pid {pid}).\nlog: {}\nCall host_bg_status with job_id {id} to check status and tail output.",
            plain(&log_path)
        ))
    }

    /// Returns status and the last N lines of a background host job's log.
    pub fn status_bg(&self, id: u64, tail_lines: Option<usize>) -> Result<String, String> {
        let (owner, pid, elapsed, log_path, exit_code) = {
            let jobs = self.jobs.lock().map_err(|_| "job list is broken".to_string())?;
            let job = jobs.get(&id).ok_or("no such host background job")?;
            let exit = *job.exit.borrow();
            (job.owner.clone(), job.pid, job.started.elapsed().as_secs(), job.log_path.clone(), exit)
        };
        let state = match exit_code {
            None => "running".to_string(),
            Some(code) => format!("exited (code {code})"),
        };
        let limit = tail_lines.unwrap_or(DEFAULT_TAIL).clamp(1, MAX_TAIL);
        let tail = read_tail(&log_path, limit);
        Ok(format!(
            "job {id} (owner: {owner}, pid: {pid}, elapsed: {elapsed}s): {state}\nlog: {}\n--- tail (last {limit} lines)\n{tail}",
            plain(&log_path)
        ))
    }

    /// Stops a running background host job and its child process tree.
    pub async fn stop_bg(&self, id: u64) -> Result<String, String> {
        let (pid, already_done) = {
            let jobs = self.jobs.lock().map_err(|_| "job list is broken".to_string())?;
            let job = jobs.get(&id).ok_or("no such host background job")?;
            let done = job.exit.borrow().is_some();
            (job.pid, done)
        };
        if already_done {
            return Ok(format!("job {id} already exited"));
        }
        kill_tree(pid).await;
        Ok(format!("sent stop (taskkill /T /F) to job {id} (pid {pid})"))
    }
}

async fn kill_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    let _ = Command::new("taskkill.exe")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

fn read_tail(path: &Path, lines: usize) -> String {
    let Ok(bytes) = std::fs::read(path) else {
        return "[log not readable yet]".into();
    };
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    let mut out = all[start..].join("\n");
    if out.len() > 60_000 {
        let mut idx = out.len() - 60_000;
        while idx < out.len() && !out.is_char_boundary(idx) {
            idx += 1;
        }
        out = format!("[truncated]\n{}", &out[idx..]);
    }
    out
}
