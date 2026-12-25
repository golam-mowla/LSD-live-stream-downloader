use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_REPO: &str = "golam-mowla/LSD-live-stream-downloader";

#[derive(Debug, Clone, Serialize)]
pub struct DependencyStatus {
    pub id: String,
    pub name: String,
    pub description: String,
    pub installed: bool,
    pub managed: bool,
    pub version: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DependencyProgressEvent {
    pub id: String,
    pub status: String, // "downloading" | "extracting" | "done" | "error"
    pub percent: f64,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GitHubUpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub asset_url: Option<String>,
    pub asset_name: Option<String>,
    pub notes: String,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    body: Option<String>,
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

pub fn app_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LSD")
}

pub fn cookies_file_path() -> PathBuf {
    app_data_dir().join("cookies.txt")
}

pub fn managed_bin_dir() -> PathBuf {
    app_data_dir().join("bin")
}

pub fn default_downloads_dir() -> PathBuf {
    dirs::download_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LSD Clips")
}

pub fn configure_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd;
}

/// Find a tool binary, preferring LSD's managed bin directory before system PATH.
pub fn resolve_tool(name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) && !name.ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    let managed = managed_bin_dir().join(&exe_name);
    if managed.is_file() {
        return Some(managed);
    }
    which::which(&exe_name)
        .ok()
        .or_else(|| which::which(name).ok())
}

/// Build an augmented PATH env string with managed_bin_dir prepended so yt-dlp finds ffmpeg/deno.
pub fn augmented_path_env() -> String {
    let bin = managed_bin_dir();
    let current = std::env::var("PATH").unwrap_or_default();
    if current.is_empty() {
        bin.to_string_lossy().to_string()
    } else {
        format!("{};{}", bin.to_string_lossy(), current)
    }
}

async fn read_tool_version(path: &Path, arg: &str) -> String {
    let mut cmd = Command::new(path);
    cmd.arg(arg).stdout(Stdio::piped()).stderr(Stdio::piped());
    configure_no_window(&mut cmd);
    match cmd.output().await {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            let first = text.lines().next().unwrap_or("").trim();
            if first.is_empty() {
                "Installed".to_string()
            } else {
                first.chars().take(60).collect()
            }
        }
        Err(_) => "Installed".to_string(),
    }
}

pub async fn get_dependencies_status() -> Vec<DependencyStatus> {
    let bin_dir = managed_bin_dir();
    let specs = [
        (
            "yt-dlp",
            "yt-dlp Engine",
            "Extracts YouTube, Kick, Twitch, Facebook, X, Instagram & M3U8 streams",
            "--version",
        ),
        (
            "ffmpeg",
            "FFmpeg + FFprobe",
            "Cuts, remuxes, and trims exact timestamp clips",
            "-version",
        ),
        (
            "deno",
            "Deno JS Runtime",
            "Solves YouTube player signature challenges",
            "--version",
        ),
    ];

    let mut out = Vec::new();
    for (id, name, desc, ver_flag) in specs {
        let found = resolve_tool(id);
        let (installed, managed, version, path_str) = match found {
            Some(p) => {
                let is_managed = p.starts_with(&bin_dir);
                let ver = read_tool_version(&p, ver_flag).await;
                (true, is_managed, ver, p.to_string_lossy().to_string())
            }
            None => (false, false, "Not installed".to_string(), String::new()),
        };
        out.push(DependencyStatus {
            id: id.to_string(),
            name: name.to_string(),
            description: desc.to_string(),
            installed,
            managed,
            version,
            path: path_str,
        });
    }
    out
}

async fn download_file_with_progress<F>(
    client: &Client,
    url: &str,
    dest: &Path,
    id: &str,
    label: &str,
    emit: &F,
) -> Result<(), String>
where
    F: Fn(DependencyProgressEvent),
{
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating dir: {e}"))?;
    }
    let resp = client
        .get(url)
        .header("User-Agent", "LSD-Live-Stream-Downloader")
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Download failed with HTTP {}", resp.status()));
    }

    let total = resp.content_length().unwrap_or(0);
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| format!("Cannot create file: {e}"))?;
    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("Stream read error: {e}"))?;
        tokio::io::AsyncWriteExt::write_all(&mut file, &bytes)
            .await
            .map_err(|e| format!("Write error: {e}"))?;
        downloaded += bytes.len() as u64;
        let pct = if total > 0 {
            ((downloaded as f64 / total as f64) * 90.0).min(90.0)
        } else {
            35.0
        };
        let mb = downloaded as f64 / (1024.0 * 1024.0);
        let tot_str = if total > 0 {
            format!(" / {:.1} MB", total as f64 / (1024.0 * 1024.0))
        } else {
            String::new()
        };
        emit(DependencyProgressEvent {
            id: id.to_string(),
            status: "downloading".to_string(),
            percent: (pct * 10.0).round() / 10.0,
            detail: format!("{label}: {mb:.1} MB{tot_str}"),
        });
    }
    Ok(())
}

