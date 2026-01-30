use axum::{
    Router,
    body::Bytes,
    extract::{Query, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::{get, post},
};
use clap::Parser;
use rand::{Rng, distributions::Alphanumeric};
use serde::Deserialize;
use std::{net::SocketAddr, sync::Arc};

mod x11paste;

#[derive(Parser, Debug)]
#[command(
    name = "phonepaste",
    about = "Paste phone text into the focused X11 window (GNOME/X11 friendly)."
)]
struct Args {
    /// Where to listen, e.g. 0.0.0.0:8765 (LAN) or 127.0.0.1:8765 (ADB reverse).
    #[arg(long, default_value = "0.0.0.0:8765")]
    listen: SocketAddr,

    /// Shared token for very simple auth. If omitted, a random token is generated.
    #[arg(long)]
    token: Option<String>,

    /// Disable token auth entirely (not recommended on LAN).
    #[arg(long, default_value_t = false)]
    no_auth: bool,

    /// Restore the clipboard after pasting (reduces clipboard disruption).
    #[arg(long, default_value_t = true)]
    restore_clipboard: bool,

    /// Press Enter after pasting (useful for chat apps).
    #[arg(long, default_value_t = false)]
    enter_after_paste: bool,

    /// Delay before sending Enter (ms). Helps ensure paste completes.
    #[arg(long, default_value_t = 80)]
    enter_delay_ms: u64,
}

#[derive(Clone)]
struct AppState {
    token: Option<String>,
    restore_clipboard: bool,
    enter_after_paste: bool,
    enter_delay_ms: u64,
}

#[derive(Debug, Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PasteQuery {
    token: Option<String>,
    keys: Option<String>,
    enter: Option<String>,
}

#[tokio::main]
async fn main() {
    let args = Args::parse();

    if std::env::var("DISPLAY").is_err() {
        eprintln!("warning: DISPLAY is not set; X11 paste will likely fail.");
    }
    if let Ok(session) = std::env::var("XDG_SESSION_TYPE") {
        if session != "x11" {
            eprintln!(
                "warning: XDG_SESSION_TYPE={session:?}; this tool targets X11. (Wayland will likely not work.)"
            );
        }
    }

    let token = if args.no_auth {
        None
    } else if let Some(t) = args.token.clone() {
        if t.trim().is_empty() { None } else { Some(t) }
    } else {
        Some(gen_token(24))
    };

    let state = Arc::new(AppState {
        token: token.clone(),
        restore_clipboard: args.restore_clipboard,
        enter_after_paste: args.enter_after_paste,
        enter_delay_ms: args.enter_delay_ms,
    });

    let app = Router::new()
        .route("/", get(root))
        .route("/paste", post(paste))
        .with_state(state);

    let listener = match tokio::net::TcpListener::bind(args.listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: failed to bind {}: {e}", args.listen);
            std::process::exit(1);
        }
    };
    let bound = listener.local_addr().unwrap_or(args.listen);

    eprintln!("listening on http://{}", bound);
    if let Some(t) = token {
        eprintln!(
            "open on phone: http://<ubuntu-ip>:{}?token={}",
            bound.port(),
            t
        );
        eprintln!(
            "adb reverse tip: adb reverse tcp:{0} tcp:{0} ; then open http://127.0.0.1:{0}?token={1}",
            bound.port(),
            t
        );
    } else {
        eprintln!("open on phone: http://<ubuntu-ip>:{}/", bound.port());
    }

    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    if let Err(e) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
    {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}

