# DownloadX Ultimate — Roadmap
A feature is complete only when implemented, automatically tested, and documented.

## M0 — Foundation
- [x] Tauri 2 + React + TypeScript workspace
- [x] Rust transfer-domain crate
- [x] Initial dashboard shell and visual design system
- [x] Windows CI build and runnable installer artifact
- [x] Architecture decisions documented

## M1 — Reliable HTTP downloads
- [x] URL validation and safe destination selection
- [x] Single-stream HTTP transfer
- [x] Temporary-file and finalization flow
- [x] Cancel during connection and transfer
- [x] SQLite download history and startup interruption recovery
- [x] HTTP capability probe with verified byte-range response and redirect metadata
- [x] UI integration for link inspection
- [x] Pause, resume with retained partial files (initial HTTP implementation)
- [x] ETag / Last-Modified validation before continuation (If-Range + response checks)
- [ ] Crash-recovery end-to-end test with a real partial file and server
- [x] Preserve partial files after recoverable failures and allow retry/resume from Failed state
- [x] Explicit cancel clears a pending pause request before cancelling
- [x] Bounded retry for transient segmented 429/5xx responses with Retry-After delta-seconds support and cancellation-aware waits
- [ ] Retry policy for single-stream transfers and explicit redirect handling
- [x] Parse both delta-seconds and HTTP-date Retry-After values for segmented transient retries (60-second cap)
- [x] Integration tests against controllable local HTTP server

## M2 — Segmented and adaptive engine
- [x] Balanced segment planner with bounded 1–128 connection planning
- [x] Strict per-segment Content-Range, size and resource-validator checks
- [x] Concurrent segment workers with bounded retries and backoff
- [x] Durable segment manifest and per-segment completion markers for pause/process recovery
- [x] Restart-boundary integration test: durable manifest + completed segment survive loss of in-memory state; resumed transfer fetches only missing ranges and verifies the assembled bytes
- [ ] Hard process-kill test in a separate helper process, including recovery after OS-level termination
- [x] Retry transient 429/5xx segment responses (bounded 3 attempts; Retry-After delta-seconds capped at 60 seconds)
- [x] Integration test: HTTP 503 with Retry-After followed by successful 206 response
- [x] Atomic segment merge and final size verification
- [x] Live aggregate byte/progress/throughput telemetry for active segments
- [x] Per-transfer adaptive ramp-up: begin with up to two workers, add one slot after each completed segment, and freeze growth when the server returns a transient overload response
- [ ] Shared work queue with live downshift/slow-tail handling and disk backpressure
- [x] Process-wide segmented connection budget (16 in-flight segment requests shared across concurrent downloads)
- [ ] Per-host adaptive connection budgets
- [ ] Slow-chunk detection and bounded hedging
- [ ] Disk backpressure monitoring
- [ ] Benchmarks at 1 / 2 / 4 / 8 / 16 / 32 connections

## M3 — IDM-style workflows
- [ ] Categories, queues, priorities and batch imports
- [ ] Scheduler, speed limits and post-download actions
- [ ] Clipboard monitoring and drag/drop URL capture
- [ ] Chrome, Edge and Firefox extensions
- [ ] Native messaging host and authenticated browser hand-off
- [ ] Proxy, cookies, credentials and per-site rules

## M4 — Plexo-inspired network intelligence
- [x] Windows network adapter discovery API (read-only snapshot; Windows CI build verified)
- [ ] Periodic interface refresh and change notifications
- [x] IPv4 + IPv6 interface-index mapping (GUID-matched IPv4 `IfIndex` via `GetAdaptersAddresses`)
- [ ] Per-interface routing / socket binding on Windows (Winsock option helper added; HTTP connector integration and egress verification pending)
- [ ] Independent-uplink multi-network scheduler
- [ ] Per-network limits and failover tests

## M5 — Advanced modules
- [ ] Supported media stream detection and quality selection
- [ ] Scoped site crawler with depth and file-type controls
- [ ] Torrent protocol integration
- [ ] Optional NZB/Usenet integration
- [ ] Archive preview and checksum verification

## M6 — Production polish
- [ ] SQLite migrations and backup/restore
- [ ] Windows MSI / NSIS installer and updater
- [ ] Accessibility, keyboard navigation, localization
- [ ] Security and dependency/license audit
- [ ] Long-running stress tests and release checklist

Release gates: no known data-loss or silent-corruption bugs; resume tests cover changed resources, missing range support, expired links and process interruption; benchmarks report median/p95 throughput, completion time, retry bytes, CPU/RAM and disk latency; installer tested on clean Windows 10/11 x64 machines.


### M4.2 — Per-transfer source address binding

- Added an optional network-source IP selector to the new-download flow.
- Persisted the selected local source IP with download history so resume uses the same source address.
- Reused one source-bound Reqwest client across segmented and single-stream requests.
- This is source-IP binding, not guaranteed Windows interface-index pinning or multi-ISP bandwidth aggregation. Actual egress verification and a custom Winsock connector remain pending.