fn extract_exe_from_zip(zip_path: &Path, targets: &[&str], out_dir: &Path) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|e| format!("Open zip failed: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Invalid zip: {e}"))?;
    fs::create_dir_all(out_dir).map_err(|e| format!("Create bin dir failed: {e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("Zip entry error: {e}"))?;
        let Some(fname) = entry
            .enclosed_name()
            .and_then(|p| p.file_name().map(|s| s.to_string_lossy().to_string()))
        else {
            continue;
        };
        if targets.iter().any(|t| t.eq_ignore_ascii_case(&fname)) {
            let dest = out_dir.join(&fname);
            let mut out = fs::File::create(&dest).map_err(|e| format!("Create {fname} failed: {e}"))?;
            io::copy(&mut entry, &mut out).map_err(|e| format!("Extract {fname} failed: {e}"))?;
        }
    }
    Ok(())
}

pub async fn install_or_update_dependency<F>(id: &str, emit: F) -> Result<(), String>
where
    F: Fn(DependencyProgressEvent),
{
    let bin_dir = managed_bin_dir();
    fs::create_dir_all(&bin_dir).map_err(|e| format!("Cannot create bin dir: {e}"))?;
    let client = Client::builder()
        .build()
        .map_err(|e| format!("HTTP client init failed: {e}"))?;

    match id {
        "yt-dlp" => {
            let dest = bin_dir.join("yt-dlp.exe");
            let tmp = bin_dir.join("yt-dlp.exe.tmp");
            download_file_with_progress(
                &client,
                "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe",
                &tmp,
                id,
                "Downloading yt-dlp",
                &emit,
            )
            .await?;
            let _ = fs::remove_file(&dest);
            fs::rename(&tmp, &dest).map_err(|e| format!("Replace yt-dlp.exe failed: {e}"))?;
            emit(DependencyProgressEvent {
                id: id.to_string(),
                status: "done".to_string(),
                percent: 100.0,
                detail: "yt-dlp updated to latest release".to_string(),
            });
        }
        "ffmpeg" => {
            let tmp_zip = bin_dir.join("ffmpeg_download.zip");
            download_file_with_progress(
                &client,
                "https://github.com/yt-dlp/FFmpeg-Builds/releases/latest/download/ffmpeg-master-latest-win64-gpl.zip",
                &tmp_zip,
                id,
                "Downloading FFmpeg",
                &emit,
            )
            .await?;
            emit(DependencyProgressEvent {
                id: id.to_string(),
                status: "extracting".to_string(),
                percent: 94.0,
                detail: "Extracting ffmpeg.exe & ffprobe.exe...".to_string(),
            });
            let bin_clone = bin_dir.clone();
            let zip_clone = tmp_zip.clone();
            tokio::task::spawn_blocking(move || {
                extract_exe_from_zip(&zip_clone, &["ffmpeg.exe", "ffprobe.exe"], &bin_clone)
            })
            .await
            .map_err(|e| format!("Extract task error: {e}"))??;
            let _ = fs::remove_file(&tmp_zip);
            emit(DependencyProgressEvent {
                id: id.to_string(),
                status: "done".to_string(),
                percent: 100.0,
                detail: "FFmpeg & FFprobe installed".to_string(),
            });
        }
        "deno" => {
            let tmp_zip = bin_dir.join("deno_download.zip");
            download_file_with_progress(
                &client,
                "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip",
                &tmp_zip,
                id,
                "Downloading Deno",
                &emit,
            )
            .await?;
            emit(DependencyProgressEvent {
                id: id.to_string(),
                status: "extracting".to_string(),
                percent: 94.0,
                detail: "Extracting deno.exe...".to_string(),
            });
            let bin_clone = bin_dir.clone();
            let zip_clone = tmp_zip.clone();
            tokio::task::spawn_blocking(move || {
                extract_exe_from_zip(&zip_clone, &["deno.exe"], &bin_clone)
            })
            .await
            .map_err(|e| format!("Extract task error: {e}"))??;
            let _ = fs::remove_file(&tmp_zip);
            emit(DependencyProgressEvent {
                id: id.to_string(),
                status: "done".to_string(),
                percent: 100.0,
                detail: "Deno JS Runtime installed".to_string(),
            });
        }
        _ => return Err(format!("Unknown dependency: {id}")),
    }
    Ok(())
}

