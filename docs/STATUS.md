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
- Fresh downloads automatically use segmented mode only when the probe confirms range support, known size (at least 2 MiB) and a stable validator.
- Live segmented transfer byte count, progress fraction and throughput are now streamed into the download summary; telemetry is persisted periodically.
- Automated local HTTP integration tests cover full downloads, validated resume, validator changes, concurrent range requests, exact assembled content and progress callback totals.

### Latest verification

The last fully green Windows CI run before live segmented telemetry was run #49 on commit `9ce2a01`. The telemetry change is committed on the development branch as `bf101d6`; its CI run is pending verification. Do not treat the new change as verified until that run passes.

### Known limitations / next work

- Segmented pause/resume does not yet persist completed segment maps; pausing a segmented transfer currently discards its temporary segments and restarts safely from zero on resume.
- Adaptive connection count is not implemented; segmented mode currently requests up to 8 connections.
- Per-interface network binding, multi-uplink routing and failover are not implemented.
- Browser extensions/native messaging, media downloads (yt-dlp/FFmpeg, HLS/DASH), torrent/NZB, queues/scheduler and site grabber are not implemented.
- Installer artifact generation is automated in CI, but the installer has not yet completed a clean-install / upgrade / uninstall validation cycle.
- A final stable GitHub Release has not been published.

Features are considered complete only after implementation, automated tests and current CI verification.
