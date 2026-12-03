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


/// Parse both Retry-After forms (delta-seconds and HTTP-date).
/// Dates in the past are ignored; server delays are capped at 60 seconds.
fn retry_after_duration(
    headers: &HeaderMap,
    now: std::time::SystemTime,
) -> Option<std::time::Duration> {
    let value = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.trim();
    value.parse::<u64>().ok().map(std::time::Duration::from_secs).or_else(|| {
        httpdate::parse_http_date(value).ok()?.duration_since(now).ok()
    })
}

/// Retry transient server overload responses without treating them as malformed ranges.
/// Honor either Retry-After form, capped at 60 seconds, with bounded fallback backoff.
pub(crate) fn transient_retry_delay(headers: &HeaderMap, attempt: u64) -> std::time::Duration {
    retry_after_duration(headers, std::time::SystemTime::now())
        .unwrap_or_default()
        .min(std::time::Duration::from_secs(60))
        .max(std::time::Duration::from_millis(250 * (attempt + 1)))
}

pub(crate) fn is_transient_server_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS
        || status == StatusCode::SERVICE_UNAVAILABLE
        || status.is_server_error()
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


#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct SegmentResumeManifest {
    version: u8,
    resource_url: String,
    total_bytes: u64,
    connections: u16,
    etag: Option<String>,
    last_modified: Option<String>,
}

fn segment_file(work_dir: &std::path::Path, download_id: &str, index: u16) -> std::path::PathBuf {
    work_dir.join(format!(".downloadx-{download_id}.segment-{index}"))
}

fn segment_marker(work_dir: &std::path::Path, download_id: &str, index: u16) -> std::path::PathBuf {
    work_dir.join(format!(".downloadx-{download_id}.segment-{index}.complete"))
}

async fn write_segment_marker(
    work_dir: &std::path::Path,
    download_id: &str,
    segment: SegmentRange,
) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let marker = segment_marker(work_dir, download_id, segment.index);
    let temporary = marker.with_extension("complete.tmp");
    let contents = format!("downloadx-segment-v1:{}:{}", segment.index, segment.len());
    let mut file = tokio::fs::File::create(&temporary).await
        .map_err(|e| format!("Cannot create completion marker for segment {}: {e}", segment.index))?;
    file.write_all(contents.as_bytes()).await
        .map_err(|e| format!("Cannot write completion marker for segment {}: {e}", segment.index))?;
    file.flush().await.map_err(|e| format!("Cannot flush completion marker: {e}"))?;
    file.sync_all().await.map_err(|e| format!("Cannot sync completion marker: {e}"))?;
    drop(file);
    if tokio::fs::try_exists(&marker).await.unwrap_or(false) {
        tokio::fs::remove_file(&marker).await
            .map_err(|e| format!("Cannot replace completion marker: {e}"))?;
    }
    tokio::fs::rename(&temporary, &marker).await
        .map_err(|e| format!("Cannot finalize completion marker: {e}"))?;
    Ok(())
}