async fn root(
    State(state): State<Arc<AppState>>,
    Query(q): Query<TokenQuery>,
) -> impl IntoResponse {
    if !auth_ok(&state, q.token.as_deref()) {
        return (StatusCode::FORBIDDEN, "missing/invalid token\n").into_response();
    }

    let token_js = state.token.as_deref().unwrap_or("");
    let enter_checked = if state.enter_after_paste { "checked" } else { "" };
    let html = format!(
        r#"<!doctype html>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>PhonePaste</title>
<style>
body {{ font-family: system-ui, sans-serif; margin: 12px; }}
textarea {{ width: 100%; height: 55vh; font-size: 18px; }}
button {{ width: 32%; height: 48px; font-size: 16px; }}
.row {{ display: flex; gap: 8px; margin-top: 10px; }}
.opts {{ margin-top: 10px; font-size: 16px; }}
</style>
<textarea id="t" placeholder="在手机上输入中文，然后点发送。"></textarea>
<div class="opts">
  <label><input id="enter" type="checkbox" {enter_checked}> 自动回车（Enter）</label>
</div>
<div class="row">
  <button onclick="sendText('ctrl+v')">发送 Ctrl+V</button>
  <button onclick="sendText('ctrl+shift+v')">发送 Ctrl+Shift+V</button>
  <button onclick="sendText('shift+insert')">发送 Shift+Insert</button>
</div>
<script>
const TOKEN = {token_json};
async function sendText(keys) {{
  const text = document.getElementById('t').value;
  if (!text) return;
  const qp = new URLSearchParams();
  if (TOKEN) qp.set('token', TOKEN);
  qp.set('keys', keys);
  if (document.getElementById('enter').checked) qp.set('enter', 'true');
  const res = await fetch('/paste?' + qp.toString(), {{
    method: 'POST',
    headers: {{ 'Content-Type': 'text/plain; charset=utf-8' }},
    body: text
  }});
  if (!res.ok) {{
    let msg = '';
    try {{ msg = await res.text(); }} catch (e) {{}}
    alert('send failed: ' + res.status + (msg ? '\\n' + msg : ''));
    return;
  }}
  document.getElementById('t').value = '';
}}
</script>
"#,
        token_json = serde_json::to_string(token_js).unwrap_or_else(|_| "\"\"".to_string()),
        enter_checked = enter_checked,
    );

    Html(html).into_response()
}

async fn paste(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PasteQuery>,
    body: Bytes,
) -> impl IntoResponse {
    if !auth_ok(&state, q.token.as_deref()) {
        return (StatusCode::FORBIDDEN, "missing/invalid token\n").into_response();
    }

    let keys = q.keys.as_deref().unwrap_or("ctrl+v");
    if !is_allowed_keys(keys) {
        return (
            StatusCode::BAD_REQUEST,
            "invalid keys (allowed: ctrl+v, ctrl+shift+v, shift+insert)\n",
        )
            .into_response();
    }

    if body.len() > 256 * 1024 {
        return (StatusCode::PAYLOAD_TOO_LARGE, "text too large\n").into_response();
    }

    let enter = match q.enter.as_deref() {
        None => state.enter_after_paste,
        Some(v) => match parse_bool_like(v) {
            Some(b) => b,
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    "invalid enter (use true/false or 1/0)\n",
                )
                    .into_response();
            }
        },
    };

    let state2 = state.clone();
    let text = body.to_vec();
    let keys = keys.to_string();
    match tokio::task::spawn_blocking(move || do_paste(&state2, &text, &keys, enter)).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(msg)) => (StatusCode::INTERNAL_SERVER_ERROR, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal error\n").into_response(),
    }
}

fn auth_ok(state: &AppState, provided: Option<&str>) -> bool {
    match state.token.as_deref() {
        None => true,
        Some(expected) => provided.is_some_and(|t| t == expected),
    }
}

fn is_allowed_keys(keys: &str) -> bool {
    matches!(keys, "ctrl+v" | "ctrl+shift+v" | "shift+insert")
}

fn do_paste(state: &AppState, text: &[u8], keys: &str, enter: bool) -> Result<(), String> {
    x11paste::paste(
        text,
        keys,
        state.restore_clipboard,
        enter,
        state.enter_delay_ms,
    )
}

fn gen_token(len: usize) -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(len)
        .map(char::from)
        .collect()
}

fn parse_bool_like(s: &str) -> Option<bool> {
    let s = s.trim();
    if s == "1"
        || s.eq_ignore_ascii_case("true")
        || s.eq_ignore_ascii_case("yes")
        || s.eq_ignore_ascii_case("y")
        || s.eq_ignore_ascii_case("on")
    {
        Some(true)
    } else if s == "0"
        || s.eq_ignore_ascii_case("false")
        || s.eq_ignore_ascii_case("no")
        || s.eq_ignore_ascii_case("n")
        || s.eq_ignore_ascii_case("off")
    {
        Some(false)
    } else {
        None
    }
}
