//! Once a day, removes finished handoffs and scratchpad items untouched for two
//! weeks. Shared state, decisions, logins and the owner's folders are left alone.
use std::{sync::Arc, time::Duration};

use tokio::process::Command;

pub const DAYS: u64 = 14;

/// $1 is the folder of agent scratchpads, $2 the age in days. Works on whole
/// items (a file or a project folder), so a project in use is never half deleted.
/// ctime counts too: unpacked archives keep old modification times.
const SCRIPT: &str = r#"find "$1" -mindepth 2 -maxdepth 2 -exec sh -c '
days=$1; shift
for item; do
  if [ -z "$(find "$item" \( -mtime -"$days" -o -ctime -"$days" \) -print -quit)" ]; then
    rm -rf -- "$item" && echo "removed $item"
  fi
done' sh "$2" {} +"#;

async fn scratchpads() -> Result<usize, String> {
    let run = Command::new("wsl.exe")
        .args(["-d", crate::DISTRO, "--exec", "sh", "-c", SCRIPT, "sh", "/srv/agents"])
        .arg(DAYS.to_string())
        .env("WSL_UTF8", "1")
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(300), run)
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).lines().count())
}

pub fn daily(store: Arc<crate::projects::Store>) {
    tokio::spawn(async move {
        loop {
            match store.prune(DAYS * 24 * 60 * 60) {
                Ok(n) => println!("cleanup: {n} finished handoffs removed"),
                Err(e) => println!("cleanup: handoffs failed: {e}"),
            }
            match scratchpads().await {
                Ok(n) => println!("cleanup: {n} old scratchpad items removed"),
                Err(e) => println!("cleanup: scratchpads failed: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(24 * 60 * 60)).await;
        }
    });
}
