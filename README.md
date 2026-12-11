<p align="center">
  <img src="ui/icon.png" width="96" alt="LSD icon" />
</p>

<h1 align="center">LSD — Live Stream Downloader</h1>

<p align="center">
  <b>Play any live stream, mark <code>IN</code> / <code>OUT</code> on the DVR timeline, and slice exact 2–3 minute clips.</b><br/>
  <i>Created by Golam Mowla</i>
</p>

<p align="center">
  <a href="https://github.com/golam-mowla/LSD-live-stream-downloader/releases/latest"><img alt="Latest Release" src="https://img.shields.io/github/v/release/golam-mowla/LSD-live-stream-downloader?style=for-the-badge&color=2563eb"></a>
  <img alt="Platform" src="https://img.shields.io/badge/Platform-Windows%2010%2F11-0f172a?style=for-the-badge">
  <img alt="Built with Rust" src="https://img.shields.io/badge/Built%20With-Rust-ea580c?style=for-the-badge">
</p>

<p align="center">
  <a href="https://github.com/golam-mowla/LSD-live-stream-downloader/releases/latest"><b>⬇️ Download Latest Release</b></a> •
  <a href="https://github.com/golam-mowla/LSD-live-stream-downloader/issues"><b>🐛 Report Issue</b></a>
</p>

---

## 🎬 Demo

<!-- TODO: record a 10–20 s GIF and save it as docs/demo.gif -->
![LSD demo](docs/demo.gif)

## 🖼️ Screenshots

<!-- TODO: add real screenshots to docs/ and keep these filenames -->
| Load a stream | Mark IN / OUT | Batch queue |
| :---: | :---: | :---: |
| ![Load a stream](docs/screenshot-load.png) | ![Mark IN and OUT](docs/screenshot-timeline.png) | ![Batch queue](docs/screenshot-queue.png) |

---

## ✨ Key Features

| Feature | Description |
| ------- | ----------- |
| 🎥 **Built-in Live Player** | Watch YouTube Live (DVR), Kick, Twitch, Facebook, X/Twitter, Instagram & VODs directly inside the app |
| ✂️ **Visual Timeline Scrubber** | Click anywhere on the timeline to scrub, mark **Start `[I]`** & **End `[O]`**, and preview your cut |
| ⚡ **Quick 2–3 Min Clips** | One-click **`+2 min`** / **`+3 min`** presets or **Auto-Split Chunks** for long ranges |
| 📦 **Batch Queue & Progress** | Queue multiple timestamps and track real-time `%`, MB, fragment count, speed & ETA |
| 🎨 **Light / Night / System** | Switch themes anytime from the header or **Settings & Updates** |
| 🔄 **Built-in Updater** | Download/update `yt-dlp`, `FFmpeg + FFprobe`, `Deno`, and LSD itself from GitHub right inside **Settings & Updates** |

## 🌐 Supported Live Platforms

- **YouTube Live** — Full DVR timeline slicing (even while live!)
- **Kick** — Automatic ongoing live VOD resolution (`00:00:00` → live)
- **Twitch** — Automatic ongoing live VOD resolution (`00:00:00` → live)
- **Facebook Live / X (Twitter) / Instagram Live / TikTok** — Direct HLS playback & slicing (with optional **Cookies (FB / IG / X)**)

---

## 📥 Installation

**Requirements:** Windows 10 or 11 (64-bit) and an internet connection.

1. Open the [latest release](https://github.com/golam-mowla/LSD-live-stream-downloader/releases/latest).
2. Download **`LSD-v*-x64-setup.exe`** (Windows installer) or **`LSD-v*-win64.zip`** (portable archive) from the **Assets** list.
3. Run the installer (or extract the ZIP and run `lsd-live-stream-downloader.exe`). If Windows SmartScreen warns about an unrecognized app, that is common for small unsigned open-source apps — verify you downloaded it from this repository's Releases page before continuing.
4. On first launch, open **Settings & Updates** and click **Download / Update All** to install `yt-dlp`, `FFmpeg + FFprobe`, and `Deno`.

## 🚀 Quick Start

1. Paste a stream or VOD link and press **Load Stream** (or Enter).
2. Play or scrub to where your clip should begin and press **Mark Start [I]** (or **`I`**).
3. Move to where it should end and press **Mark End [O]** (or **`O`**, or use **+2 min** / **+3 min**).
4. Press **Preview Cut [P]** (or **`P`**) to preview the cut.
5. Click **Download Clip Now**, or click **+ Add to Queue** followed by **Download All**. Use **Auto-Split Chunks** for long ranges.

### ⌨️ Keyboard Shortcuts

| Key | Action |
| --- | ------ |
| `I` | Mark **Start** at current playhead |
| `O` | Mark **End** at current playhead |
| `P` | **Preview** marked cut (`Start` → `End`) |
| `Space` | Play / Pause |
| `←` / `→` | Seek `-5s` / `+5s` |

---

## 🛠️ Troubleshooting

<details>
<summary><b>The app says a tool is missing or a download fails</b></summary>

Open **Settings & Updates** and click **Download / Update All** (or update `yt-dlp Engine`, `FFmpeg + FFprobe`, and `Deno JS Runtime` individually). Sites change often, so an outdated `yt-dlp` is the most common cause of extraction errors. Update it first, then try again.
</details>

<details>
<summary><b>Facebook, X, Instagram or TikTok won't load</b></summary>

These platforms may require you to be signed in. Pick your browser in **Cookies (FB / IG / X)** (`Chrome`, `Edge`, or `Firefox`) so LSD can pass your browser's cookies to `yt-dlp`, make sure you are logged in to that site in that browser, then click **Load Stream** again. If it still fails, close the browser and try again, since some browsers lock their cookie store while open.
</details>

<details>
<summary><b>Kick: "does not have an ongoing DVR/VOD recording enabled"</b></summary>

This means the channel's live stream has no VOD being recorded, so only the live edge is available. Use **Record 3 min From Right Now (Live Edge)** instead of marking earlier timestamps.
</details>

<details>
<summary><b>Kick or Twitch timeline stops growing</b></summary>

Press **● LIVE** to jump to the newest position, or click **Load Stream** again. If it keeps happening, update the app and `yt-dlp`, then [open an issue](https://github.com/golam-mowla/LSD-live-stream-downloader/issues) with the stream platform and what you saw.
</details>

<details>
<summary><b>A clip downloaded but is a few seconds off</b></summary>

Enable **Frame-accurate cut (re-encode)** before downloading or queueing the clip. It is slower because the clip is re-encoded for exact cut points.
</details>

<details>
<summary><b>Still stuck?</b></summary>

[Open an issue](https://github.com/golam-mowla/LSD-live-stream-downloader/issues) and include: LSD version (shown in the header), the platform, whether the stream was live or a VOD, and the error text shown in the app.
</details>

---

## ⚖️ Responsible Use

LSD is a tool for clipping content you have the right to use — for example your own streams, content you have permission to clip, or material covered by a license or fair-use rules where you live.

- Respect creators' rights. Don't re-upload someone else's content without their permission, and credit the creator where appropriate.
- Follow each platform's Terms of Service. Some platforms restrict downloading.
- You are responsible for how you use the clips you create. The author is not responsible for misuse.

---

## 🧱 Build from Source

```powershell
git clone https://github.com/golam-mowla/LSD-live-stream-downloader.git
cd LSD-live-stream-downloader\src-tauri
cargo test
cargo build --release
```

## 📄 License

[MIT](LICENSE) © Golam Mowla
