//! Hands a task to a helper agent on this PC, in whatever folder the chat names.
//! Helpers can edit files there (the owner accepted that risk). Only the models
//! below can run, no helper gets a shell, and the hub's secrets stay off limits.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use rmcp::schemars;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::watch,
};

const EFFORT: &str = "medium";
const SONNET: &str = "claude-sonnet-5-6";
const HAIKU: &str = "claude-haiku-5-5";
const OPUS: &str = "claude-opus-5-6";
const HELIUM: &str = "gemini-helium-medium";
const LOCAL: &str = "qwen4-35b-a3b-iq4xs";

const MAX_RUNNING: usize = 2;
/// Bounds how much quota a tricked chat could burn.
const MAX_PER_HOUR: usize = 20;
const JOB_LIMIT: Duration = Duration::from_secs(15 * 60);
/// How long job_result waits before saying "still running".
const WAIT: Duration = Duration::from_secs(40);
const MAX_TASK: usize = 20_000;

#[derive(Clone, Copy, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Worker {
    /// Gemini Helium, medium. A default for doing a task.
    Helium,
    /// Claude Sonnet, medium. A default for doing a task.
    Sonnet,
    /// Claude Haiku, medium. For small, quick tasks.
    Haiku,
    /// Claude Opus, medium. Splits a big task among Sonnet and Haiku helpers.
    Opus,
    /// The model running on the owner's PC.
    Local,
}

struct Job {
    owner: String,
    started: Instant,
    /// None while running.
    result: watch::Receiver<Option<Result<String, String>>>,
}

pub struct Jobs {
    /// The folder with the hub's secrets (next to the exe).
    secrets: PathBuf,
    // ponytail: jobs live in memory and are lost on restart; save them if that bites.
    jobs: Mutex<HashMap<u64, Job>>,
}

