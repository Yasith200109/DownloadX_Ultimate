# DownloadX Ultimate

A Windows-first download manager with a Rust HTTP/segmented transfer engine, a modern desktop experience, and a roadmap for browser integration and advanced transfer workflows.

> Status: **Early development / M2 segmented HTTP reliability.** See the roadmap for implemented, pending and unverified features.

## Product direction

- IDM-inspired download workflows: queues, scheduler, categories, pause/resume, retry, speed limits, and browser capture.
- Plexo-inspired transfer intelligence: adaptive concurrency, shared chunk scheduling, slow-transfer recovery, and (later) independent multi-network routing.
- A premium desktop UI with live transfer telemetry and an extensible module architecture.

## Technology

- **Desktop shell:** Tauri 2
- **Core engine:** Rust
- **Frontend:** React + TypeScript + Vite
- **Persistence:** SQLite (planned)
- **Browser integration:** Chromium and Firefox extensions (planned)

## Repository layout

```text
crates/
  downloadx-core/    Transfer-domain types and engine contracts
src-tauri/           Tauri desktop application
src/                 React desktop UI
docs/                Architecture and delivery plan
```

## Development

Requirements: Rust stable, Node.js LTS, npm, and the platform prerequisites for Tauri 2.

```bash
npm install
npm run tauri dev
```

Build a frontend bundle:

```bash
npm run build
```

## Engineering principles

1. Never report a transfer as complete before verification and durable finalization.
2. Resume only when the remote resource validator/range semantics permit it.
3. Bound concurrency, retries, memory, disk pressure, and per-host load.
4. Treat browser cookies and credentials as secrets; never log them.
5. Measure throughput and stability with reproducible benchmarks.
6. Keep UI state derived from the engine; do not let presentation code own transfer logic.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and [docs/ROADMAP.md](docs/ROADMAP.md).

## Licensing

A license will be selected and added before the first distributable release. Third-party dependencies and any imported code must retain their respective license notices.
