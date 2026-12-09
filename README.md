<div align="center">

<img src="ui/icon.png" alt="LSD Icon" width="96" />

# LSD — Live Stream Downloader

**Play any live stream, mark `IN` / `OUT` on the DVR timeline, and slice exact 2–3 minute clips.**

*Created by **Golam Mowla***

[![Latest Release](https://img.shields.io/github/v/release/golam-mowla/LSD-live-stream-downloader?style=for-the-badge&color=2563eb)](https://github.com/golam-mowla/LSD-live-stream-downloader/releases/latest)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11-0f172a?style=for-the-badge)](https://github.com/golam-mowla/LSD-live-stream-downloader/releases/latest)
[![Built With Rust](https://img.shields.io/badge/Built%20With-Rust-ea580c?style=for-the-badge)](https://github.com/golam-mowla/LSD-live-stream-downloader)

[⬇️ **Download Latest Release**](https://github.com/golam-mowla/LSD-live-stream-downloader/releases/latest) • [🐛 **Report Issue**](https://github.com/golam-mowla/LSD-live-stream-downloader/issues)

</div>

---

## ✨ Key Features

| Feature | Description |
| :--- | :--- |
| 🎥 **Built-in Live Player** | Watch YouTube Live (DVR), Kick, Twitch, Facebook, X/Twitter, Instagram & VODs directly inside the app |
| ✂️ **Visual Timeline Scrubber** | Click anywhere on the timeline to scrub, mark **Start `[I]`** & **End `[O]`**, and preview your cut |
| ⚡ **Quick 2–3 Min Clips** | One-click **`+2 min`** / **`+3 min`** presets or **Auto-Split** long ranges into 2–3 min chunks |
| 📦 **Batch Queue & Progress** | Queue multiple timestamps and track real-time `%`, MB, fragment count, speed & ETA |
| 🎨 **Light / Night / System** | Switch themes anytime from the header or Settings |
| 🔄 **Built-in Updater** | Download/update `yt-dlp`, `FFmpeg`, `Deno`, and LSD itself from GitHub right inside **Settings** |

---

## 🌐 Supported Live Platforms

- **YouTube Live** — Full DVR timeline slicing (even while live!)
- **Kick** — Automatic ongoing live VOD resolution (`00:00:00` → live)
- **Twitch** — Automatic ongoing live VOD resolution (`00:00:00` → live)
- **Facebook Live / X (Twitter) / Instagram Live / TikTok** — Direct HLS playback & slicing (with optional browser cookies)

---

<details>
<summary>⌨️ <b>Keyboard Shortcuts (Click to expand)</b></summary>

| Key | Action |
| :--- | :--- |
| `I` | Mark **Start** at current playhead |
| `O` | Mark **End** at current playhead |
| `P` | **Preview** marked cut (`Start` → `End`) |
| `Space` | Play / Pause |
| `←` / `→` | Seek `-5s` / `+5s` |

</details>

<details>
<summary>🛠️ <b>Build from Source (Click to expand)</b></summary>

```powershell
git clone https://github.com/golam-mowla/LSD-live-stream-downloader.git
cd LSD-live-stream-downloader\src-tauri
cargo test
cargo build --release
```

</details>
