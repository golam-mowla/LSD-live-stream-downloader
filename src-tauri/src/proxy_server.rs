use axum::{
    extract::{Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
    Router,
};
use regex::Regex;
use reqwest::Client;
use serde::Deserialize;
use std::sync::Arc;
use tokio::net::TcpListener;
use url::Url;

#[derive(Clone)]
struct ProxyState {
    client: Client,
}

#[derive(Deserialize)]
struct ProxyQuery {
    url: String,
    /// When `1`, the playlist is an ongoing recording (e.g. a Kick VOD of a live stream).
    /// We strip VOD/ENDLIST markers so hls.js keeps polling the playlist for new segments.
    #[serde(default)]
    live: Option<u8>,
}

#[derive(Deserialize)]
struct EmbedQuery {
    #[allow(dead_code)]
    v: String,
}

const YT_EMBED_HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8" />
<style>
  html, body, #player { margin: 0; padding: 0; width: 100%; height: 100%; background: #000; overflow: hidden; }
</style>
</head>
<body>
<div id="player"></div>
<script src="https://www.youtube.com/iframe_api"></script>
<script>
const params = new URLSearchParams(location.search);
let videoId = params.get("v") || "";
let player = null;
let ready = false;

function post(type, payload) {
  window.parent.postMessage({ source: "lsd-yt-embed", type, ...payload }, "*");
}

window.onYouTubeIframeAPIReady = function() {
  player = new YT.Player("player", {
    videoId,
    playerVars: {
      autoplay: 1,
      controls: 1,
      rel: 0,
      modestbranding: 1,
      playsinline: 1,
      origin: window.location.origin
    },
    events: {
      onReady: () => {
        ready = true;
        post("ready", { duration: Number(player.getDuration() || 0) });
      },
      onError: (e) => post("error", { code: e.data })
    }
  });
};

window.addEventListener("message", (ev) => {
  if (!ready || !player || !ev.data || ev.data.target !== "lsd-yt-embed") return;
  const cmd = ev.data.cmd;
  if (cmd === "load" && ev.data.videoId) player.loadVideoById(ev.data.videoId);
  else if (cmd === "seekTo") player.seekTo(Number(ev.data.sec || 0), true);
  else if (cmd === "play") player.playVideo();
  else if (cmd === "pause") player.pauseVideo();
  else if (cmd === "toggle") {
    if (player.getPlayerState() === 1) player.pauseVideo();
    else player.playVideo();
  }
});

setInterval(() => {
  if (!ready || !player || typeof player.getCurrentTime !== "function") return;
  post("tick", {
    currentTime: Number(player.getCurrentTime() || 0),
    duration: Number(player.getDuration() || 0),
    state: player.getPlayerState()
  });
}, 250);
</script>
</body>
</html>
"#;

pub fn rewrite_m3u8_for_proxy(playlist_text: &str, base_url: &str, live: bool) -> String {
    let live_suffix = if live { "&live=1" } else { "" };
    let base = Url::parse(base_url).ok();
    let uri_re = Regex::new(r#"URI="([^"]+)""#).expect("valid regex");
    let mut out = String::with_capacity(playlist_text.len() + 256);

    for line in playlist_text.lines() {
        let trimmed = line.trim();
        if live
            && (trimmed.eq_ignore_ascii_case("#EXT-X-ENDLIST")
                || trimmed.eq_ignore_ascii_case("#EXT-X-PLAYLIST-TYPE:VOD"))
        {
            continue;
        }
        if trimmed.is_empty() {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if trimmed.starts_with('#') {
            let replaced = uri_re.replace_all(line, |caps: &regex::Captures| {
                let raw_uri = &caps[1];
                let abs = base
                    .as_ref()
                    .and_then(|b| b.join(raw_uri).ok())
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| raw_uri.to_string());
                let enc: String = url::form_urlencoded::byte_serialize(abs.as_bytes()).collect();
                format!(r#"URI="/proxy?url={enc}{live_suffix}""#)
            });
            out.push_str(&replaced);
            out.push('\n');
        } else {
            let abs = base
                .as_ref()
                .and_then(|b| b.join(trimmed).ok())
                .map(|u| u.to_string())
                .unwrap_or_else(|| trimmed.to_string());
            let enc: String = url::form_urlencoded::byte_serialize(abs.as_bytes()).collect();
            out.push_str(&format!("/proxy?url={enc}{live_suffix}\n"));
        }
    }
    out
}

async fn handle_yt_embed(Query(_q): Query<EmbedQuery>) -> Html<&'static str> {
    Html(YT_EMBED_HTML)
}

async fn handle_proxy(State(state): State<Arc<ProxyState>>, Query(q): Query<ProxyQuery>) -> Response {
    if !q.url.starts_with("http://") && !q.url.starts_with("https://") {
        return (StatusCode::BAD_REQUEST, "Invalid URL").into_response();
    }

    let resp = match state
        .client
        .get(&q.url)
        .header(header::USER_AGENT, "Mozilla/5.0")
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("Proxy fetch error: {e}")).into_response(),
    };

    let final_url = resp.url().to_string();
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();

    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("Proxy read error: {e}")).into_response(),
    };

    let is_m3u8 = content_type.to_lowercase().contains("mpegurl")
        || final_url.to_lowercase().contains(".m3u8");

    if is_m3u8 {
        let text = String::from_utf8_lossy(&bytes);
        let rewritten = rewrite_m3u8_for_proxy(&text, &final_url, q.live == Some(1));
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
                (header::CACHE_CONTROL, "no-store, no-cache, must-revalidate"),
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            ],
            rewritten,
        )
            .into_response();
    }

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type.as_str()),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        bytes,
    )
        .into_response()
}

pub async fn start_local_server() -> Result<u16, String> {
    let client = Client::builder()
        .build()
        .map_err(|e| format!("Failed creating proxy HTTP client: {e}"))?;
    let state = Arc::new(ProxyState { client });

    let app = Router::new()
        .route("/yt_embed.html", get(handle_yt_embed))
        .route("/proxy", get(handle_proxy))
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed binding local proxy port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed reading local port: {e}"))?
        .port();

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(port)
}
