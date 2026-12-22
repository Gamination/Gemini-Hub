//! A small single-user OAuth 2.1 server for the public listener: one client,
//! authorization code with PKCE S256, and a password typed on the consent page.
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::{Form, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const CODE_LIFE: Duration = Duration::from_secs(5 * 60);
const ACCESS_LIFE: Duration = Duration::from_secs(60 * 60);
const REFRESH_LIFE: u64 = 30 * 24 * 60 * 60;

/// Google's redirect addresses for connected apps.
const REDIRECT_HOSTS: [&str; 3] = [
    "https://oauth-redirect.googleusercontent.com/",
    "https://oauth-redirect-sandbox.googleusercontent.com/",
    "https://oauth-redirect-test.googleusercontent.com/",
];

#[derive(Serialize, Deserialize)]
pub struct Secrets {
    pub client_id: String,
    pub client_secret: String,
    /// Typed by the owner on the consent page.
    pub password: String,
}

struct Code {
    redirect_uri: String,
    challenge: String,
    made: Instant,
}

#[derive(Default)]
struct Issued {
    codes: HashMap<String, Code>,
    /// Hash of each token to its expiry (Unix seconds). Both are kept on disk, so
    /// a restart does not sign the chats out.
    access: HashMap<String, u64>,
    refresh: HashMap<String, u64>,
}

pub struct Auth {
    pub base: String,
    secrets: Secrets,
    dir: PathBuf,
    issued: Mutex<Issued>,
    /// Held while a wrong password waits, which caps the guessing rate.
    slow: tokio::sync::Mutex<()>,
}

pub fn random() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("no random source: {e}"))?;
    Ok(B64.encode(bytes))
}

fn hash(text: &str) -> String {
    B64.encode(Sha256::digest(text.as_bytes()))
}

/// Compares through hashes, so timing says nothing about the secret.
fn same(a: &str, b: &str) -> bool {
    hash(a) == hash(b)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn allowed_redirect(uri: &str) -> bool {
    REDIRECT_HOSTS.iter().any(|host| {
        uri.strip_prefix(host)
            .is_some_and(|path| path.starts_with("r/") || path.starts_with("a/"))
    }) && !uri.contains(['#', '\r', '\n'])
}

impl Auth {
    pub fn load(base: String, dir: PathBuf) -> Result<Self, Box<dyn std::error::Error>> {
        let file = dir.join("oauth-secrets.json");
        let secrets = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let fresh = Secrets {
                    client_id: "gemini-hub".into(),
                    client_secret: random()?,
                    password: random()?,
                };
                std::fs::write(&file, serde_json::to_vec_pretty(&fresh)?)?;
                fresh
            }
            Err(e) => return Err(e.into()),
        };
        let saved = |name: &str| -> HashMap<String, u64> {
            std::fs::read(dir.join(name)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
        };
        let issued = Issued {
            access: saved("oauth-access.json"),
            refresh: saved("oauth-refresh.json"),
            ..Issued::default()
        };
        Ok(Self {
            base,
            secrets,
            dir,
            issued: Mutex::new(issued),
            slow: tokio::sync::Mutex::new(()),
        })
    }

    pub fn accepts(&self, bearer: &str) -> bool {
        self.issued
            .lock()
            .is_ok_and(|i| i.access.get(&hash(bearer)).is_some_and(|end| *end > now()))
    }

    fn challenge_header(&self) -> String {
        format!("Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"", self.base)
    }

    /// `had_token` tells the app its token is stale, so it should renew it.
    pub fn unauthorized(&self, had_token: bool) -> Response {
        let mut challenge = self.challenge_header();
        if had_token {
            challenge.push_str(", error=\"invalid_token\"");
        }
        (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, challenge)]).into_response()
    }
}

#[derive(Deserialize, Default)]
struct Ask {
    #[serde(default)]
    response_type: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    code_challenge: String,
    #[serde(default)]
    code_challenge_method: String,
    #[serde(default)]
    password: String,
}

