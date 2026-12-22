//! What else is going on: recent Claude Code, Pi and Antigravity sessions (from
//! their session files' timestamps) and handoffs posted through the tool server.
//! Read-only; nothing in those tools needs configuring.
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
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

/// The JSON string that follows `key` (given with its quotes and colon).
fn string_after(text: &str, key: &str) -> Option<String> {
    let rest = &text[text.find(key)? + key.len()..];
    serde_json::Deserializer::from_str(rest).into_iter::<String>().next()?.ok()
}

/// First line of a prompt or title, short enough for the sidebar.
fn short(text: &str) -> Option<String> {
    let text = text.replace("<USER_REQUEST>", "");
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().take(80).collect())
}

/// A readable name for a session: Claude's chat title (near the end of its
/// file), or else the prompt that Pi or Antigravity was first given.
fn chat_title(tool: &str, file: &Path) -> Option<String> {
    let mut file = fs::File::open(file).ok()?;
    if tool == "Claude" {
        let length = file.metadata().ok()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(256 * 1024))).ok()?;
    }
    let mut bytes = Vec::new();
    file.take(256 * 1024).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let found = match tool {
        // Titles are written again and again; the last one is current.
        "Claude" => ["\"customTitle\":", "\"aiTitle\":", "\"lastPrompt\":"]
            .iter()
            .find_map(|key| text.rfind(key).and_then(|at| string_after(&text[at..], key))),
        "Pi" => text
            .find("\"role\":\"user\"")
            .and_then(|at| string_after(&text[at..], "\"text\":")),
        _ => string_after(&text, "\"content\":"),
    };
    short(&found?)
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
    // Newest session per title, and only a few per tool so none crowds out the rest.
    let mut listed: Vec<(&str, String, u64)> = Vec::new();
    for (age, tool, file) in found {
        if listed.iter().filter(|l| l.0 == tool).count() >= PER_TOOL {
            continue;
        }
        let name = chat_title(tool, &file).or_else(|| folder(&file)).unwrap_or_else(|| {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_from_each_tool() {
        let file = std::env::temp_dir().join(format!("hub-title-{}.jsonl", std::process::id()));
        let title = |tool, text: &str| {
            fs::write(&file, text).unwrap();
            chat_title(tool, &file)
        };
        let claude = r#"{"lastPrompt":"do it"}
{"customTitle":"Old"}
{"customTitle":"New \"name\""}"#;
        assert_eq!(title("Claude", claude).as_deref(), Some("New \"name\""));
        assert_eq!(title("Claude", r#"{"lastPrompt":"do it"}"#).as_deref(), Some("do it"));
        let agy = r#"{"content":"<USER_REQUEST>\nFix the bug\n</USER_REQUEST>"}"#;
        assert_eq!(title("agy", agy).as_deref(), Some("Fix the bug"));
        let pi = r#"{"message":{"role":"user","content":[{"type":"text","text":"hello\nmore"}]}}"#;
        assert_eq!(title("Pi", pi).as_deref(), Some("hello"));
        assert_eq!(title("agy", "not json"), None);
        fs::remove_file(&file).unwrap();
    }
}
