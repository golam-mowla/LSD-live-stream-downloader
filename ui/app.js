const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const state = {
  proxyPort: 0,
  url: "",
  videoId: null,
  playerMode: "none", // "yt" | "hls"
  hlsInstance: null,
  dashInstance: null,
  isLive: false,
  ytDuration: 0,
  ytCurrentTime: 0,
  ytState: -1,
  previewEndSec: null,
  queue: [],
  settings: { theme: "system", output_dir: "" },
  deps: [],
  depProgress: {},
  ghUpdate: null,
};

const els = {
  appVersionPill: document.getElementById("app-version-pill"),
  modalVersion: document.getElementById("modal-version"),
  ghRepoLabel: document.getElementById("gh-repo-label"),
  urlInput: document.getElementById("url-input"),
  platformPill: document.getElementById("platform-pill"),
  loadBtn: document.getElementById("load-btn"),
  switchModeBtn: document.getElementById("switch-mode-btn"),
  openFolderBtn: document.getElementById("open-folder-btn"),
  openSettingsBtn: document.getElementById("open-settings-btn"),
  closeSettingsBtn: document.getElementById("close-settings-btn"),
  settingsModal: document.getElementById("settings-modal"),
  placeholder: document.getElementById("placeholder"),
  ytFrame: document.getElementById("yt-frame"),
  hlsVideo: document.getElementById("hls-video"),
  streamTitle: document.getElementById("stream-title"),
  playerModeBadge: document.getElementById("player-mode-badge"),
  streamStatusBadge: document.getElementById("stream-status-badge"),
  timelineTrack: document.getElementById("timeline-track"),
  rangeFill: document.getElementById("range-fill"),
  inMarker: document.getElementById("in-marker"),
  outMarker: document.getElementById("out-marker"),
  playheadNeedle: document.getElementById("playhead-needle"),
  timelineCutSummary: document.getElementById("timeline-cut-summary"),
  timelineMid: document.getElementById("timeline-mid"),
  timelineEnd: document.getElementById("timeline-end"),
  playheadReadout: document.getElementById("playhead-readout"),
  markStartBtn: document.getElementById("mark-start-btn"),
  markEndBtn: document.getElementById("mark-end-btn"),
  plus2mBtn: document.getElementById("plus-2m-btn"),
  plus3mBtn: document.getElementById("plus-3m-btn"),
  goLiveBtn: document.getElementById("go-live-btn"),
  previewBtn: document.getElementById("preview-btn"),
  previewIndicator: document.getElementById("preview-indicator"),
  startInput: document.getElementById("start-input"),
  endInput: document.getElementById("end-input"),
  jumpStartBtn: document.getElementById("jump-start-btn"),
  jumpEndBtn: document.getElementById("jump-end-btn"),
  clipLengthLabel: document.getElementById("clip-length-label"),
  qualitySelect: document.getElementById("quality-select"),
  chunkSelect: document.getElementById("chunk-select"),
  accurateCheck: document.getElementById("accurate-check"),
  cookiesSelect: document.getElementById("cookies-select"),
  downloadNowBtn: document.getElementById("download-now-btn"),
  addQueueBtn: document.getElementById("add-queue-btn"),
  fromNowBtn: document.getElementById("from-now-btn"),
  queueCard: document.getElementById("queue-card"),
  queueCount: document.getElementById("queue-count"),
  queueList: document.getElementById("queue-list"),
  downloadQueueBtn: document.getElementById("download-queue-btn"),
  jobsList: document.getElementById("jobs-list"),
  outputDirLabel: document.getElementById("output-dir-label"),
  depsList: document.getElementById("deps-list"),
  updateAllDepsBtn: document.getElementById("update-all-deps-btn"),
  checkGhBtn: document.getElementById("check-gh-btn"),
  ghStatusBox: document.getElementById("gh-status-box"),
  settingsOutdirInput: document.getElementById("settings-outdir-input"),
  saveOutdirBtn: document.getElementById("save-outdir-btn"),
  cookiesStatusLabel: document.getElementById("cookies-status-label"),
  cookiesFileInput: document.getElementById("cookies-file-input"),
  cookiesTextarea: document.getElementById("cookies-textarea"),
  saveCookiesBtn: document.getElementById("save-cookies-btn"),
  clearCookiesBtn: document.getElementById("clear-cookies-btn"),
  updatePromptModal: document.getElementById("update-prompt-modal"),
  updatePromptSubtitle: document.getElementById("update-prompt-subtitle"),
  updatePromptMsg: document.getElementById("update-prompt-msg"),
  updateNowBtn: document.getElementById("update-now-btn"),
  updateLaterBtn: document.getElementById("update-later-btn"),
  updateDismissBtn: document.getElementById("update-dismiss-btn"),
};

