# Handoff: open issues (2026-12-22, 18:53 IST)

## Start here

- Repo `D:\Python\Gemini-Hub`, private GitHub `Gamination/Gemini-Hub`, branch `main`. See `README.md` for the parts.
- Running now: `hub.exe` and `tools.exe`. Server log: `tools\target\release\tools.log` (times are local; `gemini.log` below is UTC, IST = UTC+5:30).
- **Uncommitted:** `tools\src\oauth.rs`, `tools\src\main.rs`, `tools\Start-Tools.ps1`, `hub\src\main.rs`, `README.md` (server self-restart and logging; access sign-ins survive restarts). `cargo test --release` in `tools` passed 3/3; both are built and running. Commit only when the user asks.
- Restarting the server drops running subagent jobs. Check for them first.
- The user runs GPU benchmarks on this PC (`larp.exe`, `G:\Repos\lmb-0.8.1-pillars`). Don't start or stop them.

## 1. Laptop control works for only one Gemini account (open)

Symptom: chats show the LAPTOP device as "Failed to connect" while another chat shows "Online".

Evidence: this is the Gemini desktop app (`%LOCALAPPDATA%\Google\Gemini`), not Gemini Hub. `logs\gemini.log` shows one active account at a time: each `Active account set to 'userN'` clears the connector's token and hands it the new account's. Switches at 13:14, 13:18, 13:19 (twice) UTC.

Not verified: whether the app has any way to serve several accounts (no documentation checked). The user was told to keep it on g1 and have only g1 run laptop commands; no confirmation yet.

Separately, the app was not running at all until it was opened at 18:44, although it is set to start at sign-in. Cause unknown.

## 2. Gemini Hub sign-ins (fixed, needs confirming)

`401` came from access tokens held only in memory, lost on each restart. Now saved (hashed) in `oauth-access.json`; the refusal carries `error="invalid_token"`.

- Only two accounts signed in again after the fix (tokens expiring 19:34 and 19:35), judged from job owners to be g2 and g3. g1, g4, g5 need reconnecting in Gemini's connected apps.
- **Never observed: a token renewal.** Every `/token` request in the log followed a fresh sign-in. After 19:35, check that a `POST /token -> 200` appears without `/authorize` before it, and that g2/g3 don't start getting `401`.

## 3. Server stopped by itself once (cause unknown)

Between about 18:15 and 18:22 the server, its `cargo` process and its window disappeared. No crash in Windows event logs. It was then launched from inside a coding app that restarted around 18:23, which may be related (not proven). It now restarts itself and logs; the hub reopens its window. If it recurs, read `tools.log`.

`502` messages seen since were from that and from restarts during testing. None since 18:31.

## 4. Smaller items

- Mcp Hub (the older ngrok gateway, outside this repo) is offline publicly: `ERR_NGROK_3200`, although its local process is running. It needs the user's ngrok token and password to restart. The user prefers Tailscale.
- Gemini refused the orchestrator note as saved info. Workaround: paste it through the hub's handoff box. It shares that box with real handoffs.
- Gemini Hub deliberately has no shell tool on its public side. Adding one would let any chat run commands on the laptop; ask the user before even considering it.

## Board state (`data\projects\lmb081_wave3.json`, user's own work)

Handoff 1 (g1 to g2, clean ablation): open. Handoff 2 (g1 to g3): done. Handoff 3 (g3 to g1, patches verified): open.
