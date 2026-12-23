#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console window
// Five Gemini panes (2 on top, 3 below) beside the board. Each account name in
// accounts.txt gets its own login; panes with the same name share it.
// Agent g1 is the orchestrator, g2..g5 are subagents.
mod activity;
mod board;
mod chime;
mod notify;

use board::Command;
use std::{net::TcpStream, os::windows::process::CommandExt, path::Path, process::{Command as Process, Stdio}, time::Duration};
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::{UserAttentionType, Window, WindowBuilder},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::ICoreWebView2_3, TrySuspendCompletedHandler};
use windows_core::Interface;
use wry::{Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

const PANES: usize = 5;
const TOP: usize = 2;
const HEADER: f64 = 28.0;
const SIDE: f64 = 260.0; // keep equal to the aside width in board.html
const HOME: &str = "https://gemini.google.com/app";
/// Painted before a page draws, instead of WebView2's white. Same as the board.
const DARK: (u8, u8, u8, u8) = (0x1b, 0x1b, 0x1b, 255);

/// Ctrl + scroll and Ctrl + plus, minus or 0 in a pane. They go through the hub,
/// so the header shows the level and it is remembered.
const ZOOM_KEYS: &str = r#"(() => {
  let last = 0;
  const send = (event, way) => {
    event.preventDefault();
    window.ipc.postMessage('zoom ' + way);
  };
  addEventListener('wheel', e => {
    if (!e.ctrlKey || !e.deltaY) return;
    e.preventDefault();
    // One step per notch; touchpads send many small events.
    if (Date.now() - last < 80) return;
    last = Date.now();
    send(e, e.deltaY < 0 ? 'in' : 'out');
  }, { capture: true, passive: false });
  addEventListener('keydown', e => {
    if (!e.ctrlKey || e.altKey) return;
    const way = { '+': 'in', '=': 'in', '-': 'out', '_': 'out', '0': 'reset' }[e.key];
    if (way) send(e, way);
  }, true);
})();"#;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Awake,
    Asleep,
    Unloaded,
}

struct Pane {
    name: String,
    url: String,
    state: State,
    zoom: f64,
    view: Option<WebView>,
}

/// Position of a pane's page (below its header) in logical pixels.
/// `css` is the size of one board-page pixel in window pixels (Windows text size).
fn bounds(i: usize, width: f64, height: f64, css: f64, full: bool) -> Rect {
    let (side, header) = (SIDE * css, HEADER * css);
    if full {
        return Rect {
            position: LogicalPosition::new(side, header).into(),
            size: LogicalSize::new((width - side).max(0.0), (height - header).max(0.0)).into(),
        };
    }
    let (row, col, cols) = if i < TOP {
        (0.0, i, TOP)
    } else {
        (1.0, i - TOP, PANES - TOP)
    };
    let (w, h) = ((width - side).max(0.0) / cols as f64, height / 2.0);
    Rect {
        position: LogicalPosition::new(side + col as f64 * w, row * h + header).into(),
        size: LogicalSize::new(w, (h - header).max(0.0)).into(),
    }
}

fn logical_size(window: &Window) -> LogicalSize<f64> {
    window.inner_size().to_logical(window.scale_factor())
}

fn open_pane(
    window: &Window,
    context: &mut WebContext,
    events: &EventLoopProxy<Command>,
    i: usize,
    pane: &Pane,
    css: f64,
) -> wry::Result<WebView> {
    let events = events.clone();
    // WebView2 profile names are limited, so keep letters and digits only.
    let profile: String = pane.name.chars().filter(char::is_ascii_alphanumeric).collect();
    let size = logical_size(window);
    let view = WebViewBuilder::new_with_web_context(context)
        .with_profile_name(if profile.is_empty() { format!("pane{i}") } else { profile })
        .with_url(&pane.url)
        .with_background_color(DARK)
        .with_initialization_script(notify::WATCH)
        .with_initialization_script(ZOOM_KEYS)
        .with_ipc_handler(move |request| {
            // All a page can ask for: a zoom step, or (Gemini only) a "finished" notice.
            let (verb, body) = match request.body().as_str() {
                "done" if request.uri().host() == Some("gemini.google.com") => ("done", ""),
                "zoom in" => ("zoom", "in"),
                "zoom out" => ("zoom", "out"),
                "zoom reset" => ("zoom", "reset"),
                _ => return,
            };
            let (reply, _) = std::sync::mpsc::channel();
            let _ = events.send_event(Command { verb: verb.into(), pane: i, body: body.into(), reply });
        })
        .with_bounds(bounds(i, size.width, size.height, css, false))
        .build_as_child(window)?;
    view.zoom(pane.zoom)?;
    Ok(view)
}