function esc(v) {
  return String(v ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
}

function fmtTime(sec) {
  const s = Math.max(0, Math.floor(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rem = s % 60;
  return [h, m, rem].map((v) => String(v).padStart(2, "0")).join(":");
}

function parseTime(str) {
  const raw = (str || "").trim();
  if (/^\d+(\.\d+)?$/.test(raw)) return parseFloat(raw);
  const parts = raw.split(":").map(Number);
  if (parts.some(isNaN)) return null;
  if (parts.length === 2) return parts[0] * 60 + parts[1];
  if (parts.length === 3) return parts[0] * 3600 + parts[1] * 60 + parts[2];
  return null;
}

function extractYouTubeId(url) {
  try {
    const u = new URL(url);
    const host = u.hostname.replace(/^www\./, "").toLowerCase();
    if (host === "youtu.be") return u.pathname.slice(1).split("/")[0] || null;
    if (host.endsWith("youtube.com")) {
      if (u.searchParams.get("v")) return u.searchParams.get("v");
      const m = u.pathname.match(/^\/(?:live|shorts|embed)\/([A-Za-z0-9_-]{11})/);
      if (m) return m[1];
    }
  } catch (_) {}
  return null;
}

function detectPlatformLabel(url) {
  const lower = (url || "").toLowerCase();
  if (lower.includes("youtube.com") || lower.includes("youtu.be")) return "YouTube";
  if (lower.includes("kick.com")) return "Kick";
  if (lower.includes("twitch.tv")) return "Twitch";
  if (lower.includes("facebook.com") || lower.includes("fb.watch")) return "Facebook";
  if (lower.includes("twitter.com") || lower.includes("x.com")) return "X / Twitter";
  if (lower.includes("instagram.com")) return "Instagram";
  if (lower.includes("tiktok.com")) return "TikTok";
  return "Stream";
}

function applyTheme(theme) {
  const valid = ["light", "night", "system"].includes(theme) ? theme : "system";
  document.documentElement.setAttribute("data-theme", valid);
  state.settings.theme = valid;
  document.querySelectorAll("[data-theme-choice]").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.themeChoice === valid);
  });
}

async function persistTheme(theme) {
  applyTheme(theme);
  try {
    await invoke("save_settings", {
      theme,
      outputDir: state.settings.output_dir,
    });
  } catch (_) {}
}

function getDuration() {
  if (state.playerMode === "yt") return Math.max(1, state.ytDuration || 1);
  if (state.playerMode === "hls") {
    const d = els.hlsVideo.duration;
    if (Number.isFinite(d) && d > 0) return d;
    if (els.hlsVideo.seekable && els.hlsVideo.seekable.length > 0) {
      return Math.max(1, els.hlsVideo.seekable.end(els.hlsVideo.seekable.length - 1));
    }
  }
  return 1;
}

function getCurrentTime() {
  if (state.playerMode === "yt") return state.ytCurrentTime || 0;
  if (state.playerMode === "hls") return Number(els.hlsVideo.currentTime || 0);
  return 0;
}

function ytPost(cmd, extra = {}) {
  if (els.ytFrame.contentWindow) {
    els.ytFrame.contentWindow.postMessage({ target: "lsd-yt-embed", cmd, ...extra }, "*");
  }
}

function seekTo(sec) {
  const t = Math.max(0, sec);
  if (state.playerMode === "yt") ytPost("seekTo", { sec: t });
  else if (state.playerMode === "hls") els.hlsVideo.currentTime = t;
}

function playVideo() {
  if (state.playerMode === "yt") ytPost("play");
  else if (state.playerMode === "hls") els.hlsVideo.play().catch(() => {});
}

function pauseVideo() {
  if (state.playerMode === "yt") ytPost("pause");
  else if (state.playerMode === "hls") els.hlsVideo.pause();
}

function togglePlayPause() {
  if (state.playerMode === "yt") ytPost("toggle");
  else if (state.playerMode === "hls") {
    if (els.hlsVideo.paused) playVideo();
    else pauseVideo();
  }
}

