use crate::tools::{augmented_path_env, configure_no_window, cookies_file_path, resolve_tool};
use futures_util::stream::{self, StreamExt};
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use url::Url;

#[derive(Debug, Clone, Serialize)]
pub struct ClipProgress {
    pub stage: String,
    pub percent: f64,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeResult {
    pub title: String,
    pub is_live: bool,
    pub duration: Option<f64>,
    pub platform: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrowserStreamResult {
    pub stream_url: String,
    pub proxy_url: String,
    pub is_hls: bool,
    pub is_dash: bool,
    pub has_dvr: bool,
    pub effective_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipRequestItem {
    pub url: String,
    pub start: String,
    pub end: String,
    pub quality: Option<String>,
    pub chunk: Option<String>,
    pub accurate: Option<bool>,
    pub cookies_from_browser: Option<String>,
    pub from_now: Option<bool>,
}

pub fn parse_timestamp(value: &str) -> Result<f64, String> {
    let raw = value.trim().to_lowercase();
    if raw.is_empty() {
        return Err("Timestamp cannot be empty".to_string());
    }
    if let Ok(sec) = raw.parse::<f64>() {
        if sec.is_finite() && sec >= 0.0 {
            return Ok(sec);
        }
    }

    let dur_re = Regex::new(r"^(?:(\d+(?:\.\d+)?)h)?(?:(\d+(?:\.\d+)?)m)?(?:(\d+(?:\.\d+)?)s)?$")
        .expect("valid regex");
    if let Some(caps) = dur_re.captures(&raw) {
        if caps.get(1).is_some() || caps.get(2).is_some() || caps.get(3).is_some() {
            let h: f64 = caps.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0.0);
            let m: f64 = caps.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0.0);
            let s: f64 = caps.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0.0);
            return Ok(h * 3600.0 + m * 60.0 + s);
        }
    }

    let parts: Vec<&str> = raw.split(':').collect();
    if parts.len() == 2 || parts.len() == 3 {
        let mut nums = Vec::with_capacity(parts.len());
        for p in parts {
            let n = p
                .parse::<f64>()
                .map_err(|_| format!("Invalid time format '{value}'"))?;
            if !n.is_finite() || n < 0.0 {
                return Err(format!("Invalid time format '{value}'"));
            }
            nums.push(n);
        }
        return Ok(if nums.len() == 2 {
            nums[0] * 60.0 + nums[1]
        } else {
            nums[0] * 3600.0 + nums[1] * 60.0 + nums[2]
        });
    }

    Err(format!(
        "Invalid time format '{value}'. Use HH:MM:SS, MM:SS, seconds (180), or 2m30s."
    ))
}

pub fn format_timestamp(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub fn format_filename_time(seconds: f64) -> String {
    format_timestamp(seconds).replace(':', "-")
}

pub fn split_into_chunks(start_sec: f64, end_sec: f64, chunk_sec: f64) -> Result<Vec<(f64, f64)>, String> {
    if chunk_sec <= 0.0 {
        return Err("Chunk duration must be positive".to_string());
    }
    if end_sec <= start_sec {
        return Err("End time must be greater than start time".to_string());
    }
    let mut chunks = Vec::new();
    let mut cur = start_sec;
    while cur < end_sec - 1e-6 {
        let nxt = (cur + chunk_sec).min(end_sec);
        chunks.push((cur, nxt));
        cur = nxt;
    }
    Ok(chunks)
}

pub fn build_format_selector(quality: &str) -> Result<String, String> {
    let q = quality.trim().to_lowercase();
    if q == "audio" {
        return Ok("bestaudio/best".to_string());
    }
    if q == "best" {
        return Ok("bv*+ba/b".to_string());
    }
    let digits = q.trim_end_matches('p');
    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
        return Ok(format!(
            "bv*[height<={digits}]+ba/b[height<={digits}]/bv*+ba/b"
        ));
    }
    Err(format!(
        "Unsupported quality '{quality}'. Use best, 1080, 720, 480, or audio."
    ))
}

pub fn sanitize_filename(name: &str, max_len: usize) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 32 => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == ' ' || c == '.');
    let fallback = if trimmed.is_empty() { "stream_clip" } else { trimmed };
    fallback.chars().take(max_len).collect()
}

/// Append an extension without treating dots inside the title as one.
fn with_media_ext(path: &Path, ext: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".");
    name.push(ext);
    PathBuf::from(name)
}

pub fn fmt_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 MB".to_string();
    }
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else {
        format!("{mb:.1} MB")
    }
}

pub fn detect_platform(raw_url: &str) -> String {
    let lower = raw_url.to_lowercase();
    if lower.contains("youtube.com") || lower.contains("youtu.be") {
        "YouTube".to_string()
    } else if lower.contains("kick.com") {
        "Kick".to_string()
    } else if lower.contains("twitch.tv") {
        "Twitch".to_string()
    } else if lower.contains("facebook.com") || lower.contains("fb.watch") {
        "Facebook".to_string()
    } else if lower.contains("twitter.com") || lower.contains("x.com") {
        "X / Twitter".to_string()
    } else if lower.contains("instagram.com") {
        "Instagram".to_string()
    } else if lower.contains("tiktok.com") {
        "TikTok".to_string()
    } else {
        "Stream".to_string()
    }
}

pub fn is_kick_channel_url(raw_url: &str) -> Option<String> {
    let re = Regex::new(r"(?i)^https?://(?:www\.)?kick\.com/([\w-]+)/?(?:[?#].*)?$")
        .expect("valid regex");
    let slug = re
        .captures(raw_url.trim())
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())?;
    if matches!(
        slug.to_lowercase().as_str(),
        "video" | "videos" | "categories" | "search" | "auth" | "clips"
    ) {
        return None;
    }
    Some(slug)
}

pub fn is_kick_vod_url(raw_url: &str) -> bool {
    let re = Regex::new(r"(?i)^https?://(?:www\.)?kick\.com/[\w-]+/videos/[\da-f-]+")
        .expect("valid regex");
    re.is_match(raw_url.trim())
}

fn require_yt_dlp() -> Result<PathBuf, String> {
    resolve_tool("yt-dlp").ok_or_else(|| {
        "yt-dlp is not installed. Open Settings & Updates to download yt-dlp automatically.".to_string()
    })
}

fn require_ffmpeg_pair() -> Result<(PathBuf, PathBuf), String> {
    let ffmpeg = resolve_tool("ffmpeg").ok_or_else(|| {
        "FFmpeg is not installed. Open Settings & Updates to download FFmpeg automatically.".to_string()
    })?;
    let ffprobe = resolve_tool("ffprobe").ok_or_else(|| {
        "FFprobe is not installed. Open Settings & Updates to download FFmpeg automatically.".to_string()
    })?;
    Ok((ffmpeg, ffprobe))
}

fn append_cookie_args(args: &mut Vec<String>, cookies_from_browser: Option<&str>) {
    if let Some(choice) = cookies_from_browser.filter(|b| !b.is_empty()) {
        if choice == "file" {
            let path = cookies_file_path();
            if path.is_file() {
                args.push("--cookies".to_string());
                args.push(path.to_string_lossy().to_string());
            }
        } else {
            args.push("--cookies-from-browser".to_string());
            args.push(choice.to_string());
        }
    }
}

async fn run_yt_dlp_json(args: &[String]) -> Result<Value, String> {
    let ytdlp = require_yt_dlp()?;
    let mut cmd = Command::new(&ytdlp);
    cmd.env("PATH", augmented_path_env())
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let out = cmd
        .output()
        .await
        .map_err(|e| format!("Failed starting yt-dlp: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("yt-dlp exited with {}", out.status)
        } else {
            err
        });
    }
    serde_json::from_slice::<Value>(&out.stdout)
        .map_err(|e| format!("Failed parsing yt-dlp JSON output: {e}"))
}

