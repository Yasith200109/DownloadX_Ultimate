use downloadx_core::{DownloadState, DownloadSummary};
use futures_util::StreamExt;
use reqwest::Client;
use std::{collections::HashMap, path::PathBuf, sync::{Arc, Mutex}, time::{Duration, Instant}};
use tokio_util::sync::CancellationToken;
use tokio::{fs, fs::OpenOptions, io::AsyncWriteExt};
use url::Url;
use uuid::Uuid;

#[derive(Clone)]
pub struct DownloadEngine { client: Client, downloads: Arc<Mutex<HashMap<String, DownloadSummary>>>, cancellations: Arc<Mutex<HashMap<String, CancellationToken>>> }

impl DownloadEngine {
    pub fn new() -> Self {
        let client = Client::builder().connect_timeout(Duration::from_secs(20))
            .user_agent("DownloadX Ultimate/0.1.0").build().expect("valid HTTP client configuration");
        Self { client, downloads: Arc::new(Mutex::new(HashMap::new())), cancellations: Arc::new(Mutex::new(HashMap::new())) }
    }

    pub fn list(&self) -> Vec<DownloadSummary> {
        let mut items = self.downloads.lock().map(|m| m.values().cloned().collect::<Vec<_>>()).unwrap_or_default();
        items.sort_by(|a,b| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase()));
        items
    }

    pub fn start(&self, raw_url: String, destination: String) -> Result<String, String> {
        let parsed = Url::parse(&raw_url).map_err(|_| "Enter a valid HTTP or HTTPS URL.".to_string())?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("Only HTTP and HTTPS downloads are supported in this milestone.".into());
        }
        let host = parsed.host_str().ok_or("The URL has no valid host.")?.to_string();
        let segment = parsed.path_segments().and_then(|parts| parts.filter(|p| !p.is_empty()).last()).unwrap_or("download.bin");
        let file_name = safe_file_name(segment);
        if destination.trim().is_empty() { return Err("Choose a destination folder first.".into()); }
        let directory = PathBuf::from(destination.trim());
        let id = Uuid::new_v4().to_string();
        let item = DownloadSummary {
            id: id.clone(), file_name, source_host: host, destination: directory.display().to_string(),
            state: DownloadState::Connecting, progress: 0.0, downloaded_bytes: 0,
            total_bytes: None, bytes_per_second: 0, connections: 1,
        };
        self.downloads.lock().map_err(|_| "Download state is unavailable.".to_string())?.insert(id.clone(), item);
        let cancellation = CancellationToken::new();
        if let Ok(mut tasks) = self.cancellations.lock() { tasks.insert(id.clone(), cancellation.clone()); }
        let engine = self.clone();
        let task_id = id.clone();
        tauri::async_runtime::spawn(async move {
            match engine.transfer(task_id.clone(), raw_url, directory, cancellation).await {
                Ok(()) => engine.set_state(&task_id, DownloadState::Completed),
                Err(error) if error == "__DOWNLOADX_CANCELLED__" => engine.set_state(&task_id, DownloadState::Cancelled),
                Err(_) => engine.set_state(&task_id, DownloadState::Failed),
            }
        });
        Ok(id)
    }

    pub fn cancel(&self, id: &str) -> Result<(), String> {
        let state = self.downloads.lock().map_err(|_| "Download state is unavailable.")?
            .get(id).map(|item| item.state);
        match state {
            Some(DownloadState::Connecting | DownloadState::Downloading) => {},
            Some(DownloadState::Completed) => return Err("This download has already completed.".into()),
            Some(DownloadState::Cancelled) => return Err("This download is already cancelled.".into()),
            Some(DownloadState::Failed) => return Err("This download has already failed.".into()),
            Some(_) => return Err("This download cannot be cancelled in its current state.".into()),
            None => return Err("Download not found.".into()),
        }
        let tasks = self.cancellations.lock().map_err(|_| "Download controls are unavailable.")?;
        let token = tasks.get(id).ok_or("Download task is no longer active.")?;
        token.cancel();
        Ok(())
    }

    fn set_state(&self, id: &str, state: DownloadState) {
        if let Ok(mut map) = self.downloads.lock() { if let Some(item) = map.get_mut(id) { item.state = state; if state == DownloadState::Completed { item.progress = 1.0; item.bytes_per_second = 0; } } }
        if matches!(state, DownloadState::Completed | DownloadState::Cancelled | DownloadState::Failed) {
            if let Ok(mut tasks) = self.cancellations.lock() { tasks.remove(id); }
        }
    }

    async fn transfer(&self, id: String, url: String, directory: PathBuf, cancellation: CancellationToken) -> Result<(), String> {
        let file_name = {
            let map = self.downloads.lock().map_err(|_| "Download state is unavailable.")?;
            map.get(&id).ok_or("Download task no longer exists.")?.file_name.clone()
        };
        fs::create_dir_all(&directory).await.map_err(|e| format!("Cannot create destination folder: {e}"))?;
        let final_path = directory.join(&file_name);
        if fs::try_exists(&final_path).await.unwrap_or(false) {
            return Err(format!("A file named {file_name} already exists in the destination folder."));
        }
        let temporary_path = directory.join(format!(".downloadx-{id}.part"));
        let result = async {
            let response = tokio::select! {
                _ = cancellation.cancelled() => return Err("__DOWNLOADX_CANCELLED__".into()),
                result = self.client.get(&url).send() => result.map_err(|e| format!("Connection failed: {e}"))?,
            };
            if !response.status().is_success() { return Err(format!("Server returned HTTP {}.", response.status().as_u16())); }
            let total = response.content_length();
            if let Ok(mut map) = self.downloads.lock() {
                if let Some(item) = map.get_mut(&id) { item.state = DownloadState::Downloading; item.total_bytes = total; }
            }
            let mut file = OpenOptions::new().write(true).create_new(true).open(&temporary_path)
                .await.map_err(|e| format!("Cannot create temporary file: {e}"))?;
            let mut stream = response.bytes_stream();
            let started = Instant::now();
            let mut received: u64 = 0;
            loop {
                let next = tokio::select! {
                    _ = cancellation.cancelled() => { drop(file); return Err("__DOWNLOADX_CANCELLED__".into()); },
                    value = stream.next() => value,
                };
                let Some(next) = next else { break; };
                let chunk = next.map_err(|e| format!("Transfer interrupted: {e}"))?;
                file.write_all(&chunk).await.map_err(|e| format!("Disk write failed: {e}"))?;
                received = received.saturating_add(chunk.len() as u64);
                if let Ok(mut map) = self.downloads.lock() {
                    if let Some(item) = map.get_mut(&id) {
                        item.downloaded_bytes = received;
                        item.progress = total.filter(|n| *n > 0).map(|n| (received as f64 / n as f64).clamp(0.0,1.0)).unwrap_or(0.0);
                        item.bytes_per_second = (received as f64 / started.elapsed().as_secs_f64().max(0.001)) as u64;
                    }
                }
            }
            file.flush().await.map_err(|e| format!("Disk flush failed: {e}"))?;
            file.sync_all().await.map_err(|e| format!("Could not sync downloaded file: {e}"))?;
            drop(file);
            if let Some(expected) = total { if received != expected { return Err(format!("Incomplete transfer: received {received} of {expected} bytes.")); } }
            if fs::try_exists(&final_path).await.unwrap_or(false) { return Err("Destination file appeared during download; refusing to overwrite it.".into()); }
            fs::rename(&temporary_path, &final_path).await.map_err(|e| format!("Could not finalize download: {e}"))?;
            Ok::<(), String>(())
        }.await;
        if result.is_err() { let _ = fs::remove_file(&temporary_path).await; }
        result?;
        Ok(())
    }
}

fn safe_file_name(raw: &str) -> String {
    let cleaned: String = raw.chars().map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') { '_' } else { c }).collect();
    let trimmed = cleaned.trim_matches(|c: char| c == ' ' || c == '.');
    if trimmed.is_empty() { "download.bin".into() } else { trimmed.chars().take(180).collect() }
}

#[cfg(test)]
mod tests {
    use super::safe_file_name;

    #[test]
    fn sanitizes_windows_unsafe_filename_characters() {
        assert_eq!(safe_file_name("bad:name?.zip"), "bad_name_.zip");
    }

    #[test]
    fn uses_fallback_for_empty_filename() {
        assert_eq!(safe_file_name("..."), "download.bin");
    }
}
