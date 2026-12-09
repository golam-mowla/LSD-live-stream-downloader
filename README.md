# LSD — Live Stream Downloader

A desktop live stream & VOD timestamp clipper built with **Rust** and **Tauri 2**, supporting **YouTube Live (DVR)**, **Kick (ongoing live VOD)**, **Twitch (ongoing live VOD)**, and standard VODs.

## Planned Features
- Embedded live player with scrubbable full-stream DVR timeline (`00:00:00` → live edge)
- Interactive range scrubber with `IN` / `OUT` markers, `+2m` / `+3m` quick cuts, and clip preview
- Auto-split long ranges into 2–3 minute clips
- Batch clip queue with real-time fragment / FFmpeg download progress, speed, and ETA
- Fast stream-copy cuts and optional frame-accurate re-encoding