fn sleep(view: &WebView) -> Result<(), Box<dyn std::error::Error>> {
    view.set_visible(false)?; // WebView2 only suspends hidden views
    let core: ICoreWebView2_3 = view.webview().cast()?;
    let done = TrySuspendCompletedHandler::create(Box::new(|result, suspended| {
        println!("suspend: {suspended} {result:?}");
        Ok(())
    }));
    unsafe { core.TrySuspend(&done)? };
    Ok(())
}

/// Types the handoff into Gemini's chat box. It never presses Enter.
fn paste_script(text: &str) -> String {
    let text = serde_json::Value::from(text).to_string();
    format!(
        r#"(() => {{
          if (location.origin !== 'https://gemini.google.com') return 'this pane is not on Gemini (sign in first)';
          const box = document.querySelector('rich-textarea [contenteditable="true"]')
            || document.querySelector('div[contenteditable="true"][role="textbox"]');
          if (!box) return 'no chat box found on the page';
          box.focus();
          return document.execCommand('insertText', false, {text}) ? 'ok' : 'the page refused the text';
        }})()"#
    )
}

/// Sizes every pane and shows the awake ones, or only the full-size one.
fn place(window: &Window, panes: &[Pane], css: f64, full: Option<usize>) {
    let size = logical_size(window);
    for (i, pane) in panes.iter().enumerate() {
        if let Some(view) = &pane.view {
            let _ = view.set_bounds(bounds(i, size.width, size.height, css, full == Some(i)));
            let _ = view.set_visible(pane.state == State::Awake && full.is_none_or(|f| f == i));
        }
    }
}

fn log_hub(dir: &Path, message: &str) {
    use std::io::Write;
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        % 86_400;
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("hub.log")) {
        let _ = writeln!(file, "{:02}:{:02}:{:02}Z {message}", secs / 3600, (secs % 3600) / 60, secs % 60);
    }
}

/// Starts the tool server with no window whenever nothing answers
/// on its public port, so closing the hub leaves it running. Start-Tools.ps1
/// lets only one copy run.
fn keep_tools_running(exe_dir: &Path) {
    let script = exe_dir.ancestors().nth(3).map(|root| root.join("tools").join("Start-Tools.ps1"));
    let Some(script) = script.filter(|s| s.is_file()) else { return };
    let dir = exe_dir.to_path_buf();
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 8083));
    std::thread::spawn(move || loop {
        if TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err() {
            // Try breaking away from any parent Job Object (e.g. a coding IDE) so
            // restarting the parent does not kill the tool server.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
            let launch = |flags: u32| {
                Process::new("powershell.exe")
                    .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                    .arg(&script)
                    .creation_flags(flags)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn() // the script runs as long as the server does
            };
            let started = launch(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB)
                .or_else(|_| launch(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP));
            match started {
                Ok(_) => log_hub(&dir, "port 8083 down; launched Start-Tools.ps1"),
                Err(e) => log_hub(&dir, &format!("could not start the tool server: {e}")),
            }
        }
        std::thread::sleep(Duration::from_secs(30));
    });
}

fn zoom_file(dir: &Path) -> std::path::PathBuf {
    dir.join("zoom.txt")
}

fn handoff_file(dir: &Path, pane: usize) -> std::path::PathBuf {
    dir.join("handoffs").join(format!("g{}.md", pane + 1))
}

