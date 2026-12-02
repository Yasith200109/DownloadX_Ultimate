//! Strict byte-range planning and response validation for the segmented engine.
//!
//! These primitives deliberately reject ambiguous ranges and weak/missing
//! resource validators before a caller is allowed to combine segment files.
use reqwest::{header::{HeaderMap, CONTENT_LENGTH, CONTENT_RANGE, ETAG, LAST_MODIFIED}, StatusCode};

pub const MAX_CONNECTIONS: u16 = 128;
pub const MIN_SEGMENT_SIZE: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentRange {
    pub index: u16,
    pub start: u64,
    pub end: u64,
}

impl SegmentRange {
    pub fn len(self) -> u64 {
        self.end - self.start + 1
    }

    pub fn range_header(self) -> String {
        format!("bytes={}-{}", self.start, self.end)
    }
}

/// Split a known-size resource into balanced, non-overlapping inclusive ranges.
/// Small files stay single-stream; the requested connection count is bounded.
pub fn plan_segments(total_bytes: u64, requested_connections: u16) -> Result<Vec<SegmentRange>, String> {
    if total_bytes == 0 {
        return Err("Cannot segment an empty or unknown-size resource.".into());
    }
    if requested_connections == 0 {
        return Err("At least one download connection is required.".into());
    }

    let requested = requested_connections.min(MAX_CONNECTIONS);
    let useful_segments = total_bytes.div_ceil(MIN_SEGMENT_SIZE).max(1);
    let count = u64::from(requested).min(useful_segments).min(total_bytes);
    let base = total_bytes / count;
    let remainder = total_bytes % count;
    let mut start = 0u64;
    let mut ranges = Vec::with_capacity(count as usize);

    for index in 0..count {
        let length = base + if index < remainder { 1 } else { 0 };
        let end = start + length - 1;
        ranges.push(SegmentRange { index: index as u16, start, end });
        start = end + 1;
    }

    debug_assert_eq!(start, total_bytes);
    Ok(ranges)
}

fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let value = value.trim().strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let start = start.parse().ok()?;
    let end = end.parse().ok()?;
    let total = total.parse().ok()?;
    if start > end || end >= total {
        return None;
    }
    Some((start, end, total))
}

fn header_text<'a>(headers: &'a HeaderMap, name: reqwest::header::HeaderName) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

/// Validate the status, exact inclusive range, total size, body length and
/// resource validator before accepting a segment response.
pub fn validate_segment_response(
    status: StatusCode,
    headers: &HeaderMap,
    segment: SegmentRange,
    expected_total: u64,
    expected_etag: Option<&str>,
    expected_last_modified: Option<&str>,
) -> Result<(), String> {
    if status != StatusCode::PARTIAL_CONTENT {
        return Err(format!("Segment {} expected HTTP 206, received {}.", segment.index, status.as_u16()));
    }

    let raw_range = header_text(headers, CONTENT_RANGE)
        .ok_or_else(|| format!("Segment {} omitted Content-Range.", segment.index))?;
    let (start, end, total) = parse_content_range(raw_range)
        .ok_or_else(|| format!("Segment {} returned an invalid Content-Range.", segment.index))?;
    if start != segment.start || end != segment.end || total != expected_total {
        return Err(format!("Segment {} returned bytes {start}-{end}/{total}; expected {}-{}/{}.", segment.index, segment.start, segment.end, expected_total));
    }

    if let Some(raw_length) = header_text(headers, CONTENT_LENGTH) {
        let length: u64 = raw_length.parse()
            .map_err(|_| format!("Segment {} returned an invalid Content-Length.", segment.index))?;
        if length != segment.len() {
            return Err(format!("Segment {} length mismatch: expected {}, received {length}.", segment.index, segment.len()));
        }
    }

    if let Some(expected) = expected_etag {
        let actual = header_text(headers, ETAG)
            .ok_or_else(|| format!("Segment {} omitted the saved ETag.", segment.index))?;
        if actual != expected {
            return Err(format!("Segment {} belongs to a different remote version (ETag mismatch).", segment.index));
        }
    } else if let Some(expected) = expected_last_modified {
        let actual = header_text(headers, LAST_MODIFIED)
            .ok_or_else(|| format!("Segment {} omitted the saved Last-Modified validator.", segment.index))?;
        if actual != expected {
            return Err(format!("Segment {} belongs to a different remote version (Last-Modified mismatch).", segment.index));
        }
    } else {
        return Err("Segmented downloads require a stable ETag or Last-Modified validator.".into());
    }

    Ok(())
}


