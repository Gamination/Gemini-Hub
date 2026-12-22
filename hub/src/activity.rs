//! What else is going on: recent Claude Code, Pi and Antigravity sessions (from
//! their session files' timestamps) and handoffs posted through the tool server.
//! Read-only; nothing in those tools needs configuring.
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use serde_json::{json, Value};

const RECENT: Duration = Duration::from_secs(24 * 60 * 60);
const PER_TOOL: usize = 4;

fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
}

fn age(file: &Path) -> Option<Duration> {
    let modified = fs::metadata(file).ok()?.modified().ok()?;
    // A file written "in the future" by clock drift counts as just written.
    Some(SystemTime::now().duration_since(modified).unwrap_or_default())
}

/// Name of the folder a session works in, from the "cwd" field near its start.
fn folder(file: &Path) -> Option<String> {
    let mut head = Vec::new();
    fs::File::open(file).ok()?.take(64 * 1024).read_to_end(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head);
    let rest = &text[text.find("\"cwd\":")? + 6..];
    // Parse just that one JSON string, so escaped backslashes come out right.
    let cwd = serde_json::Deserializer::from_str(rest).into_iter::<String>().next()?.ok()?;
    cwd.rsplit(['\\', '/']).find(|part| !part.is_empty()).map(String::from)
}

pub fn sessions() -> Vec<Value> {
    let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for (tool, root) in [("Claude", ".claude/projects"), ("Pi", ".pi/agent/sessions")] {
        for project in entries(&home.join(root)) {
            for file in entries(&project).filter(|f| f.extension().is_some_and(|e| e == "jsonl")) {
                if let Some(age) = age(&file).filter(|a| *a < RECENT) {
                    found.push((age, tool, file));
                }
            }
        }
    }
    for chat in entries(&home.join(".gemini/antigravity-cli/brain")) {
        let file = chat.join(".system_generated/logs/transcript.jsonl");
        if let Some(age) = age(&file).filter(|a| *a < RECENT) {
            found.push((age, "agy", file));
        }
    }
    found.sort_by_key(|(age, ..)| *age);
    // Newest session per folder, and only a few per tool so none crowds out the rest.
    let mut listed: Vec<(&str, String, u64)> = Vec::new();
    for (age, tool, file) in found {
        if listed.iter().filter(|l| l.0 == tool).count() >= PER_TOOL {
            continue;
        }
        let name = folder(&file).unwrap_or_else(|| {
            // Antigravity records no folder: show the start of the chat id.
            let chat = file.ancestors().nth(3).and_then(Path::file_name);
            chat.map(|n| n.to_string_lossy().chars().take(8).collect())
                .unwrap_or_else(|| "?".into())
        });
        if !listed.iter().any(|l| l.0 == tool && l.1 == name) {
            listed.push((tool, name, age.as_secs()));
        }
    }
    listed
        .into_iter()
        .map(|(tool, name, seconds)| json!({ "tool": tool, "name": name, "seconds": seconds }))
        .collect()
}

/// Open handoffs addressed to `agent`, across all shared projects.
pub fn inbox(projects: &Path, agent: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for file in entries(projects).filter(|f| f.extension().is_some_and(|e| e == "json")) {
        let Some(project) = fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            continue;
        };
        let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        for h in project["handoffs"].as_array().into_iter().flatten() {
            if h["to"] == agent && h["done"] == false {
                out.push(json!({
                    "project": name, "id": h["id"], "from": h["from"],
                    "message": h["message"], "refs": h["refs"],
                }));
            }
        }
    }
    out
}
