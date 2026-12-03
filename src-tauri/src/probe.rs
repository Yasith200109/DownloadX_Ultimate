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
        // Keep redirect behavior explicit and bounded for link inspection.
        .redirect(reqwest::redirect::Policy::limited(10))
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
    use super::{parse_content_range, probe};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    async fn serve_probe(range_response: bool) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    if count == 0 { break; }
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|w| w == b"\r\n\r\n") { break; }
                }
                let request = String::from_utf8_lossy(&request);
                let is_head = request.starts_with("HEAD ");
                let response = if is_head {
                    "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nETag: \"test-v1\"\r\nConnection: close\r\n\r\n".to_string()
                } else if range_response {
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nContent-Range: bytes 0-0/4\r\nETag: \"test-v1\"\r\nConnection: close\r\n\r\nx".to_string()
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata".to_string()
                };
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let url = format!("http://{address}/archive.bin");
        (url, server)
    }

    #[tokio::test]
    async fn confirms_ranges_only_for_a_valid_partial_response() {
        let (url, server) = serve_probe(true).await;
        let result = probe(&url).await.unwrap();
        server.await.unwrap();
        assert_eq!(result.file_name, "archive.bin");
        assert!(result.supports_ranges);
        assert_eq!(result.content_length, Some(4));
        assert_eq!(result.etag.as_deref(), Some("\"test-v1\""));
    }

    #[tokio::test]
    async fn rejects_servers_that_ignore_the_range_header() {
        let (url, server) = serve_probe(false).await;
        let result = probe(&url).await.unwrap();
        server.await.unwrap();
        assert_eq!(result.file_name, "archive.bin");
        assert!(!result.supports_ranges);
    }

    #[tokio::test]
    async fn follows_redirects_and_reports_the_final_resource_url() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            // HEAD /redirect -> HEAD /final.bin, then GET /redirect -> GET /final.bin.
            for _ in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    if count == 0 { break; }
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|w| w == b"\\r\\n\\r\\n") { break; }
                }
                let request = String::from_utf8_lossy(&request);
                let first_line = request.lines().next().unwrap_or_default();
                let is_redirect = first_line.contains(" /redirect ");
                let is_head = first_line.starts_with("HEAD ");
                let response = if is_redirect {
                    "HTTP/1.1 302 Found\\r\\nLocation: /final.bin\\r\\nContent-Length: 0\\r\\nConnection: close\\r\\n\\r\\n".to_string()
                } else if is_head {
                    "HTTP/1.1 200 OK\\r\\nContent-Length: 4\\r\\nETag: \\"redirect-v1\\"\\r\\nConnection: close\\r\\n\\r\\n".to_string()
                } else {
                    "HTTP/1.1 206 Partial Content\\r\\nContent-Length: 1\\r\\nContent-Range: bytes 0-0/4\\r\\nETag: \\"redirect-v1\\"\\r\\nConnection: close\\r\\n\\r\\nx".to_string()
                };
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });

        let url = format!("http://{address}/redirect");
        let result = probe(&url).await.unwrap();
        server.await.unwrap();
        assert_eq!(result.final_url, format!("http://{address}/final.bin"));
        assert_eq!(result.file_name, "final.bin");
        assert_eq!(result.status_code, 206);
        assert!(result.supports_ranges);
        assert_eq!(result.etag.as_deref(), Some("\\\"redirect-v1\\\""));
    }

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
