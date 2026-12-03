# Development status

## Current milestone: M2 — Segmented HTTP reliability

### Implemented and CI-verified baseline (Windows CI #55 and #56, commit `8014292`)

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
- Durable segmented resume: versioned resource manifest and per-segment completion markers retain fully synced segments across pause/process interruption; exact-size and manifest checks reject incomplete or stale files.
- Restart-boundary recovery integration test reuses completed segments after in-memory resume state is discarded.
- Live segmented transfer byte count, progress fraction and throughput are streamed into the download summary; telemetry is persisted periodically.

### Implemented after the verified baseline; CI verification pending

- Transient segmented HTTP overload responses (429/5xx) retry up to three attempts; bounded Retry-After delta-seconds (maximum 60 seconds) are honored with cancellation-aware waits.
- Local HTTP integration test simulates HTTP 503 with Retry-After followed by a successful 206 range response.
- Per-transfer adaptive ramp-up begins with up to two workers, adds one slot after each completed segment, and freezes further growth when the server returns a transient overload response.
- Process-wide semaphore caps aggregate in-flight segmented requests at 16 across concurrent downloads.

### Latest verification

- Windows CI runs #55 and #56 passed on commit `8014292`: frontend build, Rust workspace tests, Windows desktop build and installer artifact upload.
- Run #57 found a Rust type mismatch in the retry backoff attempt counter. The mismatch was corrected in commit `1c58338`.
- Runs #63–#66 are still in progress; run #66 targets the latest head `1dcbd02`. The retry, integration-test, shared-budget and adaptive-ramp-up changes are not considered verified until the latest-head run passes.
- The installer artifact from a successful CI run is a test artifact, not a final stable release.

### Known limitations / next work

- Live connection downshift on overload, slow-tail rescheduling, shared work queue and disk backpressure are not implemented.
- Retry-After HTTP-date values currently fall back to bounded exponential backoff; delta-seconds are supported.
- Per-interface network binding, multi-uplink routing and failover are not implemented.
- Browser extensions/native messaging, media downloads (yt-dlp/FFmpeg, HLS/DASH), torrent/NZB, queues/scheduler and site grabber are not implemented.
- Installer artifact generation is automated in CI, but the installer has not yet completed a clean-install / upgrade / uninstall validation cycle.
- Security/dependency/license review and long-running stress testing remain.
- A final stable GitHub Release has not been published.

Features are considered complete only after implementation, automated tests and current-head CI verification.