async fn prepare_resume_segments(
    work_dir: &std::path::Path,
    download_id: &str,
    manifest: &SegmentResumeManifest,
    ranges: &[SegmentRange],
) -> Result<(Vec<(u16, std::path::PathBuf)>, u64), String> {
    use tokio::io::AsyncWriteExt;
    let manifest_path = work_dir.join(format!(".downloadx-{download_id}.segments.json"));
    let existing = match tokio::fs::read(&manifest_path).await {
        Ok(bytes) => serde_json::from_slice::<SegmentResumeManifest>(&bytes).ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("Cannot read segmented resume manifest: {error}")),
    };
    if existing.as_ref() != Some(manifest) {
        // A different URL, size, connection plan or validator means old bytes
        // cannot safely be combined with this transfer.
        cleanup_segmented_state(work_dir, download_id).await?;
        let temporary = manifest_path.with_extension("segments.json.tmp");
        let bytes = serde_json::to_vec(manifest)
            .map_err(|e| format!("Cannot encode segmented resume manifest: {e}"))?;
        let mut file = tokio::fs::File::create(&temporary).await
            .map_err(|e| format!("Cannot create segmented resume manifest: {e}"))?;
        file.write_all(&bytes).await.map_err(|e| format!("Cannot write segmented resume manifest: {e}"))?;
        file.flush().await.map_err(|e| format!("Cannot flush segmented resume manifest: {e}"))?;
        file.sync_all().await.map_err(|e| format!("Cannot sync segmented resume manifest: {e}"))?;
        drop(file);
        tokio::fs::rename(&temporary, &manifest_path).await
            .map_err(|e| format!("Cannot finalize segmented resume manifest: {e}"))?;
    }

    let mut completed = Vec::new();
    let mut completed_bytes = 0u64;
    for range in ranges {
        let path = segment_file(work_dir, download_id, range.index);
        let marker = segment_marker(work_dir, download_id, range.index);
        let expected_marker = format!("downloadx-segment-v1:{}:{}", range.index, range.len());
        let valid = match (
            tokio::fs::metadata(&path).await,
            tokio::fs::read_to_string(&marker).await,
        ) {
            (Ok(metadata), Ok(contents)) => metadata.len() == range.len() && contents == expected_marker,
            _ => false,
        };
        if valid {
            completed_bytes = completed_bytes.saturating_add(range.len());
            completed.push((range.index, path));
        } else {
            let _ = tokio::fs::remove_file(&path).await;
            let _ = tokio::fs::remove_file(&marker).await;
        }
    }
    Ok((completed, completed_bytes))
}