fn normalize_semver(tag: &str) -> (u64, u64, u64) {
    let clean = tag.trim().trim_start_matches('v');
    let mut parts = clean.split('.').map(|s| s.parse::<u64>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

pub async fn check_github_update() -> Result<GitHubUpdateInfo, String> {
    let client = Client::builder()
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let api_url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest");
    let resp = client
        .get(&api_url)
        .header("User-Agent", "LSD-Updater")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("GitHub check failed: {e}"))?;

    if resp.status().as_u16() == 404 {
        return Ok(GitHubUpdateInfo {
            current_version: format!("v{APP_VERSION}"),
            latest_version: format!("v{APP_VERSION}"),
            update_available: false,
            release_url: format!("https://github.com/{GITHUB_REPO}"),
            asset_url: None,
            asset_name: None,
            notes: "No GitHub release tags published yet — you are on the latest main build.".to_string(),
        });
    }

    if !resp.status().is_success() {
        // Fallback to non-API GitHub redirect if API rate-limited (403)
        let web_url = format!("https://github.com/{GITHUB_REPO}/releases/latest");
        let web_resp = client
            .get(&web_url)
            .header("User-Agent", "LSD-Updater")
            .send()
            .await
            .map_err(|e| format!("GitHub check failed: {e}"))?;
        let final_url = web_resp.url().to_string();
        let tag = final_url
            .rsplit('/')
            .next()
            .unwrap_or(APP_VERSION)
            .to_string();
        if tag.starts_with('v') {
            let update_available = normalize_semver(&tag) > normalize_semver(APP_VERSION);
            return Ok(GitHubUpdateInfo {
                current_version: format!("v{APP_VERSION}"),
                latest_version: tag.clone(),
                update_available,
                release_url: final_url,
                asset_url: Some(format!(
                    "https://github.com/{GITHUB_REPO}/releases/download/{tag}/LSD-{tag}-x64-setup.exe"
                )),
                asset_name: Some(format!("LSD-{tag}-x64-setup.exe")),
                notes: "Checked via GitHub Releases.".to_string(),
            });
        }
        return Err(format!("GitHub API returned HTTP {}", resp.status()));
    }

    let rel: GitHubRelease = resp
        .json()
        .await
        .map_err(|e| format!("Failed parsing GitHub response: {e}"))?;

    let update_available = normalize_semver(&rel.tag_name) > normalize_semver(APP_VERSION);
    let win_asset = rel.assets.into_iter().find(|a| {
        let lower = a.name.to_lowercase();
        lower.ends_with(".exe") || lower.ends_with(".msi")
    });

    Ok(GitHubUpdateInfo {
        current_version: format!("v{APP_VERSION}"),
        latest_version: rel.tag_name,
        update_available,
        release_url: rel.html_url,
        asset_url: win_asset.as_ref().map(|a| a.browser_download_url.clone()),
        asset_name: win_asset.map(|a| a.name),
        notes: rel.body.unwrap_or_default().chars().take(400).collect(),
    })
}

pub async fn download_and_launch_github_update(asset_url: &str, asset_name: &str) -> Result<String, String> {
    let client = Client::builder()
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let updates_dir = app_data_dir().join("updates");
    fs::create_dir_all(&updates_dir).map_err(|e| format!("Dir error: {e}"))?;
    let dest = updates_dir.join(asset_name);

    download_file_with_progress(&client, asset_url, &dest, "github-app", "Downloading LSD update", &|_| {}).await?;

    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &dest.to_string_lossy()])
            .spawn()
            .map_err(|e| format!("Failed launching installer: {e}"))?;
    }
    Ok(dest.to_string_lossy().to_string())
}
