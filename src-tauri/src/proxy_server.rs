use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
    Router,
};
use regex::Regex;
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicU16, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use url::Url;

/// Where the full Facebook DVR starts, and which edge timestamp the guesses are aligned to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DvrPlan {
    pub earliest: u64,
    pub from_last: bool,
}

pub type DvrCache = Arc<Mutex<HashMap<String, (Instant, Option<DvrPlan>)>>>;

#[derive(Clone)]
struct ProxyState {
    client: Client,
    port: Arc<AtomicU16>,
    /// Cache: stream key -> (checked_at, verified earliest available segment timestamp)
    dvr_cache: DvrCache,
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

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    if hex.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bs = hex.as_bytes();
    for chunk in bs.chunks_exact(2) {
        let pair = std::str::from_utf8(chunk).ok()?;
        out.push(u8::from_str_radix(pair, 16).ok()?);
    }
    Some(out)
}

fn resolve_mpd_ref(base: &Url, raw_ref: &str) -> Option<String> {
    let unescaped = raw_ref
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"");
    // Preserve MPEG-DASH template tokens like $Time$, $Number$, $RepresentationID$, $Bandwidth$
    let mut tokens: Vec<(String, String)> = Vec::new();
    let tok_re = Regex::new(r"\$[A-Za-z0-9_%]+\$").expect("valid regex");
    let protected = tok_re.replace_all(&unescaped, |caps: &regex::Captures| {
        let marker = format!("__LSD_DASH_TOK_{}__", tokens.len());
        tokens.push((marker.clone(), caps[0].to_string()));
        marker
    });
    let joined = base.join(protected.as_ref()).ok()?.to_string();
    let mut restored = joined;
    for (marker, orig) in tokens {
        restored = restored.replace(&marker, &orig);
    }
    Some(restored)
}

fn rewrite_mpd_url_to_proxy(abs_url: &str, proxy_port: u16) -> Option<String> {
    let parsed = Url::parse(abs_url).ok()?;
    let origin = parsed.origin().ascii_serialization();
    if !origin.starts_with("http://") && !origin.starts_with("https://") {
        return None;
    }
    let origin_hex = hex_encode(origin.as_bytes());
    let path_and_query = if let Some(q) = parsed.query() {
        format!("{}?{q}", parsed.path())
    } else {
        parsed.path().to_string()
    };
    let rewritten = format!("http://127.0.0.1:{proxy_port}/dash/{origin_hex}{path_and_query}");
    Some(rewritten.replace('&', "&amp;"))
}

async fn probe_seg_ok(client: &Client, url: &str) -> bool {
    let mut req = client.head(url).header(header::USER_AGENT, "Mozilla/5.0");
    if is_fb_cdn_url(url) {
        req = req
            .header(header::ORIGIN, "https://www.facebook.com")
            .header(header::REFERER, "https://www.facebook.com/");
    }
    match req.timeout(Duration::from_secs(4)).send().await {
        Ok(r) => r.status().is_success(),
        Err(_) => false,
    }
}

