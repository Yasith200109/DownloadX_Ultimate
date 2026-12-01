# M1 — First HTTP transfer

## Implemented in the current foundation

- Accept HTTP and HTTPS URLs only.
- Derive a safe filename from the URL path.
- Create the destination directory when it does not exist.
- Refuse to overwrite a file already present at the destination.
- Stream response bytes into a unique temporary file.
- Update byte count, estimated throughput, and progress in the in-memory task list.
- Flush and sync the temporary file before finalization.
- Check Content-Length when the server provides it.
- Rename the temporary file to its final name only after a successful transfer.
- Surface live task state through the desktop command bridge; the UI refreshes the list periodically.

## Current limitations

This is the first single-stream HTTP implementation, not IDM parity yet. Pause/resume, cancel, persisted task state, ETag/Last-Modified resume validation, segmented ranges, adaptive concurrency, retry policy, folder picker, browser integration, and checksum verification are not implemented in this milestone.

## Next work

1. Add cancellation tokens and safe pause/resume semantics.
2. Persist task metadata and recover interrupted temporary files.
3. Add HTTP validators and range capability probing.
4. Add a tested segmented scheduler only after the single-stream path is stable.
5. Build a local test HTTP server that simulates redirects, missing Content-Length, truncated bodies, server errors, and interrupted connections.