pub async fn resolve_dvr_url(raw_url: &str, cookies_from_browser: Option<&str>) -> (String, bool) {
    let Some(slug) = is_kick_channel_url(raw_url) else {
        return (raw_url.to_string(), false);
    };
    let videos_url = format!("https://kick.com/{slug}/videos");
    let mut args = vec![
        "-J".to_string(),
        "--no-warnings".to_string(),
        "--flat-playlist".to_string(),
        "--playlist-items".to_string(),
        "1".to_string(),
    ];
    append_cookie_args(&mut args, cookies_from_browser);
    args.push(videos_url);

    if let Ok(json) = run_yt_dlp_json(&args).await {
        if let Some(entries) = json.get("entries").and_then(|e| e.as_array()) {
            if let Some(first) = entries.first() {
                let is_live = first.get("is_live").and_then(|v| v.as_bool()).unwrap_or(false);
                if is_live {
                    if let Some(id) = first.get("id").and_then(|v| v.as_str()) {
                        return (format!("https://kick.com/{slug}/videos/{id}"), true);
                    }
                }
            }
        }
    }
    (raw_url.to_string(), false)
}

fn is_facebook_url(raw_url: &str) -> bool {
    let lower = raw_url.to_lowercase();
    lower.contains("facebook.com") || lower.contains("fb.watch")
}

fn is_instagram_url(raw_url: &str) -> bool {
    raw_url.to_lowercase().contains("instagram.com")
}

fn is_dash_url(url: &str) -> bool {
    let path = url.split('?').next().unwrap_or(url).to_lowercase();
    path.ends_with(".mpd")
}

fn has_selected_cookies(cookies_from_browser: Option<&str>) -> bool {
    match cookies_from_browser.filter(|b| !b.is_empty()) {
        Some("file") => cookies_file_path().is_file(),
        Some(_) => true,
        None => false,
    }
}

fn format_fb_ig_error(raw_url: &str, err: String, has_cookies: bool) -> String {
    let lower = err.to_lowercase();
    if is_instagram_url(raw_url) {
        if lower.contains("accounts/login")
            || lower.contains("login required")
            || lower.contains("empty media response")
            || lower.contains("unsupported url")
        {
            if !has_cookies {
                return "Instagram requires logged-in cookies. Import a cookies.txt containing .instagram.com cookies in Settings, then select 'Saved cookies.txt' (or your browser). Note: active Instagram Live streams are not supported by yt-dlp.".to_string();
            }
            return "Instagram rejected this URL or redirected to login. Make sure your cookies.txt includes valid .instagram.com cookies (not only Facebook cookies). Note: active Instagram Live streams are not supported by yt-dlp.".to_string();
        }
    } else if is_facebook_url(raw_url) {
        if lower.contains("cannot parse data") || lower.contains("login") || lower.contains("not available") {
            if !has_cookies {
                return "Facebook requires cookies for this video/live stream. Import a Netscape cookies.txt in Settings and select 'Saved cookies.txt' (and update yt-dlp in Settings → Dependencies).".to_string();
            }
            return format!("{err}\nTip: Update yt-dlp in Settings → Dependencies and make sure your .facebook.com cookies are fresh.");
        }
    }
    err
}

fn parse_iso_duration_secs(raw: &str) -> Option<f64> {
    let re = Regex::new(r"^PT(?:(\d+(?:\.\d+)?)H)?(?:(\d+(?:\.\d+)?)M)?(?:(\d+(?:\.\d+)?)S)?$").ok()?;
    let caps = re.captures(raw.trim())?;
    let h: f64 = caps.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0.0);
    let m: f64 = caps.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0.0);
    let s: f64 = caps.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0.0);
    Some(h * 3600.0 + m * 60.0 + s)
}

async fn fb_seg_exists(client: &Client, url: &str) -> bool {
    fb_seg_request(client.head(url)).await
        || fb_seg_request(client.get(url).header(reqwest::header::RANGE, "bytes=0-0")).await
}

async fn fb_seg_request(req: reqwest::RequestBuilder) -> bool {
    match req
        .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
        .header(reqwest::header::ORIGIN, "https://www.facebook.com")
        .header(reqwest::header::REFERER, "https://www.facebook.com/")
        .timeout(Duration::from_secs(4))
        .send()
        .await
    {
        Ok(r) => r.status().is_success(),
        Err(_) => false,
    }
}

