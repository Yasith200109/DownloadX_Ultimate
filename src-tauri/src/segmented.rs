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
}