/// Check whether the Facebook/Meta CDN still serves old segments.
/// Segment durations vary slightly, so guesses are aligned to the newest timestamp
/// (what the downloader uses) first, then to the oldest one in the manifest.
pub async fn find_verified_earliest_seg(
    client: &Client,
    mpd_url: &str,
    mpd_xml: &str,
    cache: &DvrCache,
) -> Option<DvrPlan> {
    if !mpd_xml.contains("FBStartPts=") || !mpd_xml.contains("FBAverageDuration=") {
        return None;
    }
    let cache_key = mpd_url.split('?').next().unwrap_or(mpd_url).to_string();
    if let Ok(guard) = cache.lock() {
        if let Some((at, val)) = guard.get(&cache_key) {
            // A failed check is retried sooner than a successful one
            let ttl = if val.is_some() { 120 } else { 20 };
            if at.elapsed() < Duration::from_secs(ttl) {
                return *val;
            }
        }
    }

    let base = Url::parse(mpd_url).ok()?;
    let rep_re = Regex::new(r"(?s)<Representation\b[^>]*>(.*?)</Representation>").ok()?;
    let media_re = Regex::new(r#"\bmedia="([^"]*\$Time\$[^"]*)""#).ok()?;
    let start_re = Regex::new(r#"FBStartPts="(\d+)""#).ok()?;
    let dur_re = Regex::new(r#"FBAverageDuration="(\d+)""#).ok()?;
    let s_re = Regex::new(r#"<S\s+t="(\d+)"\s+d="(\d+)""#).ok()?;

    // Prefer the audio representation (tiny segments, fast probe)
    let mut picked: Option<(String, u64, u64, u64, u64)> = None;
    for caps in rep_re.captures_iter(mpd_xml) {
        let body = &caps[1];
        let (Some(mm), Some(ms), Some(md)) = (
            media_re.captures(body),
            start_re.captures(body),
            dur_re.captures(body),
        ) else {
            continue;
        };
        let times: Vec<u64> = s_re
            .captures_iter(body)
            .filter_map(|c| c[1].parse().ok())
            .collect();
        let (Some(&first), Some(&last)) = (times.first(), times.last()) else {
            continue;
        };
        let (Ok(start), Ok(avg)) = (ms[1].parse::<u64>(), md[1].parse::<u64>()) else {
            continue;
        };
        if avg == 0 || first <= start {
            continue;
        }
        let media = mm[1].to_string();
        let is_audio = media.contains(".m4a");
        picked = Some((media, start, avg, first, last));
        if is_audio {
            break;
        }
    }
    let (media, start_pts, avg, first_t, last_t) = picked?;
    let template = resolve_mpd_ref(&base, &media)?;

    let mut result = None;
    'search: for (anchor, from_last) in [(last_t, true), (first_t, false)] {
        let steps = anchor.saturating_sub(start_pts) / avg;
        // Full history first, then progressively shorter windows
        for back in [steps, steps.saturating_sub(5), steps / 2, 60.min(steps)] {
            if back < 10 {
                continue;
            }
            let t = anchor - back * avg;
            if probe_seg_ok(client, &template.replace("$Time$", &t.to_string())).await {
                result = Some(DvrPlan { earliest: t, from_last });
                break 'search;
            }
        }
    }

    if let Ok(mut guard) = cache.lock() {
        guard.insert(cache_key, (Instant::now(), result));
    }
    result
}

pub fn expand_fb_dash_dvr_timeline(mpd_xml: &str, plan: Option<DvrPlan>) -> String {
    let Some(plan) = plan else {
        return mpd_xml.to_string();
    };
    if !mpd_xml.contains("FBStartPts=") || !mpd_xml.contains("FBAverageDuration=") {
        return mpd_xml.to_string();
    }
    let tl_re = Regex::new(r"(?s)<SegmentTimeline([^>]*)>(.*?)</SegmentTimeline>")
        .expect("valid regex");
    let dur_re = Regex::new(r#"FBAverageDuration="(\d+)""#).expect("valid regex");
    let s_re = Regex::new(r#"<S\s+t="(\d+)"\s+d="(\d+)""#).expect("valid regex");
    let ts_depth_re = Regex::new(r#"timeShiftBufferDepth="PT[^"]+""#).expect("valid regex");

    let mut max_secs: u64 = 0;
    let expanded = tl_re.replace_all(mpd_xml, |caps: &regex::Captures| {
        let attrs = &caps[1];
        let body = &caps[2];
        let times: Vec<u64> = s_re
            .captures_iter(body)
            .filter_map(|c| c[1].parse().ok())
            .collect();
        let avg = dur_re.captures(attrs).and_then(|c| c[1].parse::<u64>().ok());
        let (Some(avg), Some(&first_t), Some(&last_t)) = (avg, times.first(), times.last()) else {
            return caps[0].to_string();
        };
        if avg == 0 || first_t <= plan.earliest {
            return caps[0].to_string();
        }
        let anchor = if plan.from_last { last_t } else { first_t };
        let start = anchor - (anchor.saturating_sub(plan.earliest) / avg) * avg;
        // Rounded, so a near-duplicate of the first real segment is not added
        let count = (first_t.saturating_sub(start) + avg / 2) / avg;
        if count == 0 {
            return caps[0].to_string();
        }
        max_secs = max_secs.max((count * avg + 60_000) / 1000);
        format!(
            "<SegmentTimeline{attrs}>\n            <S t=\"{start}\" d=\"{avg}\" r=\"{}\"/>{body}</SegmentTimeline>",
            count - 1
        )
    });

    if max_secs > 20 {
        let depth = (max_secs + 3600).max(86_400);
        ts_depth_re
            .replace(&expanded, format!(r#"timeShiftBufferDepth="PT{depth}S""#))
            .to_string()
    } else {
        expanded.to_string()
    }
}

pub fn rewrite_mpd_for_proxy(
    mpd_xml: &str,
    mpd_url: &str,
    proxy_port: u16,
    plan: Option<DvrPlan>,
) -> String {
    let mpd_xml = expand_fb_dash_dvr_timeline(mpd_xml, plan);
    let Ok(base) = Url::parse(mpd_url) else {
        return mpd_xml;
    };
    let attr_re = Regex::new(r#"(initialization|media)="([^"]+)""#).expect("valid regex");
    let base_re = Regex::new(r#"<BaseURL>([^<]+)</BaseURL>"#).expect("valid regex");

    let step1 = attr_re.replace_all(&mpd_xml, |caps: &regex::Captures| {
        let attr = &caps[1];
        let raw = &caps[2];
        if let Some(abs) = resolve_mpd_ref(&base, raw) {
            if let Some(proxied) = rewrite_mpd_url_to_proxy(&abs, proxy_port) {
                return format!(r#"{attr}="{proxied}""#);
            }
        }
        caps[0].to_string()
    });

    base_re
        .replace_all(&step1, |caps: &regex::Captures| {
            let raw = caps[1].trim();
            if let Some(abs) = resolve_mpd_ref(&base, raw) {
                if let Some(proxied) = rewrite_mpd_url_to_proxy(&abs, proxy_port) {
                    return format!("<BaseURL>{proxied}</BaseURL>");
                }
            }
            caps[0].to_string()
        })
        .to_string()
}

fn is_fb_cdn_url(url: &str) -> bool {
    let lower = url.to_lowercase();
    lower.contains("fbcdn.net") || lower.contains("facebook.com") || lower.contains("fbsbx.com")
}

async fn handle_mpd_proxy(
    State(state): State<Arc<ProxyState>>,
    Query(q): Query<ProxyQuery>,
) -> Response {
    if !q.url.starts_with("http://") && !q.url.starts_with("https://") {
        return (StatusCode::BAD_REQUEST, "Invalid URL").into_response();
    }

    let mut req = state.client.get(&q.url).header(header::USER_AGENT, "Mozilla/5.0");
    if is_fb_cdn_url(&q.url) {
        req = req
            .header(header::ORIGIN, "https://www.facebook.com")
            .header(header::REFERER, "https://www.facebook.com/");
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("MPD proxy fetch error: {e}")).into_response(),
    };
    let status = resp.status();
    let final_url = resp.url().to_string();
    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("MPD proxy read error: {e}")).into_response(),
    };

    if !status.is_success() {
        return (
            StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")],
            bytes,
        )
            .into_response();
    }

    let port = state.port.load(Ordering::Relaxed);
    let xml = String::from_utf8_lossy(&bytes);
    let earliest_t = find_verified_earliest_seg(&state.client, &final_url, &xml, &state.dvr_cache).await;
    let rewritten = rewrite_mpd_for_proxy(&xml, &final_url, port, earliest_t);

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/dash+xml"),
            (header::CACHE_CONTROL, "no-store, no-cache, must-revalidate"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            (header::ACCESS_CONTROL_EXPOSE_HEADERS, "Date, Content-Length, Content-Range"),
        ],
        rewritten,
    )
        .into_response()
}

async fn handle_dash_segment(
    State(state): State<Arc<ProxyState>>,
    Path((origin_hex, rest)): Path<(String, String)>,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Response {
    let Some(origin_bytes) = hex_decode(&origin_hex) else {
        return (StatusCode::BAD_REQUEST, "Invalid origin").into_response();
    };
    let Ok(origin) = String::from_utf8(origin_bytes) else {
        return (StatusCode::BAD_REQUEST, "Invalid origin utf8").into_response();
    };
    if !origin.starts_with("http://") && !origin.starts_with("https://") {
        return (StatusCode::BAD_REQUEST, "Invalid origin scheme").into_response();
    }
    let query_part = uri.query().map(|q| format!("?{q}")).unwrap_or_default();
    let target_url = format!("{origin}/{rest}{query_part}");

    let mut req = state
        .client
        .get(&target_url)
        .header(header::USER_AGENT, "Mozilla/5.0");
    if is_fb_cdn_url(&target_url) {
        req = req
            .header(header::ORIGIN, "https://www.facebook.com")
            .header(header::REFERER, "https://www.facebook.com/");
    }
    if let Some(range) = headers.get(header::RANGE) {
        req = req.header(header::RANGE, range);
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("DASH seg fetch error: {e}")).into_response(),
    };
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let content_range = resp
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("DASH seg read error: {e}")).into_response(),
    };

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, "Date, Content-Length, Content-Range");
    if let Some(cr) = content_range {
        builder = builder.header(header::CONTENT_RANGE, cr);
    }
    builder
        .body(axum::body::Body::from(bytes))
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Response build error").into_response())
}

pub async fn start_local_server() -> Result<u16, String> {
    let client = Client::builder()
        .build()
        .map_err(|e| format!("Failed creating proxy HTTP client: {e}"))?;
    let port_cell = Arc::new(AtomicU16::new(0));
    let state = Arc::new(ProxyState {
        client,
        port: port_cell.clone(),
        dvr_cache: Arc::new(Mutex::new(HashMap::new())),
    });

    let app = Router::new()
        .route("/yt_embed.html", get(handle_yt_embed))
        .route("/proxy", get(handle_proxy))
        .route("/mpd_proxy", get(handle_mpd_proxy))
        .route("/dash/{origin_hex}/{*rest}", get(handle_dash_segment))
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed binding local proxy port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed reading local port: {e}"))?
        .port();
    port_cell.store(port, Ordering::Relaxed);

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_expand_aligns_to_newest_segment() {
        let xml = r#"<MPD timeShiftBufferDepth="PT20S"><SegmentTimeline FBAverageDuration="2000" FBStartPts="1000"><S t="101007" d="2003"/><S t="103000" d="2000"/></SegmentTimeline></MPD>"#;
        let out = expand_fb_dash_dvr_timeline(xml, Some(DvrPlan { earliest: 1000, from_last: true }));
        assert!(out.contains(r#"<S t="1000" d="2000" r="49"/>"#), "{out}");
        assert!(out.contains("PT86400S"));
    }
}