function updateTimelineAndLength() {
  const s = parseTime(els.startInput.value);
  const e = parseTime(els.endInput.value);
  const valid = s !== null && e !== null && e > s;

  if (!valid) {
    els.clipLengthLabel.textContent = "Invalid range (End must be > Start)";
    els.clipLengthLabel.style.color = "var(--red)";
    return false;
  }

  const diff = Math.round(e - s);
  els.clipLengthLabel.textContent = `${fmtTime(diff)} (${diff}s)`;
  els.clipLengthLabel.style.color = "var(--primary)";
  els.timelineCutSummary.textContent = `Cut: ${fmtTime(s)} → ${fmtTime(e)} (${fmtTime(diff)})`;

  const total = getDuration();
  const cur = getCurrentTime();
  const sPct = Math.max(0, Math.min(100, (s / total) * 100));
  const ePct = Math.max(sPct, Math.min(100, (e / total) * 100));
  const pPct = Math.max(0, Math.min(100, (cur / total) * 100));

  els.inMarker.style.left = `${sPct}%`;
  els.outMarker.style.left = `${ePct}%`;
  els.rangeFill.style.left = `${sPct}%`;
  els.rangeFill.style.width = `${Math.max(0.5, ePct - sPct)}%`;
  els.playheadNeedle.style.left = `${pPct}%`;
  els.timelineMid.textContent = fmtTime(total / 2);
  els.timelineEnd.textContent = fmtTime(total) + (state.isLive ? " (LIVE)" : "");
  return true;
}

function showPlayerMode(mode) {
  state.playerMode = mode;
  els.placeholder.classList.add("hidden");
  els.playerModeBadge.classList.remove("hidden");
  if (mode === "yt") {
    els.ytFrame.classList.remove("hidden");
    els.hlsVideo.classList.add("hidden");
    els.hlsVideo.pause();
    if (state.dashInstance) {
      try { state.dashInstance.pause(); } catch (_) {}
    }
    els.playerModeBadge.textContent = "YouTube DVR Player";
    els.switchModeBtn.textContent = "Direct HLS";
  } else {
    els.ytFrame.classList.add("hidden");
    els.hlsVideo.classList.remove("hidden");
    ytPost("pause");
    els.playerModeBadge.textContent = "Direct HLS Player";
    els.switchModeBtn.textContent = "YouTube Player";
  }
}

function loadYouTubePlayer(videoId) {
  showPlayerMode("yt");
  const targetUrl = `http://127.0.0.1:${state.proxyPort}/yt_embed.html?v=${encodeURIComponent(videoId)}`;
  if (els.ytFrame.src === targetUrl) {
    ytPost("load", { videoId });
  } else {
    els.ytFrame.src = targetUrl;
  }
}

async function loadDirectStream(url) {
  showPlayerMode("hls");
  if (state.hlsInstance) {
    state.hlsInstance.destroy();
    state.hlsInstance = null;
  }
  if (state.dashInstance) {
    try { state.dashInstance.reset(); } catch (_) {}
    state.dashInstance = null;
  }
  try {
    const data = await invoke("cmd_get_browser_stream", {
      url,
      cookiesFromBrowser: els.cookiesSelect.value || null,
    });
    if (data.is_dash) {
      if (data.has_dvr) {
        els.playerModeBadge.textContent = "Direct DASH • Full DVR";
        els.previewIndicator.textContent = "Full timeline loaded — scrub anywhere from 00:00:00";
      } else {
        els.playerModeBadge.textContent = "Direct DASH • Live Edge";
        els.previewIndicator.textContent = "Live-edge stream (~20s buffer) — use 'Record 3 min From Now'";
      }
    } else if (data.has_dvr) {
      els.playerModeBadge.textContent = "Direct HLS • Full DVR";
      els.previewIndicator.textContent = "Full timeline loaded — scrub anywhere from 00:00:00";
    } else {
      els.playerModeBadge.textContent = "Direct HLS • Live Edge";
      els.previewIndicator.textContent = "No VOD/DVR on this stream — use 'Record 3 min From Now'";
    }
    const playableUrl = data.proxy_url || data.stream_url;
    if (data.is_hls && window.Hls && Hls.isSupported()) {
      const hls = new Hls({
        enableWorker: true,
        maxBufferLength: 30,
        maxMaxBufferLength: 60,
        startPosition: -1,
        liveSyncDurationCount: 4,
        // Full DVR: never force a jump back to the live edge after the user seeks back.
        liveMaxLatencyDurationCount: Infinity,
        fragLoadingMaxRetry: 6,
      });
      hls.loadSource(playableUrl);
      hls.attachMedia(els.hlsVideo);
      hls.on(Hls.Events.MANIFEST_PARSED, () => {
        els.hlsVideo.play().catch(() => {});
      });
      let mediaRecoveries = 0;
      hls.on(Hls.Events.ERROR, (_evt, err) => {
        if (!err.fatal) return;
        if (err.type === Hls.ErrorTypes.MEDIA_ERROR && mediaRecoveries++ < 3) {
          hls.recoverMediaError();
          return;
        }
        els.previewIndicator.textContent = `Playback error (${err.details}). Press Load to retry.`;
      });
      state.hlsInstance = hls;
    } else if (data.is_dash && window.dashjs) {
      const player = dashjs.MediaPlayer().create();
      player.updateSettings({
        streaming: {
          buffer: { fastSwitchEnabled: true },
          delay: { liveDelay: 6 },
          // Full DVR: never catch up / snap back to live edge after seeking back.
          liveCatchup: { enabled: false },
          retryAttempts: { MPD: 3, MediaSegment: 3, InitializationSegment: 3 },
        },
      });
      player.initialize(els.hlsVideo, playableUrl, true);
      player.on(dashjs.MediaPlayer.events.ERROR, (ev) => {
        const msg = ev && ev.error && ev.error.message ? ev.error.message : "DASH playback error";
        // Ignore transient per-segment 404 message when scrubbing past unavailable edge
        if (String(msg).includes("is not available")) {
          els.previewIndicator.textContent = "This timestamp is not kept on Facebook/Meta CDN — scrub closer to live.";
          return;
        }
        els.previewIndicator.textContent = `Playback error (${msg}). Press Load to retry.`;
      });
      state.dashInstance = player;
    } else {
      els.hlsVideo.src = playableUrl;
      els.hlsVideo.play().catch(() => {});
    }
  } catch (err) {
    els.previewIndicator.textContent = String(err);
  }
}