/// HUB_DATA, or `data` at the project root (exe is root/hub/target/release/).
fn projects_dir(exe_dir: &Path) -> std::path::PathBuf {
    std::env::var_os("HUB_DATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| exe_dir.ancestors().nth(3).unwrap_or(exe_dir).join("data"))
        .join("projects")
}

fn state_json(dir: &Path, panes: &[Pane], full: Option<usize>) -> String {
    let projects = projects_dir(dir);
    let agents: Vec<_> = panes
        .iter()
        .enumerate()
        .map(|(i, p)| {
            serde_json::json!({
                "id": format!("g{}", i + 1),
                "account": p.name,
                "zoom": (p.zoom * 100.0).round(),
                "full": full == Some(i),
                "state": (["awake", "asleep", "unloaded"][p.state as usize]),
                "handoff": std::fs::read_to_string(handoff_file(dir, i)).unwrap_or_default(),
                "inbox": activity::inbox(&projects, &format!("g{}", i + 1)),
            })
        })
        .collect();
    serde_json::json!({ "agents": agents, "others": activity::sessions() }).to_string()
}

fn handle(
    command: Command,
    dir: &Path,
    window: &Window,
    context: &mut WebContext,
    panes: &mut [Pane],
    css: &mut f64,
    full: &mut Option<usize>,
    events: &EventLoopProxy<Command>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Command { verb, pane: i, body, reply } = command;
    let ok = |text: String| {
        let _ = reply.send((200, text));
    };
    if verb == "state" {
        ok(state_json(dir, panes, *full));
        return Ok(());
    }
    if verb == "scale" {
        let ratio: f64 = body.parse()?;
        *css = (ratio / window.scale_factor()).clamp(0.5, 3.0);
        place(window, panes, *css, *full);
        ok(String::new());
        return Ok(());
    }
    let pane = panes.get_mut(i).ok_or("no such agent")?;
    match verb.as_str() {
        "handoff" => {
            std::fs::create_dir_all(dir.join("handoffs"))?;
            std::fs::write(handoff_file(dir, i), body)?;
        }
        "sleep" | "unload" => {
            let wanted = match (verb.as_str(), pane.state) {
                ("sleep", State::Awake) => State::Asleep,
                ("unload", State::Awake | State::Asleep) => State::Unloaded,
                _ => State::Awake,
            };
            if wanted == State::Unloaded {
                if *full == Some(i) {
                    *full = None;
                }
                if let Some(view) = pane.view.take() {
                    pane.url = view.url().unwrap_or_else(|_| HOME.into());
                }
            } else {
                if pane.view.is_none() {
                    pane.view = Some(open_pane(window, context, events, i, pane, *css)?);
                }
                let view = pane.view.as_ref().ok_or("no view")?;
                if wanted == State::Asleep {
                    sleep(view)?;
                } else {
                    view.set_visible(true)?;
                }
            }
            pane.state = wanted;
        }
        "zoom" => {
            pane.zoom = match body.as_str() {
                "in" => pane.zoom + 0.1,
                "out" => pane.zoom - 0.1,
                _ => 1.0,
            }
            .clamp(0.4, 2.0);
            if let Some(view) = &pane.view {
                view.zoom(pane.zoom)?;
            }
            let levels: Vec<String> = panes.iter().map(|p| format!("{:.1}", p.zoom)).collect();
            std::fs::write(zoom_file(dir), levels.join("\n"))?;
        }
        "done" => {
            let who = if i == 0 { "Orchestrator" } else { "Chat" };
            let title = format!("{who} g{} finished", i + 1);
            window.request_user_attention(Some(UserAttentionType::Informational));
            if !chime::play() {
                eprintln!("could not play the chime");
            }
            notify::toast(&title, &format!("{} has finished its turn.", pane.name))?;
        }
        "full" => *full = if *full == Some(i) { None } else { Some(i) },
        "send" => {
            let text = std::fs::read_to_string(handoff_file(dir, i)).unwrap_or_default();
            if text.trim().is_empty() {
                return Err("write a handoff first".into());
            }
            if pane.view.is_none() {
                pane.view = Some(open_pane(window, context, events, i, pane, *css)?);
                pane.state = State::Awake;
                return Err("that chat was unloaded. It is loading now; send again shortly".into());
            }
            let view = pane.view.as_ref().ok_or("no view")?;
            view.set_visible(true)?;
            pane.state = State::Awake;
            view.focus()?;
            // The user presses Enter in this chat, so it must not stay hidden.
            if full.is_some_and(|f| f != i) {
                *full = Some(i);
            }
            let reply = reply.clone();
            view.evaluate_script_with_callback(&paste_script(&text), move |result| {
                let status = if result == "\"ok\"" { 200 } else { 409 };
                let _ = reply.send((status, result.trim_matches('"').to_string()));
            })?;
            place(window, panes, *css, *full);
            return Ok(()); // the page's callback answers
        }
        _ => return Err("unknown command".into()),
    }
    place(window, panes, *css, *full);
    ok(String::new());
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::current_exe()?.parent().ok_or("no exe folder")?.to_path_buf();
    let log_dir = dir.clone();
    std::panic::set_hook(Box::new(move |info| {
        log_hub(&log_dir, &format!("panic: {info}"));
    }));
    if let Err(e) = run(&dir) {
        log_hub(&dir, &format!("fatal: {e}"));
        return Err(e);
    }
    Ok(())
}

fn run(dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let dir = dir.to_path_buf();
    let accounts = dir.join("accounts.txt");
    if !accounts.exists() {
        std::fs::write(&accounts, "account1\naccount2\naccount3\naccount4\naccount5\n")?;
    }
    let names = std::fs::read_to_string(&accounts)?;
    let mut names = names.lines().map(str::trim).filter(|l| !l.is_empty());
    let zooms = std::fs::read_to_string(zoom_file(&dir)).unwrap_or_default();
    let mut zooms = zooms.lines().map(|l| l.trim().parse::<f64>().unwrap_or(1.0).clamp(0.4, 2.0));
    let mut panes: Vec<Pane> = (0..PANES)
        .map(|i| Pane {
            name: names.next().map_or(format!("pane{i}"), String::from),
            url: HOME.into(),
            state: State::Awake,
            zoom: zooms.next().unwrap_or(1.0),
            view: None,
        })
        .collect();

    let port: u16 = std::env::var("HUB_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8081);
    let mut secret = [0u8; 16];
    getrandom::fill(&mut secret).map_err(|e| format!("no random source: {e}"))?;
    let token: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    let board_url = format!("http://127.0.0.1:{port}/#{token}");

    let event_loop = EventLoopBuilder::<Command>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let events = event_loop.create_proxy();
    notify::register();
    keep_tools_running(&dir);
    board::serve(port, token, move |c| proxy.send_event(c).is_ok())?;
    std::fs::write(dir.join("board-url.txt"), &board_url)?;
    let window = WindowBuilder::new()
        .with_title("Gemini hub")
        .with_inner_size(LogicalSize::new(1600.0, 900.0))
        .with_background_color(DARK)
        .build(&event_loop)?;
    let mut context = WebContext::new(Some(dir.join("webview-data")));

    // The board under the panes draws the sidebar and pane headers.
    let home = format!("http://127.0.0.1:{port}/");
    let _board = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(format!("{board_url}&app"))
        .with_background_color(DARK)
        .with_navigation_handler(move |url| url.starts_with(&home))
        .build(&window)?;
    for (i, pane) in panes.iter_mut().enumerate() {
        pane.view = Some(open_pane(&window, &mut context, &events, i, pane, 1.0)?);
    }

    let mut css = 1.0;
    let mut full = None;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(command) => {
                let reply = command.reply.clone();
                if let Err(e) = handle(command, &dir, &window, &mut context, &mut panes, &mut css, &mut full, &events) {
                    let _ = reply.send((409, e.to_string()));
                }
            }
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } => {
                place(&window, &panes, css, full);
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *control_flow = ControlFlow::Exit
            }
            _ => {}
        }
    })
}
