//! DownloadX transfer-domain primitives, independent from the desktop UI.
use serde::{Deserialize, Serialize};

pub type DownloadId = String;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProbe {
    pub final_url: String,
    pub file_name: String,
    pub status_code: u16,
    pub content_length: Option<u64>,
    pub supports_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DownloadState {
    Queued,
    Connecting,
    Downloading,
    Paused,
    Verifying,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadSummary {
    pub id: DownloadId,
    pub file_name: String,
    pub source_host: String,
    pub destination: String,
    pub state: DownloadState,
    pub progress: f64,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub bytes_per_second: u64,
    pub connections: u16,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    /// Optional local source IP used to bind every HTTP socket for this transfer.
    #[serde(default)]
    pub local_address: Option<String>,
}

impl DownloadSummary {
    pub fn progress_fraction(&self) -> f64 {
        self.total_bytes
            .filter(|n| *n > 0)
            .map(|n| (self.downloaded_bytes as f64 / n as f64).clamp(0.0, 1.0))
            .unwrap_or(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_bounded() {
        let item = DownloadSummary {
            id: "x".into(),
            file_name: "x.zip".into(),
            source_host: "example.com".into(),
            destination: "Downloads".into(),
            state: DownloadState::Downloading,
            progress: 0.0,
            downloaded_bytes: 120,
            total_bytes: Some(100),
            bytes_per_second: 1,
            connections: 4,
            source_url: None,
            etag: None,
            last_modified: None,
            local_address: None,
        };
        assert_eq!(item.progress_fraction(), 1.0);
    }

    #[test]
    fn legacy_download_summary_without_resume_fields_still_deserializes() {
        let legacy = r#"{
            "id":"legacy",
            "fileName":"legacy.zip",
            "sourceHost":"example.com",
            "destination":"Downloads",
            "state":"completed",
            "progress":1.0,
            "downloadedBytes":12,
            "totalBytes":12,
            "bytesPerSecond":0,
            "connections":1
        }"#;
        let item: DownloadSummary = serde_json::from_str(legacy).unwrap();
        assert_eq!(item.id, "legacy");
        assert_eq!(item.source_url, None);
        assert_eq!(item.etag, None);
        assert_eq!(item.last_modified, None);
        assert_eq!(item.local_address, None);
    }

    #[test]
    fn interrupted_state_serializes_for_frontend() {
        assert_eq!(
            serde_json::to_string(&DownloadState::Interrupted).unwrap(),
            "\"interrupted\""
        );
    }

    #[test]
    fn probe_serializes_with_frontend_field_names() {
        let probe = DownloadProbe {
            final_url: "https://example.com/file.zip".into(),
            file_name: "file.zip".into(),
            status_code: 206,
            content_length: Some(1024),
            supports_ranges: true,
            etag: Some("\"v1\"".into()),
            last_modified: None,
        };
        let json = serde_json::to_value(probe).unwrap();
        assert_eq!(json["supportsRanges"], true);
        assert_eq!(json["contentLength"], 1024);
    }
}