/// Some programs choke on the \\?\ form that canonicalize returns.
fn plain(path: &Path) -> String {
    path.to_string_lossy().trim_start_matches(r"\\?\").to_string()
}

/// An existing folder on a local drive. Network paths are refused before they are
/// touched, because opening one sends the Windows login to that server.
fn local_folder(folder: &str) -> Result<PathBuf, String> {
    let bytes = folder.as_bytes();
    if !(bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/')) {
        return Err("folder must be a full path such as D:\\Projects\\app".into());
    }
    let path = Path::new(folder).canonicalize().map_err(|_| "that folder does not exist".to_string())?;
    if !path.is_dir() {
        return Err("that is not a folder".into());
    }
    Ok(path)
}

impl Jobs {
    pub fn new() -> std::io::Result<Self> {
        let exe = std::env::current_exe()?.canonicalize()?;
        let secrets = exe.parent().unwrap_or(&exe).to_path_buf();
        Ok(Self { secrets, jobs: Mutex::default() })
    }

    pub fn start(
        self: &Arc<Self>,
        owner: &str,
        worker: Worker,
        folder: &str,
        task: String,
    ) -> Result<String, String> {
        if task.trim().is_empty() || task.len() > MAX_TASK {
            return Err(format!("task must be 1 to {MAX_TASK} bytes"));
        }
        let path = local_folder(folder)?;
        let inside_secrets = path.starts_with(&self.secrets);
        // Claude and agy take a rule that hides the secrets; the local runner cannot.
        if inside_secrets || (matches!(worker, Worker::Local) && self.secrets.starts_with(&path)) {
            return Err("that folder holds the hub's secrets".into());
        }
        let mut jobs = self.jobs.lock().map_err(|_| "job list is broken".to_string())?;
        if jobs.values().filter(|j| j.result.borrow().is_none()).count() >= MAX_RUNNING {
            return Err("two tasks are already running; wait for one to finish".into());
        }
        if jobs.values().filter(|j| j.started.elapsed() < Duration::from_secs(3600)).count() >= MAX_PER_HOUR {
            return Err("hourly delegation limit reached".into());
        }
        let id = jobs.len() as u64 + 1;
        let (done, result) = watch::channel(None);
        jobs.insert(id, Job { owner: owner.into(), started: Instant::now(), result });
        println!("job {id}: {owner} delegated to {worker:?} in {folder}");
        let secrets = self.secrets.clone();
        tokio::spawn(async move {
            let work = async {
                match worker {
                    Worker::Sonnet => claude(SONNET, false, &path, &secrets, task).await,
                    Worker::Haiku => claude(HAIKU, false, &path, &secrets, task).await,
                    Worker::Opus => claude(OPUS, true, &path, &secrets, task).await,
                    Worker::Helium => agy(&path, &secrets, task).await,
                    Worker::Local => local(&path, task).await,
                }
            };
            // Dropping the future on timeout kills the helper.
            let outcome = tokio::time::timeout(JOB_LIMIT, work)
                .await
                .unwrap_or_else(|_| Err("stopped after 15 minutes".into()));
            println!("job {id}: {}", if outcome.is_ok() { "finished" } else { "failed" });
            let _ = done.send(Some(outcome));
        });
        Ok(format!("job {id} started. Call job_result with job_id {id} to get the answer."))
    }

    pub async fn result(&self, owner: &str, id: u64) -> Result<String, String> {
        let mut result = {
            let jobs = self.jobs.lock().map_err(|_| "job list is broken".to_string())?;
            let job = jobs.get(&id).filter(|j| j.owner == owner).ok_or("you have no such job")?;
            job.result.clone()
        };
        let answer = match tokio::time::timeout(WAIT, result.wait_for(Option::is_some)).await {
            Err(_) => Ok("still running; call job_result again".into()),
            Ok(Ok(value)) => value.clone().unwrap_or_else(|| Err("no result".into())),
            Ok(Err(_)) => Err("the job stopped unexpectedly".into()),
        };
        answer
    }
}

/// A helper process in `folder` with piped output, killed if dropped.
fn helper(program: &str, folder: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(plain(folder))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

/// Runs to the end, feeding `input`; returns success, stdout and stderr.
async fn finish(mut command: Command, input: String) -> Result<(bool, String, String), String> {
    let mut child = command.spawn().map_err(|e| format!("could not start the helper: {e}"))?;
    let stdin = child.stdin.take();
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    if let Some(mut stdin) = stdin {
        let _ = stdin.write_all(input.as_bytes()).await;
    }
    let (out, err) = tokio::join!(crate::capped(stdout), crate::capped(stderr));
    let status = child.wait().await.map_err(|e| format!("lost the helper: {e}"))?;
    Ok((status.success(), out, err))
}

/// Restricted mode: no shell or web fetch, file tools confined to the folder,
/// and none of the owner's settings or MCP servers.
async fn claude(
    model: &str,
    orchestrate: bool,
    folder: &Path,
    secrets: &Path,
    task: String,
) -> Result<String, String> {
    let mut tools = String::from("Read,Glob,Grep,Edit,Write");
    if orchestrate {
        tools.push_str(",Agent");
    }
    // Claude writes absolute Windows paths in rules as //d/folder.
    let hidden = plain(secrets).replace(':', "").replace('\\', "/");
    let rules = json!({ "permissions": { "deny": [format!("Read(//{hidden}/**)"), format!("Edit(//{hidden}/**)")] } });
    let mut command = helper("claude", folder);
    command
        .args(["-p", "--restricted", "--strict-mcp-config", "--permission-prompts", "none"])
        .args(["--settings", &rules.to_string()])
        .args(["--model", model, "--effort", EFFORT, "--output-format", "json", "--tools", &tools]);
    command.args(["--permission-mode", "acceptEdits"]);
    if orchestrate {
        let worker = |name: &str, model: &str| {
            json!({
                "description": format!("Does one part of the task with {name}."),
                "prompt": "Do the task you are given and report the result.",
                "model": model,
                "effort": EFFORT,
            })
        };
        let agents = json!({ "sonnet-worker": worker("Sonnet", SONNET), "haiku-worker": worker("Haiku", HAIKU) });
        command
            .args(["--agents", &agents.to_string()])
            .args(["--allowedTools", "Agent"])
            .args(["--disallowedTools", "Agent(general-purpose),Agent(Explore),Agent(Plan),Agent(claude)"])
            .args([
                "--append-system-prompt",
                "You are a sub-orchestrator. Split the work among sonnet-worker and haiku-worker only, \
                 never pass a model override, then combine their results.",
            ]);
    }
    let (ok, out, err) = finish(command, task).await?;
    let reply: Value = serde_json::from_str(&out).map_err(|_| format!("Claude Code failed\n{out}\n{err}"))?;
    let text = reply["result"].as_str().unwrap_or_default();
    if !ok || reply["is_error"] == true {
        return Err(format!("Claude Code failed\n{text}\n{err}"));
    }
    let used: Vec<&str> = reply["modelUsage"].as_object().into_iter().flatten().map(|(m, _)| m.as_str()).collect();
    Ok(format!("{text}\n\n[models used: {}]", used.join(", ")))
}

/// agy may read any folder but the secrets one. It gets no commands, no MCP
/// tools, and writes only inside the folder.
async fn agy(folder: &Path, secrets: &Path, task: String) -> Result<String, String> {
    let folder_text = plain(folder);
    let mut deny = vec!["command(*)".to_string(), "mcp(*)".into(), "read_url(*)".into()];
    deny.push(format!("read_file({})", plain(secrets)));
    deny.push(format!("write_file({})", plain(secrets)));
    let settings = json!({
        "toolPermission": "request-review",
        "enableTerminalSandbox": true,
        "allowNonWorkspaceAccess": false,
        "trustedWorkspaces": [folder_text],
        "permissions": { "allow": ["read_file(*)"], "deny": deny, "ask": [] },
    });
    let mut command = helper("agy", folder);
    command
        .args(["-p", &task, "--mode", "accept-edits", "--sandbox", "--print-timeout", "15m"])
        .args(["--settings", &settings.to_string(), "--add-dir", &folder_text])
        .args(["--model", HELIUM, "--effort", EFFORT]);
    let (ok, out, err) = finish(command, String::new()).await?;
    let out = out.trim();
    // agy exits successfully even when a refused permission left it with nothing.
    if !ok || out.is_empty() || out.starts_with("jetski:") {
        return Err(format!("agy failed\n{out}\n{err}"));
    }
    Ok(format!("{out}\n\n[model: {HELIUM}]"))
}

/// The local model, through the Pi runner of the owner's qwen4 bridge. It is not
/// started from here: it needs the GPU, which the owner may be using.
async fn local(folder: &Path, task: String) -> Result<String, String> {
    let url = std::env::var("QWEN4_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:5001".into());
    let runner = std::env::var("QWEN4_RUNNER")
        .unwrap_or_else(|_| r"D:\AI\LLM\qwen4-antigravity-mcp\pi-runner.mjs".into());
    let address = url::Url::parse(&url).ok().and_then(|u| u.socket_addrs(|| None).ok());
    let Some(address) = address else {
        return Err("QWEN4_BASE_URL is not a valid address".into());
    };
    if tokio::net::TcpStream::connect(address.as_slice()).await.is_err() {
        return Err("the local model is not running; ask the owner to start it".into());
    }
    let options = json!({
        "prompt": task,
        "instructions": "",
        "baseUrl": format!("{url}/v1"),
        "model": LOCAL,
        "contextWindow": 262144,
        "thinkingLevel": EFFORT,
        "chat": false,
        "workspaces": [plain(folder)],
        "readOnly": false,
    });
    let mut child = helper("node", folder)
        .arg(runner)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not start the helper: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(options.to_string().as_bytes()).await;
    }
    let Some(stdout) = child.stdout.take() else {
        return Err("no output from the local model".into());
    };
    // The runner streams one JSON event per line; only the last one matters.
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if event["type"] == "result" {
            let text = event["content"].as_str().unwrap_or_default();
            return Ok(format!("{text}\n\n[model: {LOCAL}]"));
        }
        if event["type"] == "error" {
            return Err(format!("local model failed: {}", event["error"]));
        }
    }
    Err("the local model returned nothing".into())
}
