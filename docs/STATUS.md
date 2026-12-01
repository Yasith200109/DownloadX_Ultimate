# Development status

## Current milestone: M0 — Foundation

The repository now contains:
- Tauri 2 desktop application shell.
- React + TypeScript dashboard foundation with a dark premium visual system.
- Rust transfer-domain types and a small unit test.
- Architecture and staged implementation roadmap.
- Windows GitHub Actions workflow for frontend build, Rust tests, and desktop packaging.

## Not implemented yet

The dashboard is currently a visual foundation. It does not start real downloads yet. HTTP transfer execution, persistence, pause/resume, segmented downloading, browser extensions, media extraction, torrents, and multi-network routing remain roadmap items.

## Next engineering milestone

Implement a reliable single-stream HTTP transfer with URL validation, safe temporary-file handling, progress events, pause/cancel semantics, and integration tests before introducing parallel range downloads.