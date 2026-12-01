//! DownloadX transfer-domain primitives, independent from the desktop UI.
use serde::{Deserialize, Serialize};

pub type DownloadId = String;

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
        };
        assert_eq!(item.progress_fraction(), 1.0);
    }

    #[test]
    fn interrupted_state_serializes_for_frontend() {
        assert_eq!(
            serde_json::to_string(&DownloadState::Interrupted).unwrap(),
            "\"interrupted\""
        );
    }
}
