# DownloadX Ultimate — Roadmap
A feature is complete only when implemented, automatically tested, and documented.

## M0 — Foundation
- [x] Tauri 2 + React + TypeScript workspace
- [x] Rust transfer-domain crate
- [x] Initial dashboard shell and visual design system
- [ ] Windows CI build and first runnable artifact
- [ ] Architecture decisions and license selection

## M1 — Reliable HTTP downloads
- [ ] URL validation and safe destination selection
- [ ] Server capability probing and range fallbacks
- [ ] Single-stream HTTP transfer
- [ ] Temporary-file and atomic-finalization flow
- [ ] Pause, resume, cancel
- [ ] ETag / Last-Modified validation
- [ ] Retry policy, timeouts, redirect handling
- [ ] Integration tests against controllable local HTTP server

## M2 — Segmented and adaptive engine
- [ ] Strict Content-Range validation
- [ ] Shared work queue and adaptive stream controller
- [ ] Per-host and global connection budgets
- [ ] Slow-chunk detection and bounded hedging
- [ ] Disk backpressure monitoring and crash-safe persistence
- [ ] Benchmarks at 1 / 2 / 4 / 8 / 16 / 32 connections

## M3 — IDM-style workflows
- [ ] Categories, queues, priorities and batch imports
- [ ] Scheduler, speed limits and post-download actions
- [ ] Clipboard monitoring and drag/drop URL capture
- [ ] Chrome, Edge and Firefox extensions
- [ ] Native messaging host and authenticated browser hand-off
- [ ] Proxy, cookies, credentials and per-site rules

## M4 — Plexo-inspired network intelligence
- [ ] Interface discovery and live telemetry
- [ ] Per-interface routing / socket binding on Windows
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

Release gates: no known data-loss or silent-corruption bugs; resume tests cover changed resources, missing range support, expired links, and process interruption; benchmarks report median/p95 throughput, completion time, retry bytes, CPU/RAM, and disk latency; installer tested on clean Windows 10/11 x64 machines.
