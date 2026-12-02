use downloadx_core::DownloadProbe;
use reqwest::{header::RANGE, Client, StatusCode};
use std::time::Duration;
use url::Url;

fn header_value(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers.get(name)?.to_str().ok().map(str::to_owned)
}

fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let value = value.trim().strip_prefix("bytes ")?;
    let (span, total) = value.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

/// Probe the final resource after redirects. A 206 response to bytes=0-0 is
/// treated as authoritative evidence of range support; Accept-Ranges alone is
/// only advisory and is deliberately not trusted.
pub async fn probe(raw_url: &str) -> Result<DownloadProbe, String> {
    let parsed = Url::parse(raw_url).map_err(|_| "Enter a valid HTTP or HTTPS URL.".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("Only valid HTTP and HTTPS URLs can be checked.".into());
    }

    let client = Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .user_agent("DownloadX Ultimate/0.1.0")
        .build()
        .map_err(|e| format!("Cannot initialize link checker: {e}"))?;

    let head = client.head(raw_url).send().await.ok();
    let head_length = head.as_ref().and_then(|r| r.content_length());
    let head_etag = head.as_ref().and_then(|r| header_value(r.headers(), "etag"));
    let head_modified = head.as_ref().and_then(|r| header_value(r.headers(), "last-modified"));

    let ranged = client
        .get(raw_url)
        .header(RANGE, "bytes=0-0")
        .send()
        .await;

    let (final_url, status_code, supports_ranges, content_length, etag, last_modified) =
        match ranged {
            Ok(response) => {
                let status = response.status();
                let final_url = response.url().to_string();
                let range = header_value(response.headers(), "content-range")
                    .and_then(|v| parse_content_range(&v));
                let supports_ranges = status == StatusCode::PARTIAL_CONTENT
                    && matches!(range, Some((0, 0, total)) if total > 0);
                let total_from_range = range.map(|(_, _, total)| total);
                let etag = header_value(response.headers(), "etag").or(head_etag);
                let modified = header_value(response.headers(), "last-modified").or(head_modified);
                (
                    final_url,
                    status.as_u16(),
                    supports_ranges,
                    total_from_range.or(head_length),
                    etag,
                    modified,
                )
            }
            Err(error) => {
                let Some(response) = head else {
                    return Err(format!("Could not inspect this link: {error}"));
                };
                if !response.status().is_success() {
                    return Err(format!("Server returned HTTP {}.", response.status().as_u16()));
                }
                (
                    response.url().to_string(),
                    response.status().as_u16(),
                    false,
                    response.content_length(),
                    header_value(response.headers(), "etag"),
                    header_value(response.headers(), "last-modified"),
                )
            }
        };

    let final_parsed = Url::parse(&final_url).unwrap_or(parsed);
    let file_name = final_parsed
        .path_segments()
        .and_then(|mut segments| segments.rfind(|part| !part.is_empty()))
        .filter(|name| !name.is_empty())
        .unwrap_or("download.bin")
        .to_string();

    Ok(DownloadProbe {
        final_url,
        file_name,
        status_code,
        content_length,
        supports_ranges,
        etag,
        last_modified,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_content_range;

    #[test]
    fn parses_single_byte_range_and_total() {
        assert_eq!(parse_content_range("bytes 0-0/4096"), Some((0, 0, 4096)));
    }

    #[test]
    fn rejects_invalid_or_unknown_content_range() {
        assert_eq!(parse_content_range("bytes */4096"), None);
        assert_eq!(parse_content_range("items 0-0/4096"), None);
        assert_eq!(parse_content_range("bytes 0-x/4096"), None);
    }
}