/// Download all planned ranges concurrently into isolated segment files, then
/// assemble them in index order. The caller must only enable this after a
/// successful 0-0 range probe and a stable resource validator.
pub async fn download_segmented(
    client: &reqwest::Client,
    url: &str,
    work_dir: &std::path::Path,
    download_id: &str,
    total_bytes: u64,
    requested_connections: u16,
    etag: Option<&str>,
    last_modified: Option<&str>,
    cancellation: tokio_util::sync::CancellationToken,
    on_progress: std::sync::Arc<dyn Fn(u64) + Send + Sync>,
) -> Result<std::path::PathBuf, String> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let aggregate = std::sync::Arc::new(std::sync::Mutex::new(0u64));
    let validator = etag.or(last_modified)
        .ok_or_else(|| "Segmented downloads require a stable ETag or Last-Modified validator.".to_string())?
        .to_owned();

    tokio::fs::create_dir_all(work_dir).await
        .map_err(|e| format!("Cannot create segmented download directory: {e}"))?;
    let ranges = plan_segments(total_bytes, requested_connections)?;
    let segment_paths = ranges.iter()
        .map(|segment| work_dir.join(format!(".downloadx-{download_id}.segment-{}", segment.index)))
        .collect::<Vec<_>>();
    let assembled = work_dir.join(format!(".downloadx-{download_id}.assembled.part"));

    for path in segment_paths.iter().chain(std::iter::once(&assembled)) {
        match tokio::fs::remove_file(path).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Cannot clear stale segmented temporary file: {error}")),
        }
    }

    // The child token allows the first failed worker to stop siblings immediately.
    let worker_cancel = cancellation.child_token();
    let concurrency = ranges.len().max(1);
    let mut tasks = futures_util::stream::iter(ranges.into_iter().map(|segment| {
        let client = client.clone();
        let url = url.to_owned();
        let work_dir = work_dir.to_path_buf();
        let etag = etag.map(str::to_owned);
        let last_modified = last_modified.map(str::to_owned);
        let validator = validator.clone();
        let cancellation = worker_cancel.clone();
        let aggregate = aggregate.clone();
        let on_progress = on_progress.clone();
        async move {
            let path = work_dir.join(format!(".downloadx-{download_id}.segment-{}", segment.index));
            let mut last_error = String::new();
            for attempt in 0..3 {
                if cancellation.is_cancelled() {
                    return Err("__DOWNLOADX_CANCELLED__".to_string());
                }
                let request = client.get(&url)
                    .header(reqwest::header::RANGE, segment.range_header())
                    .header(reqwest::header::IF_RANGE, validator.as_str());
                let response = tokio::select! {
                    _ = cancellation.cancelled() => return Err("__DOWNLOADX_CANCELLED__".to_string()),
                    result = request.send() => match result {
                        Ok(response) => response,
                        Err(error) => {
                            last_error = format!("Segment {} connection failed: {error}", segment.index);
                            if attempt < 2 {
                                tokio::select! {
                                    _ = cancellation.cancelled() => return Err("__DOWNLOADX_CANCELLED__".to_string()),
                                    _ = tokio::time::sleep(std::time::Duration::from_millis(250 * (attempt + 1))) => {}
                                }
                                continue;
                            }
                            return Err(last_error);
                        }
                    }
                };
                if let Err(error) = validate_segment_response(
                    response.status(), response.headers(), segment, total_bytes,
                    etag.as_deref(), last_modified.as_deref(),
                ) {
                    return Err(error);
                }
                let mut file = tokio::fs::File::create(&path).await
                    .map_err(|e| format!("Cannot create segment {}: {e}", segment.index))?;
                let mut stream = response.bytes_stream();
                let mut received = 0u64;
                let transfer_result: Result<(), String> = async {
                    loop {
                        let next = tokio::select! {
                            _ = cancellation.cancelled() => return Err("__DOWNLOADX_CANCELLED__".into()),
                            next = stream.next() => next,
                        };
                        let Some(chunk) = next else { break; };
                        let chunk = chunk.map_err(|e| format!("Segment {} interrupted: {e}", segment.index))?;
                        if received.saturating_add(chunk.len() as u64) > segment.len() {
                            return Err(format!("Segment {} exceeded its assigned byte range.", segment.index));
                        }
                        file.write_all(&chunk).await
                            .map_err(|e| format!("Cannot write segment {}: {e}", segment.index))?;
                        received = received.saturating_add(chunk.len() as u64);
                        {
                            let mut aggregate = aggregate.lock().map_err(|_| "Segment progress tracking is unavailable.".to_string())?;
                            *aggregate = aggregate.saturating_add(chunk.len() as u64);
                            on_progress(*aggregate);
                        }
                    }
                    file.flush().await.map_err(|e| format!("Cannot flush segment {}: {e}", segment.index))?;
                    file.sync_all().await.map_err(|e| format!("Cannot sync segment {}: {e}", segment.index))?;
                    if received != segment.len() {
                        return Err(format!("Segment {} incomplete: received {received} of {} bytes.", segment.index, segment.len()));
                    }
                    Ok(())
                }.await;
                drop(file);
                match transfer_result {
                    Ok(()) => return Ok((segment.index, path)),
                    Err(error) if error == "__DOWNLOADX_CANCELLED__" => {
                        {
                            let mut aggregate = aggregate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            *aggregate = (*aggregate).saturating_sub(received);
                            on_progress(*aggregate);
                        }
                        return Err(error);
                    }
                    Err(error) => {
                        {
                            let mut aggregate = aggregate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            *aggregate = (*aggregate).saturating_sub(received);
                            on_progress(*aggregate);
                        }
                        last_error = error;
                        let _ = tokio::fs::remove_file(&path).await;
                        if attempt < 2 {
                            tokio::select! {
                                _ = cancellation.cancelled() => return Err("__DOWNLOADX_CANCELLED__".to_string()),
                                _ = tokio::time::sleep(std::time::Duration::from_millis(250 * (attempt + 1))) => {}
                            }
                        }
                    }
                }
            }
            Err(last_error)
        }
    })).buffer_unordered(concurrency);

    let mut completed = Vec::new();
    let mut first_error: Option<String> = None;
    while let Some(result) = tasks.next().await {
        match result {
            Ok(item) => completed.push(item),
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                    worker_cancel.cancel();
                }
            }
        }
    }

    if let Some(error) = first_error {
        for path in &segment_paths { let _ = tokio::fs::remove_file(path).await; }
        let _ = tokio::fs::remove_file(&assembled).await;
        return Err(error);
    }
    if cancellation.is_cancelled() {
        for path in &segment_paths { let _ = tokio::fs::remove_file(path).await; }
        return Err("__DOWNLOADX_CANCELLED__".into());
    }

    completed.sort_by_key(|(index, _)| *index);
    let assembly_result: Result<(), String> = async {
        let mut output = tokio::fs::OpenOptions::new().write(true).create(true).truncate(true)
            .open(&assembled).await.map_err(|e| format!("Cannot create assembled file: {e}"))?;
        for (_, path) in &completed {
            let mut input = tokio::fs::File::open(path).await
                .map_err(|e| format!("Cannot read completed segment: {e}"))?;
            tokio::io::copy(&mut input, &mut output).await
                .map_err(|e| format!("Cannot assemble segmented download: {e}"))?;
        }
        output.flush().await.map_err(|e| format!("Cannot flush assembled download: {e}"))?;
        output.sync_all().await.map_err(|e| format!("Cannot sync assembled download: {e}"))?;
        drop(output);
        let assembled_len = tokio::fs::metadata(&assembled).await
            .map_err(|e| format!("Cannot verify assembled download: {e}"))?.len();
        if assembled_len != total_bytes {
            return Err(format!("Assembled file size mismatch: expected {total_bytes}, received {assembled_len}."));
        }
        Ok(())
    }.await;

    if let Err(error) = assembly_result {
        for path in &segment_paths { let _ = tokio::fs::remove_file(path).await; }
        let _ = tokio::fs::remove_file(&assembled).await;
        return Err(error);
    }
    for path in segment_paths { let _ = tokio::fs::remove_file(path).await; }
    Ok(assembled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderValue, CONTENT_LENGTH, CONTENT_RANGE, ETAG};

    #[test]
    fn creates_balanced_contiguous_ranges() {
        let ranges = plan_segments(10 * 1024 * 1024 + 3, 4).unwrap();
        assert_eq!(ranges.len(), 4);
        assert_eq!(ranges.first().unwrap().start, 0);
        assert_eq!(ranges.last().unwrap().end, 10 * 1024 * 1024 + 2);
        for pair in ranges.windows(2) {
            assert_eq!(pair[0].end + 1, pair[1].start);
        }
        assert_eq!(ranges.iter().map(|range| range.len()).sum::<u64>(), 10 * 1024 * 1024 + 3);
    }

    #[test]
    fn clamps_connection_count_and_keeps_small_files_single_stream() {
        assert_eq!(plan_segments(512 * 1024, 16).unwrap().len(), 1);
        assert_eq!(plan_segments(200 * 1024 * 1024, 256).unwrap().len(), 128);
    }

    #[test]
    fn rejects_zero_size_and_zero_connections() {
        assert!(plan_segments(0, 8).is_err());
        assert!(plan_segments(1024, 0).is_err());
    }

    #[test]
    fn validates_exact_range_length_and_etag() {
        let segment = SegmentRange { index: 2, start: 1024, end: 2047 };
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_RANGE, HeaderValue::from_static("bytes 1024-2047/4096"));
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("1024"));
        headers.insert(ETAG, HeaderValue::from_static("\"stable-v1\""));
        assert!(validate_segment_response(StatusCode::PARTIAL_CONTENT, &headers, segment, 4096, Some("\"stable-v1\""), None).is_ok());
    }

    #[test]
    fn rejects_wrong_status_range_length_and_changed_validator() {
        let segment = SegmentRange { index: 0, start: 0, end: 1023 };
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_RANGE, HeaderValue::from_static("bytes 0-1023/4096"));
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("1024"));
        headers.insert(ETAG, HeaderValue::from_static("\"new-version\""));
        assert!(validate_segment_response(StatusCode::OK, &headers, segment, 4096, Some("\"new-version\""), None).is_err());
        assert!(validate_segment_response(StatusCode::PARTIAL_CONTENT, &headers, segment, 4096, Some("\"old-version\""), None).is_err());
        headers.insert(CONTENT_RANGE, HeaderValue::from_static("bytes 0-1022/4096"));
        assert!(validate_segment_response(StatusCode::PARTIAL_CONTENT, &headers, segment, 4096, Some("\"new-version\""), None).is_err());
    }

    #[test]
    fn refuses_segmented_mode_without_a_validator() {
        let segment = SegmentRange { index: 0, start: 0, end: 1023 };
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_RANGE, HeaderValue::from_static("bytes 0-1023/4096"));
        assert!(validate_segment_response(StatusCode::PARTIAL_CONTENT, &headers, segment, 4096, None, None).is_err());
    }

    #[tokio::test]
    async fn segmented_transfer_fetches_ranges_concurrently_and_assembles_exact_bytes() {
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener, time::sleep};

        const TOTAL: usize = 4 * 1024 * 1024;
        let payload = Arc::new((0..TOTAL).map(|index| (index % 251) as u8).collect::<Vec<_>>());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let server_payload = payload.clone();
        let server_active = active.clone();
        let server_peak = peak.clone();

        let server = tokio::spawn(async move {
            let mut workers = Vec::new();
            for _ in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let body = server_payload.clone();
                let active = server_active.clone();
                let peak = server_peak.clone();
                workers.push(tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0u8; 2048];
                    loop {
                        let count = socket.read(&mut buffer).await.unwrap();
                        if count == 0 { return; }
                        request.extend_from_slice(&buffer[..count]);
                        if request.windows(4).any(|window| window == b"\r\n\r\n") { break; }
                    }
                    let request = String::from_utf8_lossy(&request);
                    let range_line = request.lines()
                        .find(|line| line.to_ascii_lowercase().starts_with("range: bytes="))
                        .unwrap();
                    let range = range_line.split_once('=').unwrap().1.trim();
                    let (start, end) = range.split_once('-').unwrap();
                    let start: usize = start.parse().unwrap();
                    let end: usize = end.parse().unwrap();
                    let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(current, Ordering::SeqCst);
                    sleep(std::time::Duration::from_millis(40)).await;
                    let chunk = &body[start..=end];
                    let header = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nETag: \"stable-v1\"\r\nConnection: close\r\n\r\n",
                        chunk.len(), start, end, body.len()
                    );
                    socket.write_all(header.as_bytes()).await.unwrap();
                    socket.write_all(chunk).await.unwrap();
                    active.fetch_sub(1, Ordering::SeqCst);
                }));
            }
            for worker in workers { worker.await.unwrap(); }
        });

        let directory = std::env::temp_dir().join(format!(
            "downloadx-segmented-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let client = reqwest::Client::new();
        let progress = Arc::new(AtomicUsize::new(0));
        let progress_callback = progress.clone();
        let on_progress: Arc<dyn Fn(u64) + Send + Sync> = Arc::new(move |bytes| {
            progress_callback.store(bytes as usize, Ordering::SeqCst);
        });
        let assembled = download_segmented(
            &client,
            &format!("http://{address}/file.bin"),
            &directory,
            "integration-test",
            TOTAL as u64,
            4,
            Some("\"stable-v1\""),
            None,
            tokio_util::sync::CancellationToken::new(),
            on_progress,
        ).await.unwrap();

        server.await.unwrap();
        assert_eq!(std::fs::read(&assembled).unwrap(), payload.as_slice());
        assert_eq!(progress.load(Ordering::SeqCst), TOTAL, "telemetry should report all verified segment bytes");
        assert!(peak.load(Ordering::SeqCst) > 1, "range requests should overlap in time");
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1, "only the assembled file should remain");
        let _ = tokio::fs::remove_dir_all(directory).await;
    }

}
