# Development status

## Current milestone: M1 — Reliable HTTP downloads

### Implemented and CI-verified on the development branch

- Tauri 2 desktop shell with React + TypeScript dashboard.
- HTTP/HTTPS single-stream transfers with safe temporary-file finalization.
- URL validation, safe filenames, cancellation and SQLite download history.
- Startup recovery marks active transfers as interrupted.
- HTTP capability probe verifies byte ranges with a real `Range: bytes=0-0` request and a valid `206 Partial Content` / `Content-Range` response.
- Validator-aware single-stream pause/resume using ETag or Last-Modified and strict Content-Range validation.
- Recoverable single-stream failures retain partial data; explicit cancellation removes it.
- Segmented range planning with bounded connection counts, exact range validation, stable-validator checks and balanced contiguous ranges.
- Concurrent segmented HTTP transfers with per-segment retries, sibling cancellation, temporary-file cleanup and ordered assembly.
- Transient segmented HTTP overload responses (429/5xx) now retry up to three attempts and honor bounded Retry-After delta-seconds (maximum 60 seconds); cancellation remains responsive during waits.
- Fresh downloads automatically use segmented mode only when the probe confirms range support, known size (at least 2 MiB) and a stable validator.
- Live segmented transfer byte count, progress fraction and throughput are streamed into the download summary; telemetry is persisted periodically.
- Automated local HTTP integration tests cover full downloads, validated single-stream resume, validator changes, concurrent range requests, exact assembled content, progress totals and reuse of previously completed segments.

### Latest verification

Windows CI run #54 on commit `6e77e8e` passed frontend build, Rust workspace tests, Windows desktop build and installer artifact upload. The durable segmented-resume implementation is the next change and must pass a new CI run before being considered verified.

### Known limitations / next work

- Segmented pause/resume implementation added: a versioned resource manifest and durable per-segment completion markers retain fully synced segments across pause/process interruption; exact-size and manifest checks reject incomplete or stale files. Explicit cancellation removes retained state. New recovery tests are included, but this change is not yet CI-verified.
- Adaptive connection count and shared dynamic work scheduling are not implemented; segmented mode currently requests up to 8 connections. Retry-After HTTP-date values currently fall back to bounded exponential backoff; delta-seconds are supported.
- Per-interface network binding, multi-uplink routing and failover are not implemented.
- Browser extensions/native messaging, media downloads (yt-dlp/FFmpeg, HLS/DASH), torrent/NZB, queues/scheduler and site grabber are not implemented.
- Installer artifact generation is automated in CI, but the installer has not yet completed a clean-install / upgrade / uninstall validation cycle.
- A final stable GitHub Release has not been published.

Features are considered complete only after implementation, automated tests and current CI verification.
