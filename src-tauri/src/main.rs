#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clipper;
mod proxy_server;
mod tools;

use clipper::{
    download_segment, extract_browser_stream, format_timestamp, parse_timestamp, probe_stream,
    split_into_chunks, BrowserStreamResult, ClipRequestItem, ProbeResult,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::Notify;
use tools::{
    app_data_dir, check_github_update, cookies_file_path, default_downloads_dir,
    download_and_launch_github_update, get_dependencies_status, install_or_update_dependency,
    DependencyStatus, GitHubUpdateInfo, APP_VERSION, GITHUB_REPO,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: String, // "system" | "light" | "night"
    pub output_dir: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: "system".to_string(),
            output_dir: default_downloads_dir().to_string_lossy().to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AppConfigPayload {
    pub version: String,
    pub github_repo: String,
    pub proxy_port: u16,
    pub settings: AppSettings,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobRecord {
    pub id: String,
    pub item: ClipRequestItem,
    pub status: String, // "queued" | "running" | "done" | "error"
    pub stage: String,
    pub percent: f64,
    pub message: String,
}

struct AppState {
    proxy_port: u16,
    settings: Mutex<AppSettings>,
    jobs: Arc<Mutex<Vec<JobRecord>>>,
    queue: Arc<Mutex<VecDeque<String>>>,
    notify: Arc<Notify>,
}

fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

fn load_settings() -> AppSettings {
    let path = settings_path();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(parsed) = serde_json::from_str::<AppSettings>(&raw) {
            return parsed;
        }
    }
    AppSettings::default()
}

fn persist_settings(settings: &AppSettings) -> Result<(), String> {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating settings dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(settings).map_err(|e| format!("JSON error: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("Failed saving settings: {e}"))
}

fn update_job(jobs: &Arc<Mutex<Vec<JobRecord>>>, id: &str, status: &str, stage: &str, percent: f64, message: String) {
    if let Ok(mut guard) = jobs.lock() {
        if let Some(j) = guard.iter_mut().find(|j| j.id == id) {
            j.status = status.to_string();
            j.stage = stage.to_string();
            j.percent = percent;
            j.message = message;
        }
    }
}

fn spawn_job_worker(
    jobs: Arc<Mutex<Vec<JobRecord>>>,
    queue: Arc<Mutex<VecDeque<String>>>,
    notify: Arc<Notify>,
    settings_ref: Arc<Mutex<PathBuf>>,
    app: AppHandle,
) {
    tauri::async_runtime::spawn(async move {
        loop {
            let next_id = {
                let mut q = queue.lock().expect("queue lock");
                q.pop_front()
            };

            let Some(job_id) = next_id else {
                notify.notified().await;
                continue;
            };

            let job_opt = {
                let guard = jobs.lock().expect("jobs lock");
                guard.iter().find(|j| j.id == job_id).cloned()
            };
            let Some(job) = job_opt else {
                continue;
            };

            let out_dir = settings_ref.lock().expect("outdir lock").clone();
            if let Err(err) = execute_single_job(&job, &out_dir, &jobs, &app).await {
                update_job(&jobs, &job_id, "error", "error", job.percent, err);
                let _ = app.emit("jobs-updated", ());
            }
        }
    });
}

async fn execute_single_job(
    job: &JobRecord,
    output_dir: &PathBuf,
    jobs: &Arc<Mutex<Vec<JobRecord>>>,
    app: &AppHandle,
) -> Result<(), String> {
    let id = &job.id;
    let item = &job.item;
    let from_now = item.from_now.unwrap_or(false);
    let quality = item.quality.clone().unwrap_or_else(|| "720".to_string());
    let accurate = item.accurate.unwrap_or(false);
    let cookies = item.cookies_from_browser.as_deref();

    update_job(jobs, id, "running", "probing", 0.0, "Checking stream info...".into());
    let _ = app.emit("jobs-updated", ());

    let start_sec = if from_now { 0.0 } else { parse_timestamp(&item.start)? };
    let end_sec = parse_timestamp(&item.end)?;
    if end_sec <= start_sec {
        return Err("End timestamp must be greater than start timestamp.".into());
    }

    let segments = if !from_now {
        if let Some(chunk_str) = item.chunk.as_deref().filter(|s| !s.is_empty()) {
            split_into_chunks(start_sec, end_sec, parse_timestamp(chunk_str)?)?
        } else {
            vec![(start_sec, end_sec)]
        }
    } else {
        vec![(0.0, end_sec)]
    };

    let probe = probe_stream(&item.url, cookies).await?;
    let total_segs = segments.len();

    for (idx, (s, e)) in segments.iter().copied().enumerate() {
        let part_label = if total_segs > 1 {
            Some(format!("part{:02}", idx + 1))
        } else {
            None
        };
        let prefix = if total_segs > 1 {
            format!("[{}/{}] ", idx + 1, total_segs)
        } else {
            String::new()
        };

        let jobs_c = jobs.clone();
        let id_c = id.clone();
        let app_c = app.clone();
        let prefix_c = prefix.clone();

        update_job(
            jobs,
            id,
            "running",
            "downloading",
            ((idx as f64 / total_segs as f64) * 1000.0).round() / 10.0,
            format!("{prefix}Preparing ({} -> {})...", format_timestamp(s), format_timestamp(e)),
        );
        let _ = app.emit("jobs-updated", ());

        download_segment(
            &item.url,
            &probe,
            s,
            e,
            output_dir,
            &quality,
            accurate,
            cookies,
            from_now,
            part_label.as_deref(),
            move |ev| {
                let overall = (((idx as f64) + (ev.percent / 100.0)) / (total_segs as f64)) * 100.0;
                update_job(
                    &jobs_c,
                    &id_c,
                    "running",
                    &ev.stage,
                    ((overall * 10.0).round() / 10.0).min(99.9),
                    format!("{prefix_c}{}", ev.detail),
                );
                let _ = app_c.emit("jobs-updated", ());
            },
        )
        .await?;
    }

    update_job(
        jobs,
        id,
        "done",
        "done",
        100.0,
        format!("Saved {total_segs} clip(s) to {}", output_dir.to_string_lossy()),
    );
    let _ = app.emit("jobs-updated", ());
    Ok(())
}

#[tauri::command]
fn get_app_config(state: State<'_, AppState>) -> AppConfigPayload {
    let settings = state.settings.lock().expect("settings lock").clone();
    AppConfigPayload {
        version: format!("v{APP_VERSION}"),
        github_repo: GITHUB_REPO.to_string(),
        proxy_port: state.proxy_port,
        settings,
    }
}

#[tauri::command]
fn save_settings(
    state: State<'_, AppState>,
    outdir_shared: State<'_, Arc<Mutex<PathBuf>>>,
    theme: String,
    output_dir: String,
) -> Result<AppSettings, String> {
    let updated = AppSettings { theme, output_dir: output_dir.clone() };
    persist_settings(&updated)?;
    *state.settings.lock().expect("settings lock") = updated.clone();
    *outdir_shared.lock().expect("outdir lock") = PathBuf::from(&output_dir);
    Ok(updated)
}

#[tauri::command]
async fn cmd_probe_stream(url: String, cookies_from_browser: Option<String>) -> Result<ProbeResult, String> {
    probe_stream(&url, cookies_from_browser.as_deref()).await
}

#[tauri::command]
async fn cmd_get_browser_stream(
    state: State<'_, AppState>,
    url: String,
    cookies_from_browser: Option<String>,
) -> Result<BrowserStreamResult, String> {
    extract_browser_stream(&url, cookies_from_browser.as_deref(), state.proxy_port).await
}

#[tauri::command]
fn cmd_enqueue_jobs(state: State<'_, AppState>, items: Vec<ClipRequestItem>) -> Result<Vec<String>, String> {
    if items.is_empty() {
        return Err("No clips provided.".into());
    }
    let mut ids = Vec::with_capacity(items.len());
    {
        let mut jobs_g = state.jobs.lock().expect("jobs lock");
        let mut queue_g = state.queue.lock().expect("queue lock");
        for item in items {
            let id = uuid::Uuid::new_v4().to_string()[..8].to_string();
            jobs_g.push(JobRecord {
                id: id.clone(),
                item,
                status: "queued".into(),
                stage: "queued".into(),
                percent: 0.0,
                message: "Waiting in queue...".into(),
            });
            queue_g.push_back(id.clone());
            ids.push(id);
        }
    }
    state.notify.notify_one();
    Ok(ids)
}

#[tauri::command]
fn cmd_get_jobs(state: State<'_, AppState>) -> Vec<JobRecord> {
    state.jobs.lock().expect("jobs lock").clone()
}

#[tauri::command]
fn cmd_open_downloads_folder(state: State<'_, AppState>) -> Result<(), String> {
    let dir = PathBuf::from(&state.settings.lock().expect("settings lock").output_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("Failed creating downloads folder: {e}"))?;
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("Failed opening folder: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
async fn cmd_get_dependencies() -> Vec<DependencyStatus> {
    get_dependencies_status().await
}

#[tauri::command]
async fn cmd_install_dependency(app: AppHandle, id: String) -> Result<(), String> {
    let app_c = app.clone();
    install_or_update_dependency(&id, move |ev| {
        let _ = app_c.emit("dep-progress", ev);
    })
    .await
}

#[derive(Debug, Clone, Serialize)]
struct CookiesStatus {
    has_file: bool,
    path: String,
    line_count: usize,
}

#[tauri::command]
fn cmd_get_cookies_status() -> CookiesStatus {
    let path = cookies_file_path();
    if let Ok(content) = fs::read_to_string(&path) {
        let lines = content.lines().filter(|l| !l.trim().is_empty()).count();
        CookiesStatus {
            has_file: lines > 0,
            path: path.to_string_lossy().to_string(),
            line_count: lines,
        }
    } else {
        CookiesStatus {
            has_file: false,
            path: path.to_string_lossy().to_string(),
            line_count: 0,
        }
    }
}

#[tauri::command]
fn cmd_save_cookies_text(content: String) -> Result<CookiesStatus, String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err("Cookies content cannot be empty.".into());
    }
    let path = cookies_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Dir error: {e}"))?;
    }
    fs::write(&path, format!("{trimmed}\n")).map_err(|e| format!("Failed saving cookies.txt: {e}"))?;
    Ok(cmd_get_cookies_status())
}

#[tauri::command]
fn cmd_clear_cookies_file() -> Result<CookiesStatus, String> {
    let path = cookies_file_path();
    if path.is_file() {
        fs::remove_file(&path).map_err(|e| format!("Failed removing cookies.txt: {e}"))?;
    }
    Ok(cmd_get_cookies_status())
}

#[tauri::command]
async fn cmd_check_github_update() -> Result<GitHubUpdateInfo, String> {
    check_github_update().await
}

#[tauri::command]
async fn cmd_install_github_update(asset_url: String, asset_name: String) -> Result<String, String> {
    download_and_launch_github_update(&asset_url, &asset_name).await
}

fn main() {
    let settings = load_settings();
    let outdir_shared = Arc::new(Mutex::new(PathBuf::from(&settings.output_dir)));
    let _ = fs::create_dir_all(&settings.output_dir);

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let proxy_port = rt
        .block_on(proxy_server::start_local_server())
        .expect("failed to start local media proxy");

    let jobs = Arc::new(Mutex::new(Vec::new()));
    let queue = Arc::new(Mutex::new(VecDeque::new()));
    let notify = Arc::new(Notify::new());

    let jobs_w = jobs.clone();
    let queue_w = queue.clone();
    let notify_w = notify.clone();
    let outdir_w = outdir_shared.clone();

    tauri::Builder::default()
        .manage(AppState {
            proxy_port,
            settings: Mutex::new(settings),
            jobs,
            queue,
            notify,
        })
        .manage(outdir_shared)
        .setup(move |app| {
            let handle = app.handle().clone();
            spawn_job_worker(jobs_w, queue_w, notify_w, outdir_w, handle);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_app_config,
            save_settings,
            cmd_probe_stream,
            cmd_get_browser_stream,
            cmd_enqueue_jobs,
            cmd_get_jobs,
            cmd_open_downloads_folder,
            cmd_get_dependencies,
            cmd_install_dependency,
            cmd_get_cookies_status,
            cmd_save_cookies_text,
            cmd_clear_cookies_file,
            cmd_check_github_update,
            cmd_install_github_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running LSD");
}