impl Ask {
    /// Anything wrong here is shown to the user and never redirected.
    fn problem(&self, auth: &Auth) -> Option<&'static str> {
        if self.client_id != auth.secrets.client_id {
            Some("unknown client")
        } else if !allowed_redirect(&self.redirect_uri) {
            Some("redirect address is not allowed")
        } else if self.response_type != "code" {
            Some("only response_type=code is supported")
        } else if self.code_challenge.is_empty() || self.code_challenge_method != "S256" {
            Some("PKCE with S256 is required")
        } else {
            None
        }
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn page(status: StatusCode, body: String) -> Response {
    let headers = [
        (header::CACHE_CONTROL, "no-store"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
        ),
        (header::REFERRER_POLICY, "no-referrer"),
    ];
    let style = "<style>body{font:16px sans-serif;max-width:28rem;margin:4rem auto;padding:0 1rem}\
                 input,button{font:inherit;padding:.5rem;width:100%;box-sizing:border-box;margin:.3rem 0}</style>";
    (status, headers, Html(format!("<!doctype html><meta charset=utf-8>{style}{body}"))).into_response()
}

fn consent(ask: &Ask, note: &str, status: StatusCode) -> Response {
    let hidden: String = [
        ("response_type", &ask.response_type),
        ("client_id", &ask.client_id),
        ("redirect_uri", &ask.redirect_uri),
        ("state", &ask.state),
        ("code_challenge", &ask.code_challenge),
        ("code_challenge_method", &ask.code_challenge_method),
    ]
    .iter()
    .map(|(name, value)| format!("<input type=hidden name={name} value=\"{}\">", escape(value)))
    .collect();
    page(
        status,
        format!(
            "<h2>Allow access to your agent tools?</h2><p>This lets the connected app run commands \
             in your sandboxes.</p><p>It will return you to:<br><small>{}</small></p><p>{note}</p>\
             <form method=post action=authorize>{hidden}\
             <input type=password name=password placeholder=\"Hub password\" autofocus required>\
             <button>Allow</button></form>",
            escape(&ask.redirect_uri)
        ),
    )
}

async fn show(State(auth): State<Arc<Auth>>, Query(ask): Query<Ask>) -> Response {
    match ask.problem(&auth) {
        Some(problem) => page(StatusCode::BAD_REQUEST, format!("<p>{problem}</p>")),
        None => consent(&ask, "", StatusCode::OK),
    }
}

async fn approve(State(auth): State<Arc<Auth>>, Form(ask): Form<Ask>) -> Response {
    if let Some(problem) = ask.problem(&auth) {
        return page(StatusCode::BAD_REQUEST, format!("<p>{problem}</p>"));
    }
    {
        let _turn = auth.slow.lock().await;
        if !same(&ask.password, &auth.secrets.password) {
            tokio::time::sleep(Duration::from_secs(2)).await;
            return consent(&ask, "Wrong password.", StatusCode::FORBIDDEN);
        }
    }
    let (Ok(code), Ok(mut issued)) = (random(), auth.issued.lock()) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    issued.codes.retain(|_, c| c.made.elapsed() < CODE_LIFE);
    issued.codes.insert(
        hash(&code),
        Code {
            redirect_uri: ask.redirect_uri.clone(),
            challenge: ask.code_challenge,
            made: Instant::now(),
        },
    );
    let state: String = url::form_urlencoded::byte_serialize(ask.state.as_bytes()).collect();
    let join = if ask.redirect_uri.contains('?') { '&' } else { '?' };
    let target = format!("{}{join}code={code}&state={state}", ask.redirect_uri);
    (StatusCode::FOUND, [(header::LOCATION, target)]).into_response()
}

#[derive(Deserialize)]
struct Exchange {
    grant_type: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    code_verifier: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    client_secret: String,
}

fn refused(status: StatusCode, error: &str) -> Response {
    (status, Json(serde_json::json!({ "error": error }))).into_response()
}

/// Client credentials from the Basic header or from the form body.
fn client_ok(auth: &Auth, headers: &HeaderMap, form: &Exchange) -> bool {
    let basic = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|v| base64::engine::general_purpose::STANDARD.decode(v).ok())
        .and_then(|v| String::from_utf8(v).ok());
    let (id, secret) = match basic.as_deref().and_then(|v| v.split_once(':')) {
        Some((id, secret)) => (id, secret),
        None => (form.client_id.as_str(), form.client_secret.as_str()),
    };
    id == auth.secrets.client_id && same(secret, &auth.secrets.client_secret)
}

