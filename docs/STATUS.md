# Development status

## Current milestone: M1 — Reliable HTTP downloads

Implemented and covered by the current CI suite:
- Tauri 2 desktop shell and React + TypeScript dashboard.
- Rust single-stream HTTP/HTTPS transfer with safe temporary-file finalization.
- URL validation, safe filenames, cancellation and SQLite download history.
- Startup recovery marks active transfers as interrupted.
- Link capability probe uses a real `Range: bytes=0-0` request and only trusts a valid `206 Partial Content` plus `Content-Range` as proof of range support.
- Probe returns the final redirect URL, filename, resource length, ETag and Last-Modified validator where available.
- Add Download dialog includes a link inspection action and displays the verified range capability result.

Latest verified CI: Windows frontend build, Rust workspace tests, desktop application build and installer artifact upload all passed in workflow run #24.

Implemented in the current development branch (pending CI and integration verification):
- Pause action cancels the active stream while flushing and syncing the partial file.
- Resume action restores the saved source URL and sends a byte-range request from the partial file size.
- Resume requests use If-Range with the saved ETag or Last-Modified validator.
- A resumed response must be 206 with a parseable Content-Range starting at the exact local offset; a 200 response safely restarts from byte zero rather than appending.
- Paused partial files are retained; the UI exposes Pause and Resume actions. Startup still recovers active transfers as Interrupted, which can be resumed when the partial file and saved metadata are present.
- Recoverable transfer errors now retain the `.part` file, and Failed items expose a retry/resume action. Explicit user cancellation removes partial data.
- Explicit cancellation clears a pending pause marker to avoid misclassifying a cancel as a pause.
- Legacy download-history JSON without resume metadata has a backward-compatibility deserialization test.

Not implemented yet:
- Automated end-to-end tests for pause/resume, validator changes and process restart.
- Segmented downloads and adaptive connection scheduling.
- Browser extensions, media/site grabbers, torrent support and network-interface routing.

The link probe is a capability check only; it does not yet change the transfer engine's download strategy. Features are marked complete only after implementation, automated tests and documentation.
