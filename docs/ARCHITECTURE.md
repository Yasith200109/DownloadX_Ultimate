# DownloadX Ultimate — Architecture

Windows-first desktop application. The UI is a client of the engine; it must never implement transfer policy itself. The engine owns transfer state, scheduling, retries, persistence, and finalization.

## Layers
1. Tauri 2 desktop shell: window lifecycle, notifications, system tray, safe IPC boundary.
2. React/TypeScript presentation: dashboard, transfer list, queue controls, settings, telemetry.
3. Application service: validates user actions and coordinates engine, storage, and events.
4. Rust transfer engine: HTTP transport, range planning, chunk scheduler, adaptive concurrency, retries, integrity, resume.
5. Platform adapters: Windows network discovery and (future) per-socket interface binding, filesystem operations, browser native messaging.
6. SQLite persistence: local history, transfer snapshots, and startup recovery.

## Engine invariants
- Commit progress only after the corresponding file write succeeds.
- Concurrent writes target disjoint, validated ranges.
- Resume only when remote validators and range semantics permit it; otherwise restart safely.
- Retries use bounded backoff and respect Retry-After.
- Hedged requests are bounded, cancelled when redundant, and disabled under disk backpressure.
- Mark complete only after ranges reconcile, file length is checked, and configured integrity checks pass.
- Enforce per-host and global concurrency centrally.
- Never log cookies, credentials, signed URLs, or proxy secrets.

## Multi-network
Bandwidth aggregation requires independent upstream connections and per-socket/interface binding. Wi-Fi and Ethernet connected to the same upstream router do not create extra ISP bandwidth. This is a Windows-specific engineering milestone, not a UI-only feature.

## Current implementation
The desktop shell and dashboard are connected to a Rust HTTP/HTTPS transfer engine with validator-aware pause/resume, concurrent segmented transfers, durable segment recovery, bounded transient retries, and a process-wide segment budget. Transfers use temporary files, strict range validation, and safe finalization without overwriting an existing destination. Windows network adapter discovery is exposed as a read-only Tauri command and reports interface type, status, addresses, gateways, route metrics, interface indices, and link speeds. New downloads can optionally bind to a local source IP through Reqwest; this is not deterministic interface-index pinning. A separate Windows helper applies the IPv4/IPv6 Winsock interface-index options to an existing socket, and Windows CI verifies those options can be set and read back on live sockets. The helper is not yet used by Reqwest, and actual egress routing has not been verified.

## Not yet implemented
Deterministic Windows interface-index binding in the HTTP transfer engine, multi-uplink scheduling, browser integration, media-stream downloading, queues and scheduling, site crawling, torrent support, hard process-kill recovery testing, and production release validation remain future milestones.

Pause/resume, segmented transfers, browser integration, and multi-interface routing must be described according to their actual implementation state; do not present planned features as available.