async function loadStream() {
  const url = els.urlInput.value.trim();
  if (!url) return;
  state.url = url;
  state.previewEndSec = null;
  state.isLive = false;
  state.videoId = extractYouTubeId(url);
  els.platformPill.textContent = detectPlatformLabel(url);
  els.loadBtn.disabled = true;
  els.streamTitle.textContent = "Loading stream metadata...";
  els.streamStatusBadge.className = "pill";
  els.streamStatusBadge.textContent = "Loading";

  if (state.videoId) {
    els.switchModeBtn.classList.remove("hidden");
    loadYouTubePlayer(state.videoId);
  } else {
    els.switchModeBtn.classList.add("hidden");
    await loadDirectStream(url);
  }

  try {
    const info = await invoke("cmd_probe_stream", {
      url,
      cookiesFromBrowser: els.cookiesSelect.value || null,
    });
    els.streamTitle.textContent = info.title || url;
    els.streamTitle.classList.remove("muted");
    state.isLive = Boolean(info.is_live);
    els.streamStatusBadge.className = "pill " + (state.isLive ? "live" : "vod");
    els.streamStatusBadge.textContent = state.isLive ? "LIVE" : "VOD / Ended";
    els.goLiveBtn.classList.toggle("hidden", !state.isLive);
  } catch (err) {
    els.streamTitle.textContent = String(err);
    els.streamStatusBadge.textContent = "Error";
  } finally {
    els.loadBtn.disabled = false;
  }
}

function markStart() {
  const t = getCurrentTime();
  els.startInput.value = fmtTime(t);
  const e = parseTime(els.endInput.value);
  if (e === null || e <= t) els.endInput.value = fmtTime(t + 180);
  updateTimelineAndLength();
}

function markEnd() {
  const t = getCurrentTime();
  els.endInput.value = fmtTime(t);
  updateTimelineAndLength();
}

function setEndOffset(sec) {
  const s = parseTime(els.startInput.value);
  if (s === null) return;
  els.endInput.value = fmtTime(s + sec);
  updateTimelineAndLength();
}

function startPreview() {
  const s = parseTime(els.startInput.value);
  const e = parseTime(els.endInput.value);
  if (s === null || e === null || e <= s) return;
  state.previewEndSec = e;
  els.previewIndicator.textContent = `Previewing ${fmtTime(s)} → ${fmtTime(e)}`;
  seekTo(s);
  playVideo();
}

function renderQueue() {
  els.queueCard.classList.toggle("hidden", state.queue.length === 0);
  els.queueCount.textContent = String(state.queue.length);
  els.queueList.innerHTML = "";
  state.queue.forEach((item, idx) => {
    const div = document.createElement("div");
    div.className = "item-card";
    div.innerHTML = `
      <div class="item-top">
        <span class="mono"><strong>#${idx + 1}</strong> ${esc(item.start)} → ${esc(item.end)} (${esc(item.quality)})</span>
        <button class="btn btn-sm">Remove</button>
      </div>
      <div class="muted">${item.chunk ? "Split: " + esc(item.chunk) : "Single clip"}${item.accurate ? " • Frame-accurate" : ""}</div>
    `;
    div.querySelector("button").onclick = () => {
      state.queue.splice(idx, 1);
      renderQueue();
    };
    els.queueList.appendChild(div);
  });
}