async fn inspect_dash_live_status(mpd_url: &str) -> Option<(bool, bool)> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(6))
        .build()
        .ok()?;
    let mut req = client.get(mpd_url).header(reqwest::header::USER_AGENT, "Mozilla/5.0");
    if mpd_url.to_lowercase().contains("fbcdn.net") || mpd_url.to_lowercase().contains("facebook.com") {
        req = req
            .header(reqwest::header::ORIGIN, "https://www.facebook.com")
            .header(reqwest::header::REFERER, "https://www.facebook.com/");
    }
    let resp = req.send().await.ok()?;
    let xml = resp.text().await.ok()?;
    let head = &xml[..xml.len().min(2048)];
    let is_dynamic = head.contains(r#"type="dynamic""#);
    if !is_dynamic {
        return Some((false, true));
    }
    // Facebook/Meta Live MPDs hide past segments behind timeShiftBufferDepth="PT20S".
    // Only claim Full DVR when the CDN actually serves a segment >2 minutes in the past!
    if xml.contains("FBStartPts=") && xml.contains("FBAverageDuration=") {
        if let (Ok(base), Ok(media_re), Ok(dur_re), Ok(s_re)) = (
            Url::parse(mpd_url),
            Regex::new(r#"\bmedia="([^"]*\$Time\$[^"]*)""#),
            Regex::new(r#"FBAverageDuration="(\d+)""#),
            Regex::new(r#"<S\s+t="(\d+)"\s+d="(\d+)""#),
        ) {
            if let (Some(mm), Some(md), Some(ms)) = (
                media_re.captures(&xml),
                dur_re.captures(&xml),
                s_re.captures(&xml),
            ) {
                if let (Ok(avg_d), Ok(first_t)) = (md[1].parse::<u64>(), ms[1].parse::<u64>()) {
                    let back_steps = 60u64; // ~2 min back
                    let start_pts = Regex::new(r#"FBStartPts="(\d+)""#)
                        .ok()
                        .and_then(|re| re.captures(&xml).and_then(|c| c[1].parse::<u64>().ok()))
                        .unwrap_or(0);
                    let available = if avg_d > 0 { first_t.saturating_sub(start_pts) / avg_d } else { 0 };
                    let back_steps = back_steps.min(available);
                    if back_steps > 0 {
                        let probe_t = first_t - back_steps * avg_d;
                        let raw = mm[1].replace("&amp;", "&").replace("$Time$", "__LSD_T__");
                        if let Ok(u) = base.join(&raw) {
                            let probe_url = u.to_string().replace("__LSD_T__", &probe_t.to_string());
                            return Some((true, fb_seg_exists(&client, &probe_url).await));
                        }
                    }
                }
            }
        }
    }
    let ts_re = Regex::new(r#"timeShiftBufferDepth="([^"]+)""#).ok()?;
    let dvr_secs = ts_re
        .captures(head)
        .and_then(|c| parse_iso_duration_secs(&c[1]))
        .unwrap_or(0.0);
    Some((true, dvr_secs > 120.0))
}

pub async fn probe_stream(raw_url: &str, cookies_from_browser: Option<&str>) -> Result<ProbeResult, String> {
    let (effective_url, used_kick_vod) = resolve_dvr_url(raw_url, cookies_from_browser).await;
    let mut args = vec![
        "-J".to_string(),
        "--no-warnings".to_string(),
        "--no-playlist".to_string(),
    ];
    append_cookie_args(&mut args, cookies_from_browser);
    args.push(effective_url);

    let has_cookies = has_selected_cookies(cookies_from_browser);
    let info = run_yt_dlp_json(&args)
        .await
        .map_err(|e| format_fb_ig_error(raw_url, e, has_cookies))?;
    let title = info
        .get("title")
        .or_else(|| info.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or(raw_url)
        .to_string();
    // A Kick ongoing-VOD URL reports is_live=false, but the stream is still being recorded.
    let mut is_live = used_kick_vod || info.get("is_live").and_then(|v| v.as_bool()).unwrap_or(false);
    let duration = info.get("duration").and_then(|v| v.as_f64());

    // Facebook live MPD streams often return is_live=null and duration=null from yt-dlp.
    if !is_live && is_facebook_url(raw_url) {
        if let Some((u, is_hls)) = pick_playable_stream(&info) {
            if !is_hls && is_dash_url(&u) {
                if let Some((dash_live, _)) = inspect_dash_live_status(&u).await {
                    is_live = dash_live;
                }
            }
        }
    }

    Ok(ProbeResult {
        title,
        is_live,
        duration,
        platform: detect_platform(raw_url),
    })
}

pub fn pick_playable_stream(info: &Value) -> Option<(String, bool)> {
    let formats = info.get("formats").and_then(|v| v.as_array());
    if let Some(fmts) = formats {
        let hls: Vec<&Value> = fmts
            .iter()
            .filter(|f| {
                let url = f.get("url").and_then(|v| v.as_str()).unwrap_or("");
                let proto = f.get("protocol").and_then(|v| v.as_str()).unwrap_or("");
                !url.is_empty()
                    && (proto == "m3u8" || proto == "m3u8_native" || url.contains(".m3u8"))
            })
            .collect();

        let hls_av: Vec<&Value> = hls
            .iter()
            .copied()
            .filter(|f| {
                let vc = f.get("vcodec").and_then(|v| v.as_str()).unwrap_or("none");
                let ac = f.get("acodec").and_then(|v| v.as_str()).unwrap_or("none");
                vc != "none" && ac != "none"
            })
            .collect();

        let pool = if hls_av.is_empty() { &hls } else { &hls_av };
        if let Some(best) = pool.iter().max_by(|a, b| {
            let rank = |f: &&Value| -> (i64, i64, i64, i64) {
                let h = f.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
                let vc = f.get("vcodec").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                let is_h264 = if vc.is_empty() || vc.starts_with("avc") { 1 } else { 0 };
                let cap_ok = if h <= 1080 { 1 } else { 0 };
                let h_score = if h <= 1080 { h } else { -h };
                let tbr = f.get("tbr").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
                (cap_ok, is_h264, h_score, tbr)
            };
            rank(a).cmp(&rank(b))
        }) {
            if let Some(u) = best.get("url").and_then(|v| v.as_str()) {
                return Some((u.to_string(), true));
            }
        }

        let direct: Vec<&Value> = fmts
            .iter()
            .filter(|f| {
                let url = f.get("url").and_then(|v| v.as_str()).unwrap_or("");
                let ext = f.get("ext").and_then(|v| v.as_str()).unwrap_or("");
                let vc = f.get("vcodec").and_then(|v| v.as_str()).unwrap_or("none");
                let ac = f.get("acodec").and_then(|v| v.as_str()).unwrap_or("none");
                !url.is_empty() && ext == "mp4" && vc != "none" && ac != "none"
            })
            .collect();

        if let Some(best) = direct.iter().max_by_key(|f| {
            (
                f.get("height").and_then(|v| v.as_i64()).unwrap_or(0),
                f.get("tbr").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64,
            )
        }) {
            if let Some(u) = best.get("url").and_then(|v| v.as_str()) {
                return Some((u.to_string(), false));
            }
        }

        // MPEG-DASH fallback (e.g. Facebook Live returns ext=mpd without HLS/MP4).
        let dash: Vec<&Value> = fmts
            .iter()
            .filter(|f| {
                let url = f.get("url").and_then(|v| v.as_str()).unwrap_or("");
                let ext = f.get("ext").and_then(|v| v.as_str()).unwrap_or("");
                !url.is_empty() && (ext == "mpd" || is_dash_url(url))
            })
            .collect();
        if let Some(best) = dash.iter().max_by_key(|f| {
            let h = f.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
            let fid = f.get("format_id").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let hd_bonus = if fid.contains("hd") { 1 } else { 0 };
            (hd_bonus, h)
        }) {
            if let Some(u) = best.get("url").and_then(|v| v.as_str()) {
                return Some((u.to_string(), false));
            }
        }
    }

    if let Some(u) = info.get("url").and_then(|v| v.as_str()) {
        if !u.is_empty() {
            return Some((u.to_string(), u.contains(".m3u8")));
        }
    }
    None
}

pub async fn extract_browser_stream(
    raw_url: &str,
    cookies_from_browser: Option<&str>,
    proxy_port: u16,
) -> Result<BrowserStreamResult, String> {
    let (effective_url, used_kick_vod) = resolve_dvr_url(raw_url, cookies_from_browser).await;
    let is_kick_vod = used_kick_vod || is_kick_vod_url(&effective_url);
    let has_cookies = has_selected_cookies(cookies_from_browser);

    let mut base_args = vec![
        "-J".to_string(),
        "--no-warnings".to_string(),
        "--no-playlist".to_string(),
    ];
    append_cookie_args(&mut base_args, cookies_from_browser);

    let mut used_live_from_start = false;
    let info = if is_kick_vod {
        let mut args = base_args.clone();
        args.push("--no-live-from-start".to_string());
        args.push(effective_url.clone());
        run_yt_dlp_json(&args).await?
    } else if is_facebook_url(raw_url) || is_instagram_url(raw_url) {
        let mut args = base_args.clone();
        args.push("--no-live-from-start".to_string());
        args.push(effective_url.clone());
        run_yt_dlp_json(&args)
            .await
            .map_err(|e| format_fb_ig_error(raw_url, e, has_cookies))?
    } else {
        let mut args = base_args.clone();
        args.push("--live-from-start".to_string());
        args.push(effective_url.clone());
        match run_yt_dlp_json(&args).await {
            Ok(v) => {
                used_live_from_start = true;
                v
            }
            Err(_) => {
                let mut fb = base_args;
                fb.push("--no-live-from-start".to_string());
                fb.push(raw_url.to_string());
                run_yt_dlp_json(&fb).await?
            }
        }
    };

    let (stream_url, is_hls) = pick_playable_stream(&info)
        .ok_or_else(|| "No browser-playable stream URL found for this link.".to_string())?;
    let is_dash = !is_hls && is_dash_url(&stream_url);

    let mut is_live = info.get("is_live").and_then(|v| v.as_bool()).unwrap_or(false);
    let is_kick_ch = is_kick_channel_url(raw_url).is_some();
    let mut has_dvr = (!is_live) || is_kick_vod || (used_live_from_start && !is_kick_ch);

    if is_dash && (is_facebook_url(raw_url) || is_instagram_url(raw_url)) {
        if let Some((dash_live, dash_has_dvr)) = inspect_dash_live_status(&stream_url).await {
            is_live = dash_live;
            has_dvr = if is_live { dash_has_dvr } else { true };
        }
    }

    let proxy_url = if is_hls {
        let enc: String = url::form_urlencoded::byte_serialize(stream_url.as_bytes()).collect();
        let live_flag = if used_kick_vod { "&live=1" } else { "" };
        format!("http://127.0.0.1:{proxy_port}/proxy?url={enc}{live_flag}")
    } else if is_dash {
        let enc: String = url::form_urlencoded::byte_serialize(stream_url.as_bytes()).collect();
        format!("http://127.0.0.1:{proxy_port}/mpd_proxy?url={enc}")
    } else {
        stream_url.clone()
    };

    Ok(BrowserStreamResult {
        stream_url,
        proxy_url,
        is_hls,
        is_dash,
        has_dvr,
        effective_url,
    })
}

pub fn parse_ffmpeg_progress_kv(kv: &HashMap<String, String>, expected_duration: f64) -> (f64, String) {
    let raw_us = kv
        .get("out_time_us")
        .or_else(|| kv.get("out_time_ms"))
        .map(|s| s.trim())
        .unwrap_or("0");
    let out_us = raw_us.parse::<i64>().unwrap_or(0).max(0);
    let out_sec = out_us as f64 / 1_000_000.0;

    let total_size = kv
        .get("total_size")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let speed = kv.get("speed").map(|s| s.trim()).unwrap_or("");

    let pct = if expected_duration > 0.0 {
        ((out_sec / expected_duration) * 100.0).clamp(0.0, 99.5)
    } else {
        0.0
    };

    let mut parts = vec![format!(
        "{} / {}",
        format_timestamp(out_sec),
        format_timestamp(expected_duration)
    )];
    if total_size > 0 {
        parts.push(fmt_bytes(total_size));
    }
    if !speed.is_empty() && speed != "N/A" {
        parts.push(speed.to_string());
    }
    ((pct * 10.0).round() / 10.0, parts.join(" • "))
}

async fn run_ytdlp_ffmpeg_sections<F>(
    url: &str,
    start_sec: f64,
    end_sec: f64,
    output_template: &str,
    quality: &str,
    live_from_start: bool,
    accurate: bool,
    cookies_from_browser: Option<&str>,
    on_progress: &F,
) -> Result<(), String>
where
    F: Fn(ClipProgress) + Send + Sync + 'static,
{
    let ytdlp = require_yt_dlp()?;
    let _ = require_ffmpeg_pair()?;
    let expected_dur = (end_sec - start_sec).max(1.0);

    let prog_dir = std::env::temp_dir().join(format!("lsd_prog_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&prog_dir).map_err(|e| format!("Temp dir error: {e}"))?;
    let prog_file = prog_dir.join("ffmpeg_progress.txt");

    let mut args = vec![
        "--no-playlist".to_string(),
        "--newline".to_string(),
        "-f".to_string(),
        build_format_selector(quality)?,
        "-o".to_string(),
        output_template.to_string(),
        "--download-sections".to_string(),
        format!("*{:.3}-{:.3}", start_sec, end_sec),
        "--downloader-args".to_string(),
        format!("ffmpeg_o:-nostats -progress {}", prog_file.to_string_lossy()),
        "--concurrent-fragments".to_string(),
        "4".to_string(),
    ];
    if quality.to_lowercase() != "audio" {
        args.push("--merge-output-format".to_string());
        args.push("mp4".to_string());
    }
    if live_from_start {
        args.push("--live-from-start".to_string());
    } else {
        args.push("--no-live-from-start".to_string());
    }
    if accurate {
        args.push("--force-keyframes-at-cuts".to_string());
    }
    append_cookie_args(&mut args, cookies_from_browser);
    args.push(url.to_string());

    let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_clone = stop_flag.clone();
    let pf_clone = prog_file.clone();

    let mut cmd = Command::new(&ytdlp);
    cmd.env("PATH", augmented_path_env())
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed launching yt-dlp: {e}"))?;

    let stderr = child.stderr.take();
    let stdout = child.stdout.take();

    let stderr_handle = tokio::spawn(async move {
        let mut collected = String::new();
        if let Some(err_stream) = stderr {
            let mut reader = BufReader::new(err_stream).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if !collected.is_empty() {
                    collected.push('\n');
                }
                collected.push_str(&line);
            }
        }
        collected
    });

    if let Some(out_stream) = stdout {
        tokio::spawn(async move {
            let mut reader = BufReader::new(out_stream).lines();
            while let Ok(Some(_)) = reader.next_line().await {}
        });
    }

    // Poll FFmpeg progress file smoothly
    let mut kv: HashMap<String, String> = HashMap::new();
    let mut last_pos: usize = 0;

    loop {
        if pf_clone.is_file() {
            if let Ok(content) = fs::read_to_string(&pf_clone) {
                if content.len() > last_pos {
                    let slice = &content[last_pos..];
                    last_pos = content.len();
                    for line in slice.lines() {
                        if let Some((k, v)) = line.split_once('=') {
                            let key = k.trim().to_string();
                            let val = v.trim().to_string();
                            let is_prog = key == "progress";
                            let is_end = val == "end";
                            kv.insert(key, val);
                            if is_prog {
                                let (pct, detail) = parse_ffmpeg_progress_kv(&kv, expected_dur);
                                on_progress(ClipProgress {
                                    stage: "downloading".to_string(),
                                    percent: if is_end { 99.5 } else { pct },
                                    detail,
                                });
                            }
                        }
                    }
                }
            }
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                stop_clone.store(true, Ordering::Relaxed);
                let err_text = stderr_handle.await.unwrap_or_default();
                let _ = fs::remove_dir_all(&prog_dir);
                if !status.success() {
                    return Err(if err_text.trim().is_empty() {
                        format!("yt-dlp exited with status {status}")
                    } else {
                        err_text.trim().to_string()
                    });
                }
                return Ok(());
            }
            Ok(None) => tokio::time::sleep(Duration::from_millis(300)).await,
            Err(e) => {
                let _ = fs::remove_dir_all(&prog_dir);
                return Err(format!("Process wait error: {e}"));
            }
        }
    }
}

async fn probe_media_start_time(filepath: &Path) -> Result<f64, String> {
    let (_, ffprobe) = require_ffmpeg_pair()?;
    let mut cmd = Command::new(&ffprobe);
    cmd.args([
        "-v",
        "error",
        "-show_entries",
        "format=start_time",
        "-of",
        "json",
    ])
    .arg(filepath)
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let out = cmd.output().await.map_err(|e| format!("ffprobe error: {e}"))?;
    let val: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    let st = val
        .get("format")
        .and_then(|f| f.get("start_time"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    Ok(st)
}

async fn merge_and_trim_ffmpeg<F>(
    inputs: &[PathBuf],
    output_path: &Path,
    ss_offset: f64,
    duration_sec: f64,
    accurate: bool,
    audio_only: bool,
    on_progress: &F,
) -> Result<(), String>
where
    F: Fn(ClipProgress),
{
    let (ffmpeg, _) = require_ffmpeg_pair()?;
    let mut args: Vec<String> = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "warning".to_string(),
        "-nostats".to_string(),
        "-progress".to_string(),
        "pipe:1".to_string(),
    ];

    for inp in inputs {
        if ss_offset > 0.0 {
            args.push("-ss".to_string());
            args.push(format!("{ss_offset:.3}"));
        }
        args.push("-i".to_string());
        args.push(inp.to_string_lossy().to_string());
    }

    if inputs.len() == 2 {
        args.extend(["-map".into(), "0:v:0".into(), "-map".into(), "1:a:0".into()]);
    }
    args.extend(["-t".into(), format!("{duration_sec:.3}")]);

    if accurate {
        if audio_only {
            args.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()]);
        } else {
            args.extend([
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "veryfast".into(),
                "-crf".into(),
                "18".into(),
                "-c:a".into(),
                "aac".into(),
            ]);
        }
    } else {
        args.extend(["-c".into(), "copy".into()]);
    }
    args.push(output_path.to_string_lossy().to_string());

    let mut cmd = Command::new(&ffmpeg);
    cmd.args(&args).stdout(Stdio::piped()).stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let mut child = cmd.spawn().map_err(|e| format!("Failed starting ffmpeg: {e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let err_task = tokio::spawn(async move {
        let mut s = String::new();
        if let Some(se) = stderr {
            let mut r = BufReader::new(se).lines();
            while let Ok(Some(l)) = r.next_line().await {
                s.push_str(&l);
                s.push('\n');
            }
        }
        s
    });

    if let Some(so) = stdout {
        let mut reader = BufReader::new(so).lines();
        let mut kv: HashMap<String, String> = HashMap::new();
        while let Ok(Some(line)) = reader.next_line().await {
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim().to_string();
                let val = v.trim().to_string();
                let is_prog = key == "progress";
                let is_end = val == "end";
                kv.insert(key, val);
                if is_prog {
                    let (raw_pct, detail) = parse_ffmpeg_progress_kv(&kv, duration_sec);
                    let scaled = if is_end { 100.0 } else { 85.0 + (raw_pct / 100.0) * 15.0 };
                    on_progress(ClipProgress {
                        stage: "trimming".to_string(),
                        percent: (scaled * 10.0).round() / 10.0,
                        detail: format!("Trimming clip • {detail}"),
                    });
                }
            }
        }
    }

    let status = child.wait().await.map_err(|e| format!("ffmpeg wait error: {e}"))?;
    let err_str = err_task.await.unwrap_or_default();
    if !status.success() {
        return Err(format!("ffmpeg trim failed: {}", err_str.trim()));
    }
    Ok(())
}

async fn download_live_dash_generator_slice<F>(
    dvr_info: &Value,
    start_sec: f64,
    end_sec: f64,
    final_output: &Path,
    accurate: bool,
    audio_only: bool,
    on_progress: &F,
) -> Result<(), String>
where
    F: Fn(ClipProgress) + Send + Sync + 'static,
{
    let req_formats: Vec<&Value> = dvr_info
        .get("requested_formats")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().collect())
        .unwrap_or_else(|| vec![dvr_info]);

    let tmp_dir = std::env::temp_dir().join(format!("lsd_dash_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("Temp dir error: {e}"))?;

    let client = Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let mut stream_specs: Vec<(String, f64, i64, i64, PathBuf)> = Vec::new();
    for (idx, fmt) in req_formats.iter().enumerate() {
        let base_url = fmt
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Missing stream fragment URL".to_string())?
            .to_string();
        let target_dur = fmt
            .get("target_duration")
            .and_then(|v| v.as_f64())
            .unwrap_or(2.0)
            .max(0.5);
        let start_sq = ((start_sec / target_dur).floor() as i64 - 2).max(0);
        let end_sq = (end_sec / target_dur).floor() as i64 + 2;
        let ext = fmt.get("ext").and_then(|v| v.as_str()).unwrap_or("mp4");
        let part_path = tmp_dir.join(format!("stream_{idx}.{ext}"));
        stream_specs.push((base_url, target_dur, start_sq, end_sq, part_path));
    }

    let total_frags: u64 = stream_specs
        .iter()
        .map(|(_, _, s, e, _)| (*e - *s + 1).max(1) as u64)
        .sum();
    let done_frags = Arc::new(AtomicU64::new(0));
    let total_bytes = Arc::new(AtomicU64::new(0));
    let started_at = Instant::now();
    let cb_lock = Arc::new(Mutex::new(()));

    let mut stream_handles = Vec::new();
    for (base_url, _td, start_sq, end_sq, part_path) in &stream_specs {
        let client_c = client.clone();
        let base_c = base_url.clone();
        let path_c = part_path.clone();
        let s_sq = *start_sq;
        let e_sq = *end_sq;
        let done_c = done_frags.clone();
        let bytes_c = total_bytes.clone();
        let lock_c = cb_lock.clone();

        // Download fragments concurrently (4 at a time), write sequentially in order
        let sqs: Vec<i64> = (s_sq..=e_sq).collect();
        let mut results = stream::iter(sqs.into_iter().map(move |sq| {
            let cl = client_c.clone();
            let mut u = Url::parse(&base_c).expect("valid base url");
            u.query_pairs_mut().append_pair("sq", &sq.to_string());
            let url_str = u.to_string();
            async move {
                let mut last_err = String::new();
                for attempt in 0..3 {
                    match cl.get(&url_str).send().await {
                        Ok(resp) if resp.status().is_success() => {
                            if let Ok(b) = resp.bytes().await {
                                return Ok::<Vec<u8>, String>(b.to_vec());
                            }
                        }
                        Ok(resp) => last_err = format!("HTTP {} on sq={sq}", resp.status()),
                        Err(e) => last_err = format!("Fetch sq={sq} failed: {e}"),
                    }
                    tokio::time::sleep(Duration::from_millis(400 * (attempt + 1))).await;
                }
                Err(last_err)
            }
        }))
        .buffered(4);

        let mut file = tokio::fs::File::create(&path_c)
            .await
            .map_err(|e| format!("Failed creating temp stream file: {e}"))?;

        while let Some(res) = results.next().await {
            let chunk = res?;
            file.write_all(&chunk)
                .await
                .map_err(|e| format!("Write temp stream error: {e}"))?;
            let df = done_c.fetch_add(1, Ordering::Relaxed) + 1;
            let tb = bytes_c.fetch_add(chunk.len() as u64, Ordering::Relaxed) + chunk.len() as u64;
            let elapsed = started_at.elapsed().as_secs_f64().max(0.1);
            let speed = (tb as f64 / elapsed) as u64;
            let pct = ((df as f64 / total_frags as f64) * 85.0).min(85.0);
            let _g = lock_c.lock();
            on_progress(ClipProgress {
                stage: "downloading".to_string(),
                percent: (pct * 10.0).round() / 10.0,
                detail: format!(
                    "{} • frag {df}/{total_frags} • {}/s",
                    fmt_bytes(tb),
                    fmt_bytes(speed)
                ),
            });
        }
        file.flush().await.ok();
        stream_handles.push(path_c);
    }

    on_progress(ClipProgress {
        stage: "merging".to_string(),
        percent: 85.0,
        detail: "Aligning & trimming exact timestamps...".to_string(),
    });

    let (_, target_dur, start_sq, _, _) = &stream_specs[0];
    let approx_seg_start = (*start_sq as f64) * target_dur;
    let file_start = probe_media_start_time(&stream_handles[0]).await.unwrap_or(0.0);
    let offset_from_slice = (start_sec - approx_seg_start).max(0.0);
    let trim_ss = if file_start > 30.0 && (file_start - approx_seg_start).abs() < 60.0 {
        file_start + offset_from_slice
    } else {
        offset_from_slice
    };

    let out_ext = if audio_only { "m4a" } else { "mp4" };
    let final_path = final_output.with_extension(out_ext);
    let trim_res = merge_and_trim_ffmpeg(
        &stream_handles,
        &final_path,
        trim_ss,
        end_sec - start_sec,
        accurate,
        audio_only,
        on_progress,
    )
    .await;

    let _ = fs::remove_dir_all(&tmp_dir);
    trim_res
}

async fn download_fb_dash_dvr_slice<F>(
    raw_url: &str,
    mpd_url: &str,
    start_sec: f64,
    end_sec: f64,
    final_output: &Path,
    quality: &str,
    accurate: bool,
    on_progress: &F,
) -> Result<(), String>
where
    F: Fn(ClipProgress) + Send + Sync,
{
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let mut req = client.get(mpd_url).header(reqwest::header::USER_AGENT, "Mozilla/5.0");
    if is_facebook_url(raw_url) || mpd_url.to_lowercase().contains("fbcdn.net") {
        req = req
            .header(reqwest::header::ORIGIN, "https://www.facebook.com")
            .header(reqwest::header::REFERER, "https://www.facebook.com/");
    }
    let xml = req
        .send()
        .await
        .map_err(|e| format!("MPD fetch failed: {e}"))?
        .text()
        .await
        .map_err(|e| format!("MPD read failed: {e}"))?;

    let base_url = Url::parse(mpd_url).map_err(|e| format!("Invalid MPD URL: {e}"))?;
    let rep_re = Regex::new(r"(?s)<Representation\b([^>]*)>(.*?)</Representation>")
        .expect("valid regex");
    let attr_val = |hay: &str, key: &str| -> Option<String> {
        let pat = format!(r#"\b{key}="([^"]+)""#);
        let re = Regex::new(&pat).ok()?;
        Some(
            re.captures(hay)?[1]
                .replace("&amp;", "&")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\""),
        )
    };

    #[derive(Clone)]
    struct FbRep {
        height: i64,
        bandwidth: i64,
        timescale: f64,
        init_url: String,
        media_tpl: String,
        start_pts: u64,
        avg_d: u64,
        last_t: u64,
    }

    let mut videos: Vec<FbRep> = Vec::new();
    let mut audios: Vec<FbRep> = Vec::new();
    let s_re = Regex::new(r#"<S\s+t="(\d+)"\s+d="(\d+)""#).expect("valid regex");

    for caps in rep_re.captures_iter(&xml) {
        let attrs = &caps[1];
        let body = &caps[2];
        let mime = attr_val(attrs, "mimeType").unwrap_or_default();
        let is_video = mime.starts_with("video/");
        let is_audio = mime.starts_with("audio/");
        if !is_video && !is_audio {
            continue;
        }
        let (Some(init_raw), Some(media_raw), Some(sp), Some(ad)) = (
            attr_val(body, "initialization"),
            attr_val(body, "media"),
            attr_val(body, "FBStartPts").and_then(|s| s.parse::<u64>().ok()),
            attr_val(body, "FBAverageDuration").and_then(|s| s.parse::<u64>().ok()),
        ) else {
            continue;
        };
        let ts = attr_val(body, "timescale")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(1000.0);
        let last_t = s_re
            .captures_iter(body)
            .last()
            .and_then(|c| c[1].parse::<u64>().ok())
            .unwrap_or(sp);
        let init_url = base_url
            .join(&init_raw)
            .map(|u| u.to_string())
            .unwrap_or(init_raw);
        // Protect $Time$ while resolving relative path
        let media_prot = media_raw.replace("$Time$", "__LSD_TIME__");
        let media_tpl = base_url
            .join(&media_prot)
            .map(|u| u.to_string())
            .unwrap_or(media_prot)
            .replace("__LSD_TIME__", "$Time$");
        let rep = FbRep {
            height: attr_val(attrs, "height")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0),
            bandwidth: attr_val(attrs, "bandwidth")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0),
            timescale: ts.max(1.0),
            init_url,
            media_tpl,
            start_pts: sp,
            avg_d: ad.max(1),
            last_t,
        };
        if is_video {
            videos.push(rep);
        } else {
            audios.push(rep);
        }
    }

    let audio_only = quality.trim().eq_ignore_ascii_case("audio");
    let mut selected: Vec<(FbRep, &'static str)> = Vec::new();
    if !audio_only {
        let cap: Option<i64> = match quality.trim().to_lowercase().as_str() {
            "best" | "" => None,
            q => q.trim_end_matches('p').parse::<i64>().ok(),
        };
        let picked = videos
            .iter()
            .filter(|r| match cap {
                Some(c) => r.height <= c,
                None => true,
            })
            .max_by_key(|r| (r.height, r.bandwidth))
            .or_else(|| videos.iter().max_by_key(|r| (r.height, r.bandwidth)))
            .cloned()
            .ok_or_else(|| "No Facebook DASH video track found.".to_string())?;
        selected.push((picked, "m4v"));
    }
    if let Some(a) = audios.iter().max_by_key(|r| r.bandwidth).cloned() {
        selected.push((a, "m4a"));
    }
    if selected.is_empty() {
        return Err("No Facebook DASH audio/video tracks found.".to_string());
    }

    // Build exact segment timestamp ranges per track
    let mut tracks: Vec<(FbRep, Vec<u64>, PathBuf)> = Vec::new();
    let tmp_dir = std::env::temp_dir().join(format!("lsd_fbdash_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("Temp dir error: {e}"))?;

    let mut total_frags: usize = 0;
    for (idx, (rep, ext)) in selected.into_iter().enumerate() {
        let start_pts = rep.start_pts as f64;
        let avg_d = rep.avg_d as f64;
        let last_t = rep.last_t;
        // Align strictly backward from last_t so timestamps match real live-edge phase
        let max_steps = last_t.saturating_sub(rep.start_pts) / rep.avg_d;
        let aligned_start = last_t - max_steps * rep.avg_d;
        let req_start_t = ((start_sec - 2.0).max(0.0) * rep.timescale).max(aligned_start as f64);
        let req_end_t = (end_sec + 4.0) * rep.timescale;
        let first_idx = ((req_start_t - aligned_start as f64) / avg_d).floor().max(0.0) as u64;
        let last_idx = (((req_end_t - aligned_start as f64) / avg_d).ceil().max(0.0) as u64).min(max_steps);
        let mut ts_list = Vec::new();
        let mut i = first_idx;
        while i <= last_idx {
            ts_list.push(aligned_start + i * rep.avg_d);
            i += 1;
        }
        if ts_list.is_empty() || start_pts > last_t as f64 {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err("Requested timestamps are outside the available Facebook Live range.".to_string());
        }
        total_frags += ts_list.len() + 1;
        let out_path = tmp_dir.join(format!("track_{idx}.{ext}"));
        tracks.push((rep, ts_list, out_path));
    }

    let done = Arc::new(AtomicU64::new(0));
    let bytes_total = Arc::new(AtomicU64::new(0));
    let started_at = Instant::now();
    let progress_lock = Arc::new(Mutex::new(()));
    let mut stream_paths: Vec<PathBuf> = Vec::new();

    for (rep, ts_list, out_path) in &tracks {
        let mut urls = Vec::with_capacity(ts_list.len() + 1);
        urls.push(rep.init_url.clone());
        for t in ts_list {
            urls.push(rep.media_tpl.replace("$Time$", &t.to_string()));
        }
        let client_c = client.clone();
        let chunks = stream::iter(urls.into_iter().enumerate())
            .map(|(i, u)| {
                let c = client_c.clone();
                async move {
                    let mut last_err = String::new();
                    for attempt in 0..4u32 {
                        let res = c
                            .get(&u)
                            .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
                            .header(reqwest::header::ORIGIN, "https://www.facebook.com")
                            .header(reqwest::header::REFERER, "https://www.facebook.com/")
                            .send()
                            .await;
                        match res {
                            Ok(r) if r.status().is_success() => match r.bytes().await {
                                Ok(b) => return Ok((i, b.to_vec())),
                                Err(e) => last_err = e.to_string(),
                            },
                            Ok(r) => last_err = format!("HTTP {}", r.status()),
                            Err(e) => last_err = e.to_string(),
                        }
                        if attempt < 3 {
                            tokio::time::sleep(std::time::Duration::from_millis(350 * (attempt as u64 + 1))).await;
                        }
                    }
                    Err(format!("Segment {i} failed: {last_err}"))
                }
            })
            .buffered(8)
            .collect::<Vec<_>>()
            .await;

        let mut file = tokio::fs::File::create(out_path)
            .await
            .map_err(|e| format!("Create temp stream error: {e}"))?;
        let total_in_track = chunks.len();
        let mut ok_media_count = 0usize;
        let mut missing_count = 0usize;
        for (idx_pos, res) in chunks.into_iter().enumerate() {
            let data = match res {
                Ok((_, v)) => {
                    if idx_pos > 0 {
                        ok_media_count += 1;
                    }
                    v
                }
                Err(e) => {
                    // Always fail if the init segment (index 0) fails
                    if idx_pos == 0 {
                        let _ = fs::remove_dir_all(&tmp_dir);
                        return Err(e);
                    }
                    missing_count += 1;
                    // Tolerate isolated 404 gaps on Facebook/Meta live CDN
                    continue;
                }
            };
            file.write_all(&data)
                .await
                .map_err(|e| format!("Write temp stream error: {e}"))?;
            let df = done.fetch_add(1, Ordering::Relaxed) + 1;
            let tb = bytes_total.fetch_add(data.len() as u64, Ordering::Relaxed) + data.len() as u64;
            let elapsed = started_at.elapsed().as_secs_f64().max(0.1);
            let speed = (tb as f64 / elapsed) as u64;
            let pct = ((df as f64 / total_frags.max(1) as f64) * 85.0).min(85.0);
            let _g = progress_lock.lock();
            on_progress(ClipProgress {
                stage: "downloading".to_string(),
                percent: (pct * 10.0).round() / 10.0,
                detail: format!(
                    "{} • seg {df}/{total_frags} • {}/s",
                    fmt_bytes(tb),
                    fmt_bytes(speed)
                ),
            });
        }
        if ok_media_count == 0 || (total_in_track > 4 && missing_count * 5 > total_in_track) {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err("Requested timestamps are not retained by Facebook's CDN for this live stream. Try a more recent timestamp or use 'Record 3 min From Now'.".to_string());
        }
        file.flush().await.ok();
        stream_paths.push(out_path.clone());
    }

    let first_t = tracks[0].1[0] as f64 / tracks[0].0.timescale;
    // ffmpeg -ss before -i is relative to the downloaded fMP4 slice start (0s), not the live PTS.
    let trim_ss = (start_sec - first_t).max(0.0);

    let out_ext = if audio_only { "m4a" } else { "mp4" };
    let final_path = with_media_ext(final_output, out_ext);
    let trim_res = merge_and_trim_ffmpeg(
        &stream_paths,
        &final_path,
        trim_ss,
        end_sec - start_sec,
        accurate,
        audio_only,
        on_progress,
    )
    .await;
    let _ = fs::remove_dir_all(&tmp_dir);
    trim_res
}

async fn download_full_then_trim<F>(
    url: &str,
    duration: Option<f64>,
    start_sec: f64,
    end_sec: f64,
    final_output: &Path,
    quality: &str,
    accurate: bool,
    cookies_from_browser: Option<&str>,
    on_progress: &F,
) -> Result<(), String>
where
    F: Fn(ClipProgress) + Send + Sync,
{
    if duration.is_some_and(|d| d > 0.0 && start_sec >= d) {
        return Err("Start time is past the end of this video.".to_string());
    }
    let ytdlp = require_yt_dlp()?;
    let _ = require_ffmpeg_pair()?;
    let audio_only = quality.trim().eq_ignore_ascii_case("audio");
    let tmp_dir = std::env::temp_dir().join(format!("lsd_full_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("Temp dir error: {e}"))?;

    let mut args = vec![
        "--no-playlist".to_string(),
        "--newline".to_string(),
        "--no-live-from-start".to_string(),
        "-f".to_string(),
        build_format_selector(quality)?,
        "-o".to_string(),
        tmp_dir.join("full.%(ext)s").to_string_lossy().to_string(),
        "--concurrent-fragments".to_string(),
        "4".to_string(),
    ];
    if !audio_only {
        args.push("--merge-output-format".to_string());
        args.push("mp4".to_string());
    }
    append_cookie_args(&mut args, cookies_from_browser);
    args.push(url.to_string());

    let mut cmd = Command::new(&ytdlp);
    cmd.env("PATH", augmented_path_env())
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("Failed launching yt-dlp: {e}"))?;

    let stderr = child.stderr.take();
    let err_task = tokio::spawn(async move {
        let mut s = String::new();
        if let Some(se) = stderr {
            let mut r = BufReader::new(se).lines();
            while let Ok(Some(l)) = r.next_line().await {
                s.push_str(&l);
                s.push('\n');
            }
        }
        s
    });

    if let Some(so) = child.stdout.take() {
        let pct_re = Regex::new(r"^\[download\]\s+(\d+(?:\.\d+)?)%").expect("valid regex");
        let mut reader = BufReader::new(so).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if let Some(p) = pct_re.captures(&line).and_then(|c| c[1].parse::<f64>().ok()) {
                on_progress(ClipProgress {
                    stage: "downloading".to_string(),
                    percent: (p * 0.85 * 10.0).round() / 10.0,
                    detail: format!("Downloading source, then cutting • {}", line.trim_start_matches("[download]").trim()),
                });
            }
        }
    }

    let status = child.wait().await.map_err(|e| format!("yt-dlp wait error: {e}"))?;
    let err_text = err_task.await.unwrap_or_default();
    // Largest finished file = merged output
    let source = fs::read_dir(&tmp_dir).ok().and_then(|rd| {
        rd.filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x != "part" && x != "ytdl"))
            .max_by_key(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(0))
    });
    let source = match source {
        Some(p) if status.success() => p,
        _ => {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(format!("Source download failed: {}", err_text.trim()));
        }
    };

    let final_path = with_media_ext(final_output, if audio_only { "m4a" } else { "mp4" });
    let res = merge_and_trim_ffmpeg(
        &[source],
        &final_path,
        start_sec,
        end_sec - start_sec,
        accurate,
        audio_only,
        on_progress,
    )
    .await;
    let _ = fs::remove_dir_all(&tmp_dir);
    res
}

fn selected_protocols(info: &Value) -> Vec<String> {
    let mut protos = Vec::new();
    let req = info
        .get("requested_formats")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_else(|| vec![info.clone()]);
    for f in req {
        if let Some(p) = f.get("protocol").and_then(|v| v.as_str()) {
            for part in p.split('+') {
                if !protos.iter().any(|x| x == part) {
                    protos.push(part.to_string());
                }
            }
        }
    }
    protos
}

pub async fn download_segment<F>(
    raw_url: &str,
    probe: &ProbeResult,
    start_sec: f64,
    end_sec: f64,
    output_dir: &Path,
    quality: &str,
    accurate: bool,
    cookies_from_browser: Option<&str>,
    from_now: bool,
    part_label: Option<&str>,
    on_progress: F,
) -> Result<(), String>
where
    F: Fn(ClipProgress) + Send + Sync + 'static,
{
    fs::create_dir_all(output_dir).map_err(|e| format!("Cannot create output dir: {e}"))?;
    let title = sanitize_filename(&probe.title, 80);
    let stamp = if from_now {
        format!("live_{}", format_filename_time(end_sec - start_sec))
    } else {
        format!(
            "{}_to_{}",
            format_filename_time(start_sec),
            format_filename_time(end_sec)
        )
    };
    let suffix = part_label.map(|p| format!("_{p}")).unwrap_or_default();
    let base_name = format!("{title}_{stamp}{suffix}");
    let out_template = output_dir
        .join(format!("{base_name}.%(ext)s"))
        .to_string_lossy()
        .to_string();

    if from_now {
        return run_ytdlp_ffmpeg_sections(
            raw_url,
            0.0,
            end_sec - start_sec,
            &out_template,
            quality,
            false,
            accurate,
            cookies_from_browser,
            &on_progress,
        )
        .await;
    }

    // Facebook/Instagram: yt-dlp --download-sections is unreliable here (it can save the
    // whole video), and the live flag from yt-dlp can be wrong. Decide from the MPD itself.
    if is_facebook_url(raw_url) || is_instagram_url(raw_url) {
        let mut fb_args = vec![
            "-J".to_string(),
            "--no-warnings".to_string(),
            "--no-playlist".to_string(),
            "--no-live-from-start".to_string(),
        ];
        append_cookie_args(&mut fb_args, cookies_from_browser);
        fb_args.push(raw_url.to_string());
        let has_cookies = has_selected_cookies(cookies_from_browser);
        let fb_info = run_yt_dlp_json(&fb_args)
            .await
            .map_err(|e| format_fb_ig_error(raw_url, e, has_cookies))?;
        let mut dash_live = None;
        if let Some((u, is_hls)) = pick_playable_stream(&fb_info) {
            if !is_hls && is_dash_url(&u) {
                if let Some((live, _)) = inspect_dash_live_status(&u).await {
                    dash_live = Some(live);
                    if live {
                        // The slice downloader reports a clear error if the CDN dropped the range.
                        return download_fb_dash_dvr_slice(
                            raw_url,
                            &u,
                            start_sec,
                            end_sec,
                            &output_dir.join(&base_name),
                            quality,
                            accurate,
                            &on_progress,
                        )
                        .await;
                    }
                }
            }
        }
        if dash_live == Some(false) || !probe.is_live {
            return download_full_then_trim(
                raw_url,
                probe.duration,
                start_sec,
                end_sec,
                &output_dir.join(&base_name),
                quality,
                accurate,
                cookies_from_browser,
                &on_progress,
            )
            .await;
        }
    }

    if !probe.is_live {
        return run_ytdlp_ffmpeg_sections(
            raw_url,
            start_sec,
            end_sec,
            &out_template,
            quality,
            false,
            accurate,
            cookies_from_browser,
            &on_progress,
        )
        .await;
    }

    on_progress(ClipProgress {
        stage: "probing".to_string(),
        percent: 0.0,
        detail: "Checking live DVR formats...".to_string(),
    });

    let (effective_url, used_kick_vod) = resolve_dvr_url(raw_url, cookies_from_browser).await;
    let is_kick_vod = used_kick_vod || is_kick_vod_url(&effective_url);
    if is_kick_channel_url(raw_url).is_some() && !used_kick_vod && start_sec > 30.0 {
        return Err(
            "This Kick live stream does not have an ongoing DVR/VOD recording enabled.\nOnly live-edge (~15s) is available — use From Now mode instead."
                .to_string(),
        );
    }

    let use_live_from_start = !is_kick_vod;
    let mut dvr_args = vec![
        "-J".to_string(),
        "--no-warnings".to_string(),
        "--no-playlist".to_string(),
        "-f".to_string(),
        build_format_selector(quality)?,
    ];
    if use_live_from_start {
        dvr_args.push("--live-from-start".to_string());
    } else {
        dvr_args.push("--no-live-from-start".to_string());
    }
    append_cookie_args(&mut dvr_args, cookies_from_browser);
    dvr_args.push(effective_url.clone());

    let dvr_info = run_yt_dlp_json(&dvr_args).await.map_err(|_| {
        "This active live stream does not expose DVR/rewind formats for past timestamps.\nUse From Now mode to record from the current moment, or wait until the stream ends."
            .to_string()
    })?;

    let protocols = selected_protocols(&dvr_info);
    if protocols.iter().any(|p| p == "http_dash_segments_generator") {
        let audio_only = quality.trim().eq_ignore_ascii_case("audio");
        return download_live_dash_generator_slice(
            &dvr_info,
            start_sec,
            end_sec,
            &output_dir.join(&base_name),
            accurate,
            audio_only,
            &on_progress,
        )
        .await;
    }

    run_ytdlp_ffmpeg_sections(
        &effective_url,
        start_sec,
        end_sec,
        &out_template,
        quality,
        use_live_from_start,
        accurate,
        cookies_from_browser,
        &on_progress,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_timestamp_formats() {
        assert_eq!(parse_timestamp("90").unwrap(), 90.0);
        assert_eq!(parse_timestamp("02:30").unwrap(), 150.0);
        assert_eq!(parse_timestamp("01:15:30").unwrap(), 4530.0);
        assert_eq!(parse_timestamp("3m").unwrap(), 180.0);
        assert_eq!(parse_timestamp("2m30s").unwrap(), 150.0);
        assert_eq!(parse_timestamp("1h2m3s").unwrap(), 3723.0);
        assert!(parse_timestamp("bad").is_err());
        assert!(parse_timestamp("").is_err());
    }

    #[test]
    fn test_split_into_chunks() {
        let chunks = split_into_chunks(60.0, 480.0, 180.0).unwrap();
        assert_eq!(chunks, vec![(60.0, 240.0), (240.0, 420.0), (420.0, 480.0)]);
    }

    #[test]
    fn test_kick_url_detection() {
        assert_eq!(
            is_kick_channel_url("https://kick.com/frozendreamer"),
            Some("frozendreamer".to_string())
        );
        assert_eq!(
            is_kick_channel_url("https://kick.com/xqc/videos/01a0251f-ef48-702d-9289-d66922da0e84"),
            None
        );
        assert!(is_kick_vod_url(
            "https://kick.com/frozendreamer/videos/01a258df-7bf8-7c79-9598-4104f6c3374d"
        ));
    }

    #[test]
    fn test_ffmpeg_progress_na_safe() {
        let mut kv = HashMap::new();
        kv.insert("out_time_us".into(), "N/A".into());
        kv.insert("total_size".into(), "N/A".into());
        kv.insert("speed".into(), "N/A".into());
        let (pct, _) = parse_ffmpeg_progress_kv(&kv, 120.0);
        assert_eq!(pct, 0.0);

        kv.insert("out_time_us".into(), "60000000".into());
        kv.insert("total_size".into(), "10485760".into());
        kv.insert("speed".into(), "2.5x".into());
        let (pct2, detail) = parse_ffmpeg_progress_kv(&kv, 120.0);
        assert_eq!(pct2, 50.0);
        assert!(detail.contains("10.0 MB"));
        assert!(detail.contains("2.5x"));
    }

    #[test]
    fn test_build_format_selector() {
        assert_eq!(build_format_selector("audio").unwrap(), "bestaudio/best");
        assert_eq!(build_format_selector("best").unwrap(), "bv*+ba/b");
        assert_eq!(
            build_format_selector("720").unwrap(),
            "bv*[height<=720]+ba/b[height<=720]/bv*+ba/b"
        );
    }
}
