// Five Gemini panes (2 on top, 3 below) beside the board. Each account name in
// accounts.txt gets its own login; panes with the same name share it.
// Agent g1 is the orchestrator, g2..g5 are subagents.
mod activity;
mod board;

use board::Command;
use std::path::Path;
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Window, WindowBuilder},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::ICoreWebView2_3, TrySuspendCompletedHandler};
use windows_core::Interface;
use wry::{Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

const PANES: usize = 5;
const TOP: usize = 2;
const HEADER: f64 = 28.0;
const SIDE: f64 = 260.0; // keep equal to the aside width in board.html
const HOME: &str = "https://gemini.google.com/app";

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
    view: Option<WebView>,
}

/// Position of a pane's page (below its header) in logical pixels.
/// `css` is the size of one board-page pixel in window pixels (Windows text size).
fn bounds(i: usize, width: f64, height: f64, css: f64) -> Rect {
    let (side, header) = (SIDE * css, HEADER * css);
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

fn open_pane(window: &Window, context: &mut WebContext, i: usize, pane: &Pane, css: f64) -> wry::Result<WebView> {
    // WebView2 profile names are limited, so keep letters and digits only.
    let profile: String = pane.name.chars().filter(char::is_ascii_alphanumeric).collect();
    let size = logical_size(window);
    WebViewBuilder::new_with_web_context(context)
        .with_profile_name(if profile.is_empty() { format!("pane{i}") } else { profile })
        .with_url(&pane.url)
        .with_bounds(bounds(i, size.width, size.height, css))
        .build_as_child(window)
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

fn place(window: &Window, panes: &[Pane], css: f64) {
    let size = logical_size(window);
    for (i, pane) in panes.iter().enumerate() {
        if let Some(view) = &pane.view {
            let _ = view.set_bounds(bounds(i, size.width, size.height, css));
        }
    }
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

fn state_json(dir: &Path, panes: &[Pane]) -> String {
    let projects = projects_dir(dir);
    let agents: Vec<_> = panes
        .iter()
        .enumerate()
        .map(|(i, p)| {
            serde_json::json!({
                "id": format!("g{}", i + 1),
                "account": p.name,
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
) -> Result<(), Box<dyn std::error::Error>> {
    let Command { verb, pane: i, body, reply } = command;
    let ok = |text: String| {
        let _ = reply.send((200, text));
    };
    if verb == "state" {
        ok(state_json(dir, panes));
        return Ok(());
    }
    if verb == "scale" {
        let ratio: f64 = body.parse()?;
        *css = (ratio / window.scale_factor()).clamp(0.5, 3.0);
        place(window, panes, *css);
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
                if let Some(view) = pane.view.take() {
                    pane.url = view.url().unwrap_or_else(|_| HOME.into());
                }
            } else {
                if pane.view.is_none() {
                    pane.view = Some(open_pane(window, context, i, pane, *css)?);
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
        "send" => {
            let text = std::fs::read_to_string(handoff_file(dir, i)).unwrap_or_default();
            if text.trim().is_empty() {
                return Err("write a handoff first".into());
            }
            if pane.view.is_none() {
                pane.view = Some(open_pane(window, context, i, pane, *css)?);
                pane.state = State::Awake;
                return Err("that chat was unloaded. It is loading now; send again shortly".into());
            }
            let view = pane.view.as_ref().ok_or("no view")?;
            view.set_visible(true)?;
            pane.state = State::Awake;
            view.focus()?;
            let reply = reply.clone();
            view.evaluate_script_with_callback(&paste_script(&text), move |result| {
                let status = if result == "\"ok\"" { 200 } else { 409 };
                let _ = reply.send((status, result.trim_matches('"').to_string()));
            })?;
            return Ok(()); // the page's callback answers
        }
        _ => return Err("unknown command".into()),
    }
    ok(String::new());
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::current_exe()?.parent().ok_or("no exe folder")?.to_path_buf();
    let accounts = dir.join("accounts.txt");
    if !accounts.exists() {
        std::fs::write(&accounts, "account1\naccount2\naccount3\naccount4\naccount5\n")?;
    }
    let names = std::fs::read_to_string(&accounts)?;
    let mut names = names.lines().map(str::trim).filter(|l| !l.is_empty());
    let mut panes: Vec<Pane> = (0..PANES)
        .map(|i| Pane {
            name: names.next().map_or(format!("pane{i}"), String::from),
            url: HOME.into(),
            state: State::Awake,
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
    board::serve(port, token, move |c| proxy.send_event(c).is_ok())?;
    std::fs::write(dir.join("board-url.txt"), &board_url)?;
    let window = WindowBuilder::new()
        .with_title("Gemini hub")
        .with_inner_size(LogicalSize::new(1600.0, 900.0))
        .build(&event_loop)?;
    let mut context = WebContext::new(Some(dir.join("webview-data")));

    // The board under the panes draws the sidebar and pane headers.
    let home = format!("http://127.0.0.1:{port}/");
    let _board = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(format!("{board_url}&app"))
        .with_navigation_handler(move |url| url.starts_with(&home))
        .build(&window)?;
    for (i, pane) in panes.iter_mut().enumerate() {
        pane.view = Some(open_pane(&window, &mut context, i, pane, 1.0)?);
    }

    let mut css = 1.0;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(command) => {
                let reply = command.reply.clone();
                if let Err(e) = handle(command, &dir, &window, &mut context, &mut panes, &mut css) {
                    let _ = reply.send((409, e.to_string()));
                }
            }
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } => {
                place(&window, &panes, css);
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *control_flow = ControlFlow::Exit
            }
            _ => {}
        }
    })
}