async function refreshJobs() {
  try {
    const jobs = await invoke("cmd_get_jobs");
    if (!jobs || jobs.length === 0) {
      els.jobsList.innerHTML = '<div class="muted small">No downloads started yet.</div>';
      return;
    }
    els.jobsList.innerHTML = "";
    jobs.slice().reverse().forEach((job) => {
      const cls = job.status === "done" ? "status-done" : job.status === "error" ? "status-error" : "status-running";
      const pct = typeof job.percent === "number" ? Math.max(0, Math.min(100, job.percent)) : 0;
      const stage = job.status === "running" && job.stage ? job.stage.toUpperCase() : job.status.toUpperCase();
      const fillClass = job.status === "done"
        ? "prog-fill done"
        : job.status === "error"
          ? "prog-fill error"
          : pct === 0
            ? "prog-fill indeterminate"
            : "prog-fill";
      const rangeLabel = job.item.from_now ? `Live Now (${job.item.end})` : `${job.item.start} → ${job.item.end}`;
      const div = document.createElement("div");
      div.className = "item-card";
      div.innerHTML = `
        <div class="item-top">
          <span class="mono"><strong>${esc(rangeLabel)}</strong> (${job.item.quality || "720"})</span>
          <span class="${cls}">${stage} ${pct.toFixed(1)}%</span>
        </div>
        <div class="prog-track"><div class="${fillClass}" style="${pct > 0 || job.status !== "running" ? `width:${pct}%` : ""}"></div></div>
        <div class="muted mono" style="white-space:nowrap;overflow:hidden;text-overflow:ellipsis;" title="${esc(job.message)}">${esc(job.message)}</div>
      `;
      els.jobsList.appendChild(div);
    });
  } catch (_) {}
}

function currentClipPayload(fromNow = false) {
  if (!state.url) {
    alert("Please load a stream URL first.");
    return null;
  }
  if (!fromNow && !updateTimelineAndLength()) return null;
  return {
    url: state.url,
    start: fromNow ? "00:00:00" : els.startInput.value.trim(),
    end: fromNow ? "3m" : els.endInput.value.trim(),
    quality: els.qualitySelect.value,
    chunk: fromNow ? null : (els.chunkSelect.value || null),
    accurate: els.accurateCheck.checked,
    cookies_from_browser: els.cookiesSelect.value || null,
    from_now: fromNow,
  };
}

async function enqueueItems(items) {
  try {
    await invoke("cmd_enqueue_jobs", { items });
    refreshJobs();
  } catch (err) {
    alert(String(err));
  }
}

async function refreshDeps() {
  try {
    state.deps = await invoke("cmd_get_dependencies");
    renderDeps();
  } catch (err) {
    els.depsList.innerHTML = `<div class="status-error small">${esc(err)}</div>`;
  }
}

function renderDeps() {
  els.depsList.innerHTML = "";
  state.deps.forEach((dep) => {
    const prog = state.depProgress[dep.id];
    const isBusy = prog && (prog.status === "downloading" || prog.status === "extracting");
    const statusCls = dep.installed ? "status-done" : "status-error";
    const btnText = isBusy ? `${Math.round(prog.percent)}%` : dep.installed ? "Update" : "Download";

    const div = document.createElement("div");
    div.className = "dep-item";
    div.innerHTML = `
      <div class="item-top">
        <div>
          <strong>${esc(dep.name)}</strong>
          <span class="mono ${statusCls}">(${esc(dep.version)})</span>
          <div class="muted small">${esc(dep.description)}</div>
        </div>
        <button class="btn btn-sm" ${isBusy ? "disabled" : ""}>${btnText}</button>
      </div>
      ${isBusy ? `
        <div class="prog-track"><div class="prog-fill" style="width:${prog.percent}%"></div></div>
        <div class="muted small mono">${esc(prog.detail)}</div>
      ` : ""}
    `;
    div.querySelector("button").onclick = async () => {
      state.depProgress[dep.id] = { status: "downloading", percent: 5, detail: "Starting download..." };
      renderDeps();
      try {
        await invoke("cmd_install_dependency", { id: dep.id });
        await refreshDeps();
      } catch (err) {
        state.depProgress[dep.id] = { status: "error", percent: 0, detail: String(err) };
        alert(`Failed installing ${dep.name}: ${err}`);
        renderDeps();
      }
    };
    els.depsList.appendChild(div);
  });
}