/// Remove all durable segmented state. Used only after successful finalization
/// or an explicit user cancellation; pause and recoverable failures retain it.
/// Remove all durable segmented state after explicit cancellation, a
/// resource-validator change, or successful finalization.
pub async fn cleanup_segmented_state(
    work_dir: &std::path::Path,
    download_id: &str,
) -> Result<(), String> {
    let prefix = format!(".downloadx-{download_id}.");
    let mut entries = tokio::fs::read_dir(work_dir).await
        .map_err(|e| format!("Cannot inspect segmented temporary data: {e}"))?;
    while let Some(entry) = entries.next_entry().await
        .map_err(|e| format!("Cannot enumerate segmented temporary data: {e}"))? {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let file_type = entry.file_type().await
                .map_err(|e| format!("Cannot inspect segmented temporary entry: {e}"))?;
            if file_type.is_file() {
                tokio::fs::remove_file(entry.path()).await
                    .map_err(|e| format!("Cannot clean segmented temporary data: {e}"))?;
            }
        }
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
    global_budget: std::sync::Arc<tokio::sync::Semaphore>,
    on_progress: std::sync::Arc<dyn Fn(u64) + Send + Sync>,
) -> Result<std::path::PathBuf, String> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let validator = etag.or(last_modified)
        .ok_or_else(|| "Segmented downloads require a stable ETag or Last-Modified validator.".to_string())?
        .to_owned();

    tokio::fs::create_dir_all(work_dir).await
        .map_err(|e| format!("Cannot create segmented download directory: {e}"))?;
    let ranges = plan_segments(total_bytes, requested_connections)?;
    let assembled = work_dir.join(format!(".downloadx-{download_id}.assembled.part"));
    let manifest = SegmentResumeManifest {
        version: 1,
        resource_url: url.to_owned(),
        total_bytes,
        connections: requested_connections,
        etag: etag.map(str::to_owned),
        last_modified: last_modified.map(str::to_owned),
    };
    let (mut completed, completed_bytes) =
        prepare_resume_segments(work_dir, download_id, &manifest, &ranges).await?;
    let aggregate = std::sync::Arc::new(std::sync::Mutex::new(completed_bytes));
    on_progress(completed_bytes);
    let pending_ranges = ranges.iter()
        .copied()
        .filter(|range| !completed.iter().any(|(index, _)| *index == range.index))
        .collect::<Vec<_>>();

    // Ramp up from two workers; successful completed ranges earn one more slot.
    // A server overload response freezes growth for this transfer instead of
    // continuing to increase pressure on a host that has asked us to slow down.
    let max_concurrency = pending_ranges.len().max(1);
    let initial_concurrency = max_concurrency.min(2);
    let local_budget = std::sync::Arc::new(tokio::sync::Semaphore::new(initial_concurrency));
    let adaptive_target = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(initial_concurrency));
    let server_limited = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    // The child token allows the first failed worker to stop siblings immediately.
    let worker_cancel = cancellation.child_token();
    let mut tasks = futures_util::stream::iter(pending_ranges.into_iter().map(|segment| {
        let client = client.clone();
        let url = url.to_owned();
        let work_dir = work_dir.to_path_buf();
        let etag = etag.map(str::to_owned);
        let last_modified = last_modified.map(str::to_owned);
        let validator = validator.clone();
        let cancellation = worker_cancel.clone();
        let local_budget = local_budget.clone();
        let adaptive_target = adaptive_target.clone();
        let server_limited = server_limited.clone();
        let global_budget = global_budget.clone();
        let aggregate = aggregate.clone();
        let on_progress = on_progress.clone();
        async move {
            let path = work_dir.join(format!(".downloadx-{download_id}.segment-{}", segment.index));
            let mut last_error = String::new();
            for attempt in 0..3 {
                if cancellation.is_cancelled() {
                    return Err("__DOWNLOADX_CANCELLED__".to_string());
                }
                // The per-transfer semaphore ramps up gradually; the process-wide
                // semaphore then applies the aggregate cap across simultaneous downloads.
                let _local_permit = tokio::select! {
                    _ = cancellation.cancelled() => return Err("__DOWNLOADX_CANCELLED__".to_string()),
                    permit = local_budget.clone().acquire_owned() => match permit {
                        Ok(permit) => permit,
                        Err(_) => return Err("Adaptive per-download connection budget is closed.".to_string()),
                    }
                };
                let _permit = tokio::select! {
                    _ = cancellation.cancelled() => return Err("__DOWNLOADX_CANCELLED__".to_string()),
                    permit = global_budget.clone().acquire_owned() => match permit {
                        Ok(permit) => permit,
                        Err(_) => return Err("Global segmented connection budget is closed.".to_string()),
                    }
                };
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
                if is_transient_server_status(response.status()) {
                    let status = response.status();
                    server_limited.store(true, std::sync::atomic::Ordering::Release);
                    let delay = transient_retry_delay(response.headers(), attempt);
                    last_error = format!("Segment {} server returned HTTP {} (temporary overload).", segment.index, status.as_u16());
                    drop(response);
                    // Do not occupy per-download or process-wide slots while honoring Retry-After.
                    drop(_permit);
                    drop(_local_permit);
                    if attempt < 2 {
                        tokio::select! {
                            _ = cancellation.cancelled() => return Err("__DOWNLOADX_CANCELLED__".to_string()),
                            _ = tokio::time::sleep(delay) => {}
                        }
                        continue;
                    }
                    return Err(last_error);
                }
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
                    write_segment_marker(&work_dir, download_id, segment).await?;
                    Ok(())
                }.await;
                drop(file);
                match transfer_result {
                    Ok(()) => {
                        if !server_limited.load(std::sync::atomic::Ordering::Acquire) {
                            let current = adaptive_target.load(std::sync::atomic::Ordering::Acquire);
                            if current < max_concurrency
                                && adaptive_target.compare_exchange(
                                    current,
                                    current + 1,
                                    std::sync::atomic::Ordering::AcqRel,
                                    std::sync::atomic::Ordering::Acquire,
                                ).is_ok()
                            {
                                local_budget.add_permits(1);
                            }
                        }
                        return Ok((segment.index, path));
                    },
                    Err(error) if error == "__DOWNLOADX_CANCELLED__" => {
                        {
                            let mut aggregate = aggregate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            *aggregate = (*aggregate).saturating_sub(received);
                            on_progress(*aggregate);
                        }
                        let _ = tokio::fs::remove_file(&path).await;
                        let _ = tokio::fs::remove_file(segment_marker(&work_dir, download_id, segment.index)).await;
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
                        let _ = tokio::fs::remove_file(segment_marker(&work_dir, download_id, segment.index)).await;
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
    })).buffer_unordered(max_concurrency);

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
        let _ = tokio::fs::remove_file(&assembled).await;
        return Err(error);
    }
    if cancellation.is_cancelled() {
        let _ = tokio::fs::remove_file(&assembled).await;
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
        let _ = tokio::fs::remove_file(&assembled).await;
        return Err(error);
    }
    // Keep the verified segments and manifest until the engine atomically
    // renames the assembled file into its final destination. A process crash
    // in that small window can then reassemble without downloading again.
    Ok(assembled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderValue, CONTENT_LENGTH, CONTENT_RANGE, ETAG};

    #[test]
    fn transient_server_responses_honor_both_retry_after_formats_with_bounds() {
        let mut headers = HeaderMap::new();
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);

        headers.insert(reqwest::header::RETRY_AFTER, HeaderValue::from_static("12"));
        assert_eq!(
            retry_after_duration(&headers, now),
            Some(std::time::Duration::from_secs(12))
        );

        let future_date = httpdate::fmt_http_date(now + std::time::Duration::from_secs(18));
        headers.insert(
            reqwest::header::RETRY_AFTER,
            HeaderValue::from_bytes(future_date.as_bytes()).unwrap(),
        );
        assert_eq!(
            retry_after_duration(&headers, now),
            Some(std::time::Duration::from_secs(18))
        );

        let far_future = httpdate::fmt_http_date(now + std::time::Duration::from_secs(120));
        headers.insert(
            reqwest::header::RETRY_AFTER,
            HeaderValue::from_bytes(far_future.as_bytes()).unwrap(),
        );
        assert_eq!(
            retry_after_duration(&headers, now).unwrap().min(std::time::Duration::from_secs(60)),
            std::time::Duration::from_secs(60)
        );

        let past_date = httpdate::fmt_http_date(now - std::time::Duration::from_secs(5));
        headers.insert(
            reqwest::header::RETRY_AFTER,
            HeaderValue::from_bytes(past_date.as_bytes()).unwrap(),
        );
        assert_eq!(retry_after_duration(&headers, now), None);

        headers.insert(reqwest::header::RETRY_AFTER, HeaderValue::from_static("not-a-date"));
        assert_eq!(transient_retry_delay(&headers, 1), std::time::Duration::from_millis(500));
        assert!(is_transient_server_status(StatusCode::TOO_MANY_REQUESTS));
        assert!(is_transient_server_status(StatusCode::SERVICE_UNAVAILABLE));
        assert!(is_transient_server_status(StatusCode::BAD_GATEWAY));
        assert!(!is_transient_server_status(StatusCode::FORBIDDEN));
    }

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
    async fn segmented_transfer_retries_http_503_and_honors_retry_after() {
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};

        const TOTAL: usize = MIN_SEGMENT_SIZE as usize;
        let payload = vec![0x5au8; TOTAL];
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let server_requests = requests.clone();
        let server_payload = payload.clone();
        let server = tokio::spawn(async move {
            for attempt in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    if count == 0 { break; }
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") { break; }
                }
                server_requests.fetch_add(1, Ordering::SeqCst);
                if attempt == 0 {
                    socket.write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nRetry-After: 0\r\nConnection: close\r\n\r\n"
                    ).await.unwrap();
                } else {
                    let request = String::from_utf8_lossy(&request);
                    assert!(request.lines().any(|line| line.eq_ignore_ascii_case("range: bytes=0-1048575")));
                    let header = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {TOTAL}\r\nContent-Range: bytes 0-{}/{}\r\nETag: \"retry-test-v1\"\r\nConnection: close\r\n\r\n",
                        TOTAL - 1, TOTAL
                    );
                    socket.write_all(header.as_bytes()).await.unwrap();
                    socket.write_all(&server_payload).await.unwrap();
                }
            }
        });

        let directory = std::env::temp_dir().join(format!(
            "downloadx-retry-after-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        tokio::fs::create_dir_all(&directory).await.unwrap();
        let client = reqwest::Client::new();
        let assembled = download_segmented(
            &client,
            &format!("http://{address}/retry.bin"),
            &directory,
            "retry-test",
            TOTAL as u64,
            1,
            Some("\"retry-test-v1\""),
            None,
            tokio_util::sync::CancellationToken::new(),
            std::sync::Arc::new(tokio::sync::Semaphore::new(16)),
            std::sync::Arc::new(|_| {}),
        ).await.unwrap();

        server.await.unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 2, "the transient 503 should be retried once");
        assert_eq!(std::fs::read(assembled).unwrap(), payload);
        cleanup_segmented_state(&directory, "retry-test").await.unwrap();
        let _ = tokio::fs::remove_dir_all(directory).await;
    }

    #[tokio::test]
    async fn segmented_transfer_recovers_durable_segments_after_restart_and_assembles_exact_bytes() {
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
            for _ in 0..3 {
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
        tokio::fs::create_dir_all(&directory).await.unwrap();
        let resource_url = format!("http://{address}/file.bin");
        let ranges = plan_segments(TOTAL as u64, 4).unwrap();
        let manifest = SegmentResumeManifest {
            version: 1,
            resource_url: resource_url.clone(),
            total_bytes: TOTAL as u64,
            connections: 4,
            etag: Some("\"stable-v1\"".into()),
            last_modified: None,
        };
        let (existing, existing_bytes) =
            prepare_resume_segments(&directory, "integration-test", &manifest, &ranges).await.unwrap();
        assert!(existing.is_empty());
        assert_eq!(existing_bytes, 0);
        let previously_completed = ranges[0];
        tokio::fs::write(
            segment_file(&directory, "integration-test", previously_completed.index),
            &payload[..previously_completed.len() as usize],
        ).await.unwrap();
        write_segment_marker(&directory, "integration-test", previously_completed).await.unwrap();

        // Simulate an application restart: durable files remain on disk while
        // all in-memory resume metadata is discarded before the next transfer.
        assert!(directory.join(".downloadx-integration-test.segments.json").exists());
        assert!(segment_marker(&directory, "integration-test", previously_completed.index).exists());
        drop(existing);
        drop(manifest);

        let client = reqwest::Client::new();
        let progress = Arc::new(AtomicUsize::new(0));
        let progress_callback = progress.clone();
        let on_progress: Arc<dyn Fn(u64) + Send + Sync> = Arc::new(move |bytes| {
            progress_callback.store(bytes as usize, Ordering::SeqCst);
        });
        let assembled = download_segmented(
            &client,
            &resource_url,
            &directory,
            "integration-test",
            TOTAL as u64,
            4,
            Some("\"stable-v1\""),
            None,
            tokio_util::sync::CancellationToken::new(),
            std::sync::Arc::new(tokio::sync::Semaphore::new(16)),
            on_progress,
        ).await.unwrap();

        server.await.unwrap();
        assert_eq!(std::fs::read(&assembled).unwrap(), payload.as_slice());
        assert_eq!(progress.load(Ordering::SeqCst), TOTAL, "telemetry should report all verified segment bytes");
        assert!(peak.load(Ordering::SeqCst) > 1, "range requests should overlap in time");
        let final_path = directory.join("final.bin");
        tokio::fs::rename(&assembled, &final_path).await.unwrap();
        cleanup_segmented_state(&directory, "integration-test").await.unwrap();
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1, "only the finalized file should remain");
        assert_eq!(std::fs::read(final_path).unwrap(), payload.as_slice());
        let _ = tokio::fs::remove_dir_all(directory).await;
    }


    #[tokio::test]
    async fn resume_store_recovers_only_synced_complete_segments() {
        let directory = std::env::temp_dir().join(format!(
            "downloadx-resume-store-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        tokio::fs::create_dir_all(&directory).await.unwrap();
        let ranges = plan_segments(3 * MIN_SEGMENT_SIZE, 3).unwrap();
        let manifest = SegmentResumeManifest {
            version: 1,
            resource_url: "https://example.test/archive.bin".into(),
            total_bytes: 3 * MIN_SEGMENT_SIZE,
            connections: 3,
            etag: Some("\"stable-v1\"".into()),
            last_modified: None,
        };
        let (initial, initial_bytes) =
            prepare_resume_segments(&directory, "resume-test", &manifest, &ranges).await.unwrap();
        assert!(initial.is_empty());
        assert_eq!(initial_bytes, 0);

        let first = ranges[0];
        tokio::fs::write(segment_file(&directory, "resume-test", first.index), vec![7u8; first.len() as usize]).await.unwrap();
        write_segment_marker(&directory, "resume-test", first).await.unwrap();

        // A full-looking segment without its durable completion marker is not trusted.
        let second = ranges[1];
        tokio::fs::write(segment_file(&directory, "resume-test", second.index), vec![8u8; second.len() as usize]).await.unwrap();

        let (recovered, recovered_bytes) =
            prepare_resume_segments(&directory, "resume-test", &manifest, &ranges).await.unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].0, first.index);
        assert_eq!(recovered_bytes, first.len());
        assert!(!segment_file(&directory, "resume-test", second.index).exists());

        cleanup_segmented_state(&directory, "resume-test").await.unwrap();
        assert!((tokio::fs::read_dir(&directory).await.unwrap().next_entry().await.unwrap()).is_none());
        let _ = tokio::fs::remove_dir_all(directory).await;
    }

    #[tokio::test]
    async fn resume_store_discards_segments_when_resource_validator_changes() {
        let directory = std::env::temp_dir().join(format!(
            "downloadx-resume-validator-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        tokio::fs::create_dir_all(&directory).await.unwrap();
        let ranges = plan_segments(2 * MIN_SEGMENT_SIZE, 2).unwrap();
        let manifest = SegmentResumeManifest {
            version: 1,
            resource_url: "https://example.test/archive.bin".into(),
            total_bytes: 2 * MIN_SEGMENT_SIZE,
            connections: 2,
            etag: Some("\"stable-v1\"".into()),
            last_modified: None,
        };
        let (initial, _) =
            prepare_resume_segments(&directory, "validator-test", &manifest, &ranges).await.unwrap();
        assert!(initial.is_empty());
        let first = ranges[0];
        tokio::fs::write(segment_file(&directory, "validator-test", first.index), vec![1u8; first.len() as usize]).await.unwrap();
        write_segment_marker(&directory, "validator-test", first).await.unwrap();

        let changed = SegmentResumeManifest {
            etag: Some("\"stable-v2\"".into()),
            ..manifest
        };
        let (recovered, bytes) =
            prepare_resume_segments(&directory, "validator-test", &changed, &ranges).await.unwrap();
        assert!(recovered.is_empty());
        assert_eq!(bytes, 0);
        assert!(!segment_file(&directory, "validator-test", first.index).exists());

        cleanup_segmented_state(&directory, "validator-test").await.unwrap();
        let _ = tokio::fs::remove_dir_all(directory).await;
    }


    #[tokio::test]
    async fn hard_process_kill_preserves_only_durable_segment_for_restart() {
        const HELPER_ENV: &str = "DOWNLOADX_CRASH_HELPER_DIR";
        const TEST_NAME: &str = "segmented::tests::hard_process_kill_preserves_only_durable_segment_for_restart";

        // The child process writes a real manifest, segment and synced completion
        // marker, signals readiness, then remains alive until the parent kills it.
        if let Ok(raw_dir) = std::env::var(HELPER_ENV) {
            let directory = std::path::PathBuf::from(raw_dir);
            tokio::fs::create_dir_all(&directory).await.unwrap();
            let ranges = plan_segments(3 * MIN_SEGMENT_SIZE, 3).unwrap();
            let manifest = SegmentResumeManifest {
                version: 1,
                resource_url: "https://example.test/crash-recovery.bin".into(),
                total_bytes: 3 * MIN_SEGMENT_SIZE,
                connections: 3,
                etag: Some("\\"crash-v1\\"".into()),
                last_modified: None,
            };
            let (existing, bytes) =
                prepare_resume_segments(&directory, "crash-test", &manifest, &ranges).await.unwrap();
            assert!(existing.is_empty());
            assert_eq!(bytes, 0);

            let completed = ranges[0];
            let payload = vec![0x5a; completed.len() as usize];
            let mut file = tokio::fs::File::create(segment_file(&directory, "crash-test", completed.index)).await.unwrap();
            use tokio::io::AsyncWriteExt;
            file.write_all(&payload).await.unwrap();
            file.flush().await.unwrap();
            file.sync_all().await.unwrap();
            drop(file);
            write_segment_marker(&directory, "crash-test", completed).await.unwrap();
            tokio::fs::write(directory.join("child-ready"), b"durable-state-written").await.unwrap();

            // Simulate an application that is still alive after its last durable
            // segment commit. The parent terminates this process at OS level.
            std::future::pending::<()>().await;
            return;
        }

        let directory = std::env::temp_dir().join(format!(
            "downloadx-hard-kill-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        tokio::fs::create_dir_all(&directory).await.unwrap();
        let executable = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(executable)
            .arg("--exact")
            .arg(TEST_NAME)
            .arg("--nocapture")
            .env(HELPER_ENV, &directory)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .expect("could not start crash-recovery helper process");

        let ready = directory.join("child-ready");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if ready.exists() { break; }
            if let Some(status) = child.try_wait().unwrap() {
                panic!("crash helper exited before durable state was ready: {status}");
            }
            assert!(std::time::Instant::now() < deadline, "crash helper did not persist its segment in time");
            std::thread::sleep(std::time::Duration::from_millis(25));
        }

        // This is an actual child-process termination, not an in-memory restart.
        child.kill().expect("could not terminate crash helper process");
        let status = child.wait().expect("could not reap crash helper process");
        assert!(!status.success(), "the helper should have been terminated before normal test completion");

        let ranges = plan_segments(3 * MIN_SEGMENT_SIZE, 3).unwrap();
        let manifest = SegmentResumeManifest {
            version: 1,
            resource_url: "https://example.test/crash-recovery.bin".into(),
            total_bytes: 3 * MIN_SEGMENT_SIZE,
            connections: 3,
            etag: Some("\\"crash-v1\\"".into()),
            last_modified: None,
        };
        let (recovered, recovered_bytes) =
            prepare_resume_segments(&directory, "crash-test", &manifest, &ranges).await.unwrap();
        assert_eq!(recovered.len(), 1, "only the segment committed before process death should recover");
        assert_eq!(recovered[0].0, ranges[0].index);
        assert_eq!(recovered_bytes, ranges[0].len());
        assert_eq!(
            tokio::fs::read(&recovered[0].1).await.unwrap(),
            vec![0x5a; ranges[0].len() as usize],
            "recovered segment bytes must survive process termination exactly"
        );

        cleanup_segmented_state(&directory, "crash-test").await.unwrap();
        let _ = tokio::fs::remove_dir_all(directory).await;
    }

}
