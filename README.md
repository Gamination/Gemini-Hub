# Gemini Hub

A small Windows app that shows five Gemini chats side by side, with shared project memory, handoffs between chats, a sandbox per chat and on-request subagents.

## Parts

| Folder | What it is |
|---|---|
| `hub/` | The window: five chat panes, the board (`127.0.0.1:8081`), zoom, full size, "finished" chime and notification. |
| `tools/` | The MCP server Gemini connects to: local on `8082`, public (OAuth) on `8083`. |
| `sandbox/` | Setup for the WSL2 Debian distro `gemini-sandbox`, where chats keep scratch files. |
| `orchestrator-note.md` | Text to give the orchestrator chat. |

`signin-test/`, `splitN.cfg`, `autoconfig.js` and `install.ps1` are earlier experiments.

## Setup

Needs Windows with WebView2, Rust, WSL2 and Tailscale.

1. Create a WSL2 Debian distro named `gemini-sandbox`, then run this from `sandbox/`:

   ```powershell
   wsl -d gemini-sandbox -u root sh setup.sh
   ```

   Then `wsl --terminate gemini-sandbox`.

2. Publish the public port:

   ```powershell
   tailscale funnel --bg 8083
   ```

3. Start the tool server, now and at every sign-in:

   ```powershell
   .\tools\Start-Tools.ps1 -Install
   .\tools\Start-Tools.ps1
   ```

4. Build and open the hub (while open, it restarts the tool server if that is down; the log is `tools\target\release\tools.log`):

   ```powershell
   cargo run --release --manifest-path hub\Cargo.toml
   ```

5. In Gemini, add a connected app with your Funnel address plus `/mcp`. The sign-in password is in `tools\target\release\oauth-secrets.json`.

## Using it

- Account names: `hub\target\release\accounts.txt`, one per pane.
- Zoom: `Ctrl` + scroll, `Ctrl` + `+` / `-` / `0`, or the header buttons.
- Handoffs: a chat posts one, you press **Send handoff**, then Enter in the target chat.
- Subagents run only when you ask. They can read and edit files anywhere on the PC, so treat what a chat reads as untrusted.
- Finished handoffs and scratch files untouched for 14 days are removed daily.
