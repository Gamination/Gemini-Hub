//! Shared memory between agents: one JSON file per project under data/projects.
//! This process is the only writer; the board only reads the files.
use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};

use serde::{Deserialize, Serialize};

const MAX_TEXT: usize = 20_000;
const MAX_SECTIONS: usize = 32;
const MAX_ENTRIES: usize = 1_000;

#[derive(Default, Serialize, Deserialize)]
pub struct Project {
    pub version: u64,
    state: BTreeMap<String, String>,
    decisions: Vec<Decision>,
    handoffs: Vec<Handoff>,
}

#[derive(Serialize, Deserialize)]
struct Decision {
    id: u64,
    version: u64,
    by: String,
    summary: String,
    rationale: String,
    supersedes_id: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Handoff {
    id: u64,
    from: String,
    to: String,
    message: String,
    refs: Vec<String>,
    done: bool,
}

pub struct Store {
    dir: PathBuf,
    lock: Mutex<()>,
}

fn short(text: &str) -> Result<(), String> {
    (text.len() <= MAX_TEXT)
        .then_some(())
        .ok_or_else(|| format!("text is longer than {MAX_TEXT} bytes"))
}

impl Store {
    pub fn new(dir: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir, lock: Mutex::new(()) })
    }

    /// Loads a project, applies `change`, and saves it if the change succeeded
    /// and asked to be saved. `id` must already be validated as a plain name.
    fn with<T>(
        &self,
        id: &str,
        save: bool,
        change: impl FnOnce(&mut Project) -> Result<T, String>,
    ) -> Result<T, String> {
        let _guard = self.lock.lock().map_err(|_| "store is broken".to_string())?;
        let file = self.dir.join(format!("{id}.json"));
        let mut project = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("bad project file: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Project::default(),
            Err(e) => return Err(format!("cannot read the project: {e}")),
        };
        let out = change(&mut project)?;
        if save {
            // Write aside and rename, so a crash never leaves half a file.
            let temp = file.with_extension("tmp");
            let bytes = serde_json::to_vec_pretty(&project).map_err(|e| e.to_string())?;
            std::fs::write(&temp, bytes)
                .and_then(|()| std::fs::rename(&temp, &file))
                .map_err(|e| format!("cannot save the project: {e}"))?;
        }
        Ok(out)
    }

    pub fn brief(&self, id: &str, agent: &str, since: u64) -> Result<String, String> {
        self.with(id, false, |p| {
            let decisions: Vec<_> = p.decisions.iter().filter(|d| d.version > since).collect();
            let handoffs: Vec<_> = p.handoffs.iter().filter(|h| !h.done && h.to == agent).collect();
            Ok(serde_json::json!({
                "version": p.version,
                "state": p.state,
                "decisions": decisions,
                "handoffs_for_you": handoffs,
            })
            .to_string())
        })
    }

    pub fn update_state(&self, id: &str, expected: u64, section: &str, content: String) -> Result<String, String> {
        short(section)?;
        short(&content)?;
        self.with(id, true, |p| {
            if p.version != expected {
                return Err(format!(
                    "stale: the project is at version {}, you expected {expected}. Call project_brief, merge, then retry.",
                    p.version
                ));
            }
            if !p.state.contains_key(section) && p.state.len() >= MAX_SECTIONS {
                return Err("too many sections".into());
            }
            p.state.insert(section.to_string(), content);
            p.version += 1;
            Ok(format!("saved, version {}", p.version))
        })
    }

    pub fn log_decision(
        &self,
        id: &str,
        by: &str,
        summary: String,
        rationale: String,
        supersedes_id: Option<u64>,
    ) -> Result<String, String> {
        short(&summary)?;
        short(&rationale)?;
        self.with(id, true, |p| {
            if p.decisions.len() >= MAX_ENTRIES {
                return Err("the decision log is full".into());
            }
            if supersedes_id.is_some_and(|old| !p.decisions.iter().any(|d| d.id == old)) {
                return Err("supersedes_id does not match any decision".into());
            }
            p.version += 1;
            let entry = p.decisions.len() as u64 + 1;
            p.decisions.push(Decision {
                id: entry,
                version: p.version,
                by: by.to_string(),
                summary,
                rationale,
                supersedes_id,
            });
            Ok(format!("decision {entry} logged, version {}", p.version))
        })
    }

    pub fn post_handoff(
        &self,
        id: &str,
        from: &str,
        to: &str,
        message: String,
        refs: Vec<String>,
    ) -> Result<String, String> {
        short(&message)?;
        short(&refs.concat())?;
        self.with(id, true, |p| {
            if p.handoffs.len() >= MAX_ENTRIES {
                return Err("the handoff list is full".into());
            }
            let entry = p.handoffs.len() as u64 + 1;
            p.handoffs.push(Handoff {
                id: entry,
                from: from.to_string(),
                to: to.to_string(),
                message,
                refs,
                done: false,
            });
            Ok(format!("handoff {entry} posted to {to}"))
        })
    }

    pub fn ack_handoff(&self, id: &str, agent: &str, handoff: u64) -> Result<String, String> {
        self.with(id, true, |p| {
            let found = p
                .handoffs
                .iter_mut()
                .find(|h| h.id == handoff && h.to == agent)
                .ok_or("no such handoff addressed to you")?;
            found.done = true;
            Ok(format!("handoff {handoff} done"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_writes_are_refused_and_handoffs_clear() {
        let dir = std::env::temp_dir().join(format!("hub-projects-{}", std::process::id()));
        let store = Store::new(dir.clone()).unwrap();
        store.update_state("p", 0, "goal", "a".into()).unwrap();
        assert!(store.update_state("p", 0, "goal", "b".into()).unwrap_err().starts_with("stale"));
        store.post_handoff("p", "g1", "g2", "do it".into(), vec![]).unwrap();
        assert!(store.brief("p", "g2", 0).unwrap().contains("do it"));
        assert!(store.ack_handoff("p", "g3", 1).is_err());
        store.ack_handoff("p", "g2", 1).unwrap();
        assert!(!store.brief("p", "g2", 0).unwrap().contains("do it"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