async fn token(State(auth): State<Arc<Auth>>, headers: HeaderMap, Form(form): Form<Exchange>) -> Response {
    if !client_ok(&auth, &headers, &form) {
        return refused(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    let (Ok(access), Ok(new_refresh), Ok(mut issued)) = (random(), random(), auth.issued.lock()) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error");
    };
    let refresh = match form.grant_type.as_str() {
        "authorization_code" => {
            // Removing it first makes every code single use, even on failure.
            let good = issued.codes.remove(&hash(&form.code)).is_some_and(|c| {
                c.made.elapsed() < CODE_LIFE
                    && c.redirect_uri == form.redirect_uri
                    && c.challenge == hash(&form.code_verifier)
            });
            if !good {
                return refused(StatusCode::BAD_REQUEST, "invalid_grant");
            }
            new_refresh
        }
        "refresh_token" => {
            let live = issued.refresh.get(&hash(&form.refresh_token)).is_some_and(|end| *end > now());
            if !live {
                return refused(StatusCode::BAD_REQUEST, "invalid_grant");
            }
            // Google asks for the same refresh token, with its life extended.
            form.refresh_token.clone()
        }
        _ => return refused(StatusCode::BAD_REQUEST, "unsupported_grant_type"),
    };
    issued.refresh.retain(|_, end| *end > now());
    issued.refresh.insert(hash(&refresh), now() + REFRESH_LIFE);
    issued.access.retain(|_, end| *end > now());
    issued.access.insert(hash(&access), now() + ACCESS_LIFE.as_secs());
    for (name, tokens) in [("oauth-access.json", &issued.access), ("oauth-refresh.json", &issued.refresh)] {
        let target = auth.dir.join(name);
        let temp = auth.dir.join(format!("{name}.tmp"));
        let saved = serde_json::to_vec(tokens)
            .map_err(std::io::Error::other)
            .and_then(|b| std::fs::write(&temp, b))
            .and_then(|()| std::fs::rename(&temp, &target));
        if let Err(e) = saved {
            eprintln!("could not save {name} ({e}); the app will have to reconnect after a restart");
        }
    }
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": ACCESS_LIFE.as_secs(),
            "refresh_token": refresh,
            "scope": "mcp",
        })),
    )
        .into_response()
}

async fn server_metadata(State(auth): State<Arc<Auth>>) -> Json<serde_json::Value> {
    let base = &auth.base;
    Json(serde_json::json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
        "scopes_supported": ["mcp"],
    }))
}

async fn resource_metadata(State(auth): State<Arc<Auth>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "resource": format!("{}/mcp", auth.base),
        "authorization_servers": [auth.base],
        "scopes_supported": ["mcp"],
    }))
}

pub fn routes(auth: Arc<Auth>) -> Router {
    Router::new()
        .route("/.well-known/oauth-authorization-server", get(server_metadata))
        .route("/.well-known/openid-configuration", get(server_metadata))
        .route("/.well-known/oauth-protected-resource", get(resource_metadata))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource_metadata))
        .route("/authorize", get(show).post(approve))
        .route("/token", post(token))
        .with_state(auth)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sign_in_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("hub-oauth-{}", random().unwrap()));
        std::fs::create_dir_all(&dir).unwrap();
        let refresh = HashMap::from([(hash("old"), now() + 60)]);
        std::fs::write(dir.join("oauth-refresh.json"), serde_json::to_vec(&refresh).unwrap()).unwrap();
        let auth = Arc::new(Auth::load("https://x".into(), dir.clone()).unwrap());
        let form = Exchange {
            grant_type: "refresh_token".into(),
            refresh_token: "old".into(),
            client_id: auth.secrets.client_id.clone(),
            client_secret: auth.secrets.client_secret.clone(),
            code: String::new(),
            redirect_uri: String::new(),
            code_verifier: String::new(),
        };
        let answer = token(State(auth), HeaderMap::new(), Form(form)).await;
        let body = axum::body::to_bytes(answer.into_body(), 4096).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let access = body["access_token"].as_str().unwrap();
        let restarted = Auth::load("https://x".into(), dir.clone()).unwrap();
        assert!(restarted.accepts(access));
        assert!(!restarted.accepts("something else"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_googles_redirects_pass() {
        assert!(allowed_redirect("https://oauth-redirect.googleusercontent.com/r/abc"));
        for bad in [
            "https://evil.example/r/abc",
            "http://oauth-redirect.googleusercontent.com/r/abc",
            "https://oauth-redirect.googleusercontent.com.evil.example/r/abc",
            "https://oauth-redirect.googleusercontent.com/x",
            "https://oauth-redirect.googleusercontent.com/r/a#b",
        ] {
            assert!(!allowed_redirect(bad), "{bad}");
        }
    }
}
