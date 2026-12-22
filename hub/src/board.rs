// The local board: one static page plus a small token-protected API.
// Bound to loopback only. Every command is handed to the window's event loop.
use std::{io::Read, sync::mpsc, thread, time::Duration};
use tiny_http::{Header, Method, Request, Response, Server};

pub struct Command {
    pub verb: String,
    pub pane: usize,
    pub body: String,
    pub reply: mpsc::Sender<(u16, String)>,
}

const PAGE: &str = include_str!("board.html");
const MAX_BODY: u64 = 100_000;

fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

fn respond(request: Request, status: u16, kind: &str, text: String) {
    let mut response = Response::from_string(text).with_status_code(status);
    for (name, value) in [("Content-Type", kind), ("Cache-Control", "no-store")] {
        if let Ok(h) = Header::from_bytes(name, value) {
            response.add_header(h);
        }
    }
    let _ = request.respond(response);
}

pub fn serve(
    port: u16,
    token: String,
    send: impl Fn(Command) -> bool + Send + 'static,
) -> Result<(), Box<dyn std::error::Error>> {
    let server = Server::http(("127.0.0.1", port))
        .map_err(|e| format!("port {port} is not available: {e}"))?;
    let hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    thread::spawn(move || {
        for mut request in server.incoming_requests() {
            // A foreign Host name means a website is rebinding DNS at us.
            if !header(&request, "Host").is_some_and(|h| hosts.iter().any(|a| a == h)) {
                respond(request, 403, "text/plain", "wrong host".into());
                continue;
            }
            let url = request.url().to_string();
            if *request.method() == Method::Get && url == "/" {
                respond(request, 200, "text/html; charset=utf-8", PAGE.into());
                continue;
            }
            // Other sites cannot send this header without a preflight we never answer.
            if header(&request, "X-Token") != Some(token.as_str()) {
                respond(request, 403, "text/plain", "bad token".into());
                continue;
            }
            // /api/<verb> or /api/<verb>/<agent number, from 1>
            let mut parts = url.trim_start_matches("/api/").split('/');
            let verb = parts.next().unwrap_or_default().to_string();
            let pane = parts
                .next()
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| n.checked_sub(1))
                .unwrap_or(0);
            let wanted = if verb == "state" { Method::Get } else { Method::Post };
            if *request.method() != wanted {
                respond(request, 405, "text/plain", "wrong method".into());
                continue;
            }
            let mut body = String::new();
            if request.as_reader().take(MAX_BODY).read_to_string(&mut body).is_err() {
                respond(request, 400, "text/plain", "body is not text".into());
                continue;
            }
            let (reply, answer) = mpsc::channel();
            let (status, text) = if send(Command { verb, pane, body, reply }) {
                answer
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap_or((504, "the chat did not answer".into()))
            } else {
                (503, "the window is closing".into())
            };
            respond(request, status, "text/plain; charset=utf-8", text);
        }
    });
    Ok(())
}