// Listen to YouTube iframe postMessage bridge
window.addEventListener("message", (ev) => {
  if (!ev.data || ev.data.source !== "lsd-yt-embed") return;
  if (ev.data.type === "tick") {
    state.ytCurrentTime = Number(ev.data.currentTime || 0);
    if (ev.data.duration > 0) state.ytDuration = Number(ev.data.duration);
    state.ytState = ev.data.state;
  } else if (ev.data.type === "ready") {
    if (ev.data.duration > 0) state.ytDuration = Number(ev.data.duration);
  } else if (ev.data.type === "error" && [101, 150, 153].includes(ev.data.code)) {
    els.previewIndicator.textContent = "Embed restricted — switching to Direct HLS Player...";
    loadDirectStream(state.url);
  }
});

// UI Bindings
els.loadBtn.onclick = loadStream;
els.urlInput.addEventListener("keydown", (e) => { if (e.key === "Enter") loadStream(); });
els.urlInput.addEventListener("input", () => { els.platformPill.textContent = detectPlatformLabel(els.urlInput.value); });
els.switchModeBtn.onclick = () => {
  if (!state.url) return;
  if (state.playerMode === "yt") loadDirectStream(state.url);
  else if (state.videoId) loadYouTubePlayer(state.videoId);
};
els.openFolderBtn.onclick = () => invoke("cmd_open_downloads_folder");
els.openSettingsBtn.onclick = () => {
  els.settingsModal.classList.remove("hidden");
  refreshDeps();
  refreshCookiesStatus();
};
els.closeSettingsBtn.onclick = () => els.settingsModal.classList.add("hidden");

document.querySelectorAll("[data-theme-choice]").forEach((btn) => {
  btn.onclick = () => persistTheme(btn.dataset.themeChoice);
});

els.timelineTrack.addEventListener("click", (e) => {
  if (state.playerMode === "none") return;
  const rect = e.currentTarget.getBoundingClientRect();
  const ratio = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
  seekTo(ratio * getDuration());
});

function jumpToLive() {
  if (state.playerMode === "yt") {
    const dur = getDuration();
    seekTo(Math.max(0, dur - 2));
    playVideo();
  } else if (state.playerMode === "hls") {
    if (state.hlsInstance && Number.isFinite(state.hlsInstance.liveSyncPosition)) {
      els.hlsVideo.currentTime = state.hlsInstance.liveSyncPosition;
    } else if (state.dashInstance && els.hlsVideo.seekable && els.hlsVideo.seekable.length > 0) {
      els.hlsVideo.currentTime = Math.max(0, els.hlsVideo.seekable.end(els.hlsVideo.seekable.length - 1) - 6);
    } else if (els.hlsVideo.seekable && els.hlsVideo.seekable.length > 0) {
      els.hlsVideo.currentTime = Math.max(0, els.hlsVideo.seekable.end(els.hlsVideo.seekable.length - 1) - 8);
    }
    els.hlsVideo.play().catch(() => {});
  }
}

// Auto-resume at the exact live position (never reset to 00:00:00) if HLS hits playlist end
els.hlsVideo.addEventListener("ended", () => {
  if (state.isLive && state.playerMode === "hls") {
    const resumeAt = Math.max(0, (els.hlsVideo.duration || els.hlsVideo.currentTime || 0) - 4);
    setTimeout(() => {
      if (state.hlsInstance) state.hlsInstance.startLoad(resumeAt);
      els.hlsVideo.currentTime = resumeAt;
      els.hlsVideo.play().catch(() => {});
    }, 1500);
  }
});

// Live DASH only keeps a short window: after a long pause the playhead can fall
// outside it and never resume. If play makes no progress, jump back into range.
let stallTimer = null;
els.hlsVideo.addEventListener("play", () => {
  clearTimeout(stallTimer);
  if (!state.dashInstance) return;
  const startedAt = els.hlsVideo.currentTime;
  stallTimer = setTimeout(() => {
    const v = els.hlsVideo;
    if (!state.dashInstance || v.paused || v.currentTime > startedAt + 0.5) return;
    const r = v.seekable;
    if (!r || r.length === 0) return;
    const first = r.start(0);
    const last = r.end(r.length - 1);
    const t = v.currentTime;
    v.currentTime = t < first || t > last - 2 ? Math.max(first, last - 8) : t + 0.5;
    els.previewIndicator.textContent = "Playback was stuck, moved to an available position.";
    const nudged = v.currentTime;
    stallTimer = setTimeout(() => {
      if (!state.dashInstance || v.paused || v.currentTime > nudged + 0.5) return;
      v.currentTime = Math.max(first, v.seekable.end(v.seekable.length - 1) - 8);
      els.previewIndicator.textContent = "That part would not play, jumped to live.";
    }, 4000);
  }, 4000);
});

