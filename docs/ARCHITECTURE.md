# DownloadX Ultimate — Architecture

Windows-first desktop application. The UI is a client of the engine; it must never implement transfer policy itself. The engine owns transfer state, scheduling, retries, persistence, and finalization.

## Layers
1. Tauri 2 desktop shell: window lifecycle, notifications, system tray, safe IPC boundary.
2. React/TypeScript presentation: dashboard, transfer list, queue controls, settings, telemetry.
3. Application service: validates user actions and coordinates engine, storage, and events.
4. Rust transfer engine: HTTP transport, range planning, chunk scheduler, adaptive concurrency, retries, integrity, resume.
5. Platform adapters: Windows network interface binding, filesystem operations, browser native messaging.
6. SQLite persistence, migrations, and crash recovery (planned).

## Engine invariants
- Commit progress only after the corresponding file write succeeds.
- Concurrent writes target disjoint, validated ranges.
- Resume only when remote validators and range semantics permit it; otherwise restart safely.
- Retries use bounded exponential backoff and respect Retry-After.
- Hedged requests are bounded, cancelled when redundant, and disabled under disk backpressure.
- Mark complete only after ranges reconcile, file length is checked, and configured integrity checks pass.
- Enforce per-host and global concurrency centrally.
- Never log cookies, credentials, signed URLs, or proxy secrets.

## Multi-network
Bandwidth aggregation requires independent upstream connections and per-socket/interface binding. Wi-Fi and Ethernet connected to the same upstream router do not create extra ISP bandwidth. This is a Windows-specific engineering milestone, not a UI-only feature.

Current implementation: the desktop shell and dashboard are connected to a Rust HTTP/HTTPS single-stream transfer engine. Transfers stream into unique temporary files, update live progress, validate Content-Length when supplied, sync to disk, and atomically finalize without overwriting an existing destination. Active transfers can be cancelled during connection setup or streaming; incomplete temporary files are removed. Download metadata is currently held in memory only.

Not yet implemented: pause/resume, persistent history, segmented/multi-connection transfers, browser integration, and multi-interface routing. These remain separate milestones and must not be represented as available features.