els.markStartBtn.onclick = markStart;
els.markEndBtn.onclick = markEnd;
els.plus2mBtn.onclick = () => setEndOffset(120);
els.plus3mBtn.onclick = () => setEndOffset(180);
els.goLiveBtn.onclick = jumpToLive;
els.previewBtn.onclick = startPreview;
els.jumpStartBtn.onclick = () => { const s = parseTime(els.startInput.value); if (s !== null) seekTo(s); };
els.jumpEndBtn.onclick = () => { const e = parseTime(els.endInput.value); if (e !== null) seekTo(e); };
els.startInput.addEventListener("input", updateTimelineAndLength);
els.endInput.addEventListener("input", updateTimelineAndLength);

document.querySelectorAll("[data-nudge]").forEach((btn) => {
  btn.onclick = () => {
    const target = btn.dataset.nudge === "start" ? els.startInput : els.endInput;
    const cur = parseTime(target.value) ?? 0;
    target.value = fmtTime(Math.max(0, cur + Number(btn.dataset.delta)));
    updateTimelineAndLength();
  };
});

els.downloadNowBtn.onclick = () => {
  const item = currentClipPayload(false);
  if (item) enqueueItems([item]);
};
els.fromNowBtn.onclick = () => {
  const item = currentClipPayload(true);
  if (item) enqueueItems([item]);
};
els.addQueueBtn.onclick = () => {
  const item = currentClipPayload(false);
  if (!item) return;
  state.queue.push(item);
  renderQueue();
};
els.downloadQueueBtn.onclick = () => {
  if (state.queue.length === 0) return;
  const items = state.queue.splice(0);
  renderQueue();
  enqueueItems(items);
};

els.updateAllDepsBtn.onclick = async () => {
  for (const dep of state.deps) {
    state.depProgress[dep.id] = { status: "downloading", percent: 5, detail: "Starting..." };
  }
  renderDeps();
  for (const dep of state.deps) {
    try {
      await invoke("cmd_install_dependency", { id: dep.id });
    } catch (err) {
      state.depProgress[dep.id] = { status: "error", percent: 0, detail: String(err) };
    }
  }
  await refreshDeps();
};

els.checkGhBtn.onclick = async () => {
  els.checkGhBtn.disabled = true;
  els.ghStatusBox.textContent = "Checking GitHub releases...";
  try {
    const info = await invoke("cmd_check_github_update");
    state.ghUpdate = info;
    if (info.update_available && info.asset_url && info.asset_name) {
      els.ghStatusBox.innerHTML = `
        <div class="item-top">
          <span class="status-done">New release ${esc(info.latest_version)} available! (Current: ${esc(info.current_version)})</span>
          <button id="install-gh-btn" class="btn btn-sm btn-green">Install Update</button>
        </div>
      `;
      document.getElementById("install-gh-btn").onclick = async () => {
        els.ghStatusBox.textContent = "Downloading update from GitHub...";
        try {
          const saved = await invoke("cmd_install_github_update", {
            assetUrl: info.asset_url,
            assetName: info.asset_name,
          });
          els.ghStatusBox.innerHTML = `<span class="status-done">Installer launched: ${esc(saved)}</span>`;
        } catch (err) {
          els.ghStatusBox.innerHTML = `<span class="status-error">${esc(err)}</span>`;
        }
      };
    } else if (info.update_available) {
      els.ghStatusBox.innerHTML = `<span class="status-done">Release ${esc(info.latest_version)} is available at ${esc(info.release_url)}</span>`;
    } else {
      els.ghStatusBox.innerHTML = `<span class="status-done">Up to date (${esc(info.current_version)})</span> — ${esc(info.notes)}`;
    }
  } catch (err) {
    els.ghStatusBox.innerHTML = `<span class="status-error">${esc(err)}</span>`;
  } finally {
    els.checkGhBtn.disabled = false;
  }
};

async function refreshCookiesStatus(autoSelect = false) {
  try {
    const st = await invoke("cmd_get_cookies_status");
    if (st.has_file) {
      els.cookiesStatusLabel.innerHTML = `<span class="status-done">Saved (${st.line_count} lines)</span>`;
      if (autoSelect && !els.cookiesSelect.value) {
        els.cookiesSelect.value = "file";
      }
    } else {
      els.cookiesStatusLabel.textContent = "Not set";
    }
  } catch (_) {}
}

els.cookiesFileInput.onchange = async (e) => {
  const file = e.target.files && e.target.files[0];
  if (!file) return;
  const text = await file.text();
  els.cookiesTextarea.value = text;
};

els.saveCookiesBtn.onclick = async () => {
  const content = els.cookiesTextarea.value.trim();
  if (!content) { alert("Paste cookies.txt content or import a .txt file first."); return; }
  try {
    await invoke("cmd_save_cookies_text", { content });
    els.cookiesSelect.value = "file";
    await refreshCookiesStatus();
  } catch (err) {
    alert(String(err));
  }
};

els.clearCookiesBtn.onclick = async () => {
  try {
    await invoke("cmd_clear_cookies_file");
    els.cookiesTextarea.value = "";
    if (els.cookiesSelect.value === "file") els.cookiesSelect.value = "";
    await refreshCookiesStatus();
  } catch (err) {
    alert(String(err));
  }
};

els.saveOutdirBtn.onclick = async () => {
  const dir = els.settingsOutdirInput.value.trim();
  if (!dir) return;
  try {
    const saved = await invoke("save_settings", {
      theme: state.settings.theme,
      outputDir: dir,
    });
    state.settings = saved;
    els.outputDirLabel.textContent = saved.output_dir;
  } catch (err) {
    alert(String(err));
  }
};

// Keyboard shortcuts
document.addEventListener("keydown", (e) => {
  const tag = (document.activeElement?.tagName || "").toLowerCase();
  if (["input", "select", "textarea"].includes(tag)) return;
  if (e.key === "i" || e.key === "I") { e.preventDefault(); markStart(); }
  else if (e.key === "o" || e.key === "O") { e.preventDefault(); markEnd(); }
  else if (e.key === "p" || e.key === "P") { e.preventDefault(); startPreview(); }
  else if (e.code === "Space") { e.preventDefault(); togglePlayPause(); }
  else if (e.key === "ArrowLeft") { e.preventDefault(); seekTo(getCurrentTime() - 5); }
  else if (e.key === "ArrowRight") { e.preventDefault(); seekTo(getCurrentTime() + 5); }
});

// Playhead loop
setInterval(() => {
  if (state.playerMode === "none") return;
  const cur = getCurrentTime();
  els.playheadReadout.textContent = fmtTime(cur);
  updateTimelineAndLength();
  if (state.previewEndSec !== null && cur >= state.previewEndSec) {
    pauseVideo();
    state.previewEndSec = null;
    els.previewIndicator.textContent = "Preview finished";
  }
}, 250);

// Boot
async function init() {
  const cfg = await invoke("get_app_config");
  state.proxyPort = cfg.proxy_port;
  state.settings = cfg.settings;
  els.appVersionPill.textContent = cfg.version;
  els.modalVersion.textContent = cfg.version;
  els.ghRepoLabel.textContent = cfg.github_repo;
  els.outputDirLabel.textContent = cfg.settings.output_dir;
  els.settingsOutdirInput.value = cfg.settings.output_dir;
  applyTheme(cfg.settings.theme);

  await listen("jobs-updated", () => refreshJobs());
  await listen("dep-progress", (ev) => {
    const p = ev.payload;
    state.depProgress[p.id] = p;
    renderDeps();
  });

  refreshJobs();
  refreshCookiesStatus(true);
  updateTimelineAndLength();
  checkStartupUpdate();
}

function closeUpdatePrompt() {
  els.updatePromptModal.classList.add("hidden");
}

els.updateLaterBtn.onclick = closeUpdatePrompt;
els.updateDismissBtn.onclick = closeUpdatePrompt;

async function checkStartupUpdate() {
  try {
    const info = await invoke("cmd_check_github_update");
    state.ghUpdate = info;
    if (info.update_available && info.asset_url && info.asset_name) {
      els.updatePromptSubtitle.textContent = `${info.current_version} → ${info.latest_version}`;
      els.updatePromptMsg.textContent = `New version ${info.latest_version} is available on GitHub. Do you want to download and install the update now?`;
      els.updatePromptModal.classList.remove("hidden");
      els.updateNowBtn.onclick = async () => {
        els.updateNowBtn.disabled = true;
        els.updateNowBtn.textContent = "Downloading...";
        try {
          await invoke("cmd_install_github_update", {
            assetUrl: info.asset_url,
            assetName: info.asset_name,
          });
          closeUpdatePrompt();
        } catch (err) {
          els.updatePromptMsg.textContent = `Update failed: ${err}`;
          els.updateNowBtn.disabled = false;
          els.updateNowBtn.textContent = "Update Now";
        }
      };
    }
  } catch (_) {}
}

init().catch((err) => {
  console.error("Init failed:", err);
});
