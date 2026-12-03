use downloadx_core::{DownloadState, DownloadSummary};
use futures_util::StreamExt;
use reqwest::Client;
use rusqlite::{params, Connection};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{fs, fs::OpenOptions, io::AsyncWriteExt, sync::Semaphore};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

const GLOBAL_SEGMENT_CONNECTION_BUDGET: usize = 16;

#[derive(Clone)]
pub struct DownloadEngine {
    client: Client,
    downloads: Arc<Mutex<HashMap<String, DownloadSummary>>>,
    cancellations: Arc<Mutex<HashMap<String, CancellationToken>>>,
    pause_requests: Arc<Mutex<HashSet<String>>>,
    database: Arc<Mutex<Connection>>,
    segment_budget: Arc<Semaphore>,
}

impl DownloadEngine {
    pub fn new(database_path: PathBuf) -> Result<Self, String> {
        if let Some(parent) = database_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Cannot create DownloadX data directory: {e}"))?;
        }

        let database = Connection::open(&database_path)
            .map_err(|e| format!("Cannot open download history database: {e}"))?;
        database
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = FULL;
                 CREATE TABLE IF NOT EXISTS downloads (
                     id TEXT PRIMARY KEY NOT NULL,
                     payload TEXT NOT NULL,
                     updated_at INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_downloads_updated
                     ON downloads(updated_at DESC);",
            )
            .map_err(|e| format!("Cannot initialize download history database: {e}"))?;

        let mut recovered = HashMap::new();
        {
            let mut statement = database
                .prepare("SELECT payload FROM downloads ORDER BY updated_at DESC")
                .map_err(|e| format!("Cannot read download history: {e}"))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| format!("Cannot query download history: {e}"))?;
            for row in rows {
                let payload = row.map_err(|e| format!("Cannot read a download history row: {e}"))?;
                let mut item: DownloadSummary = serde_json::from_str(&payload)
                    .map_err(|e| format!("Download history contains invalid data: {e}"))?;
                if matches!(
                    item.state,
                    DownloadState::Connecting | DownloadState::Downloading | DownloadState::Paused
                ) {
                    item.state = DownloadState::Interrupted;
                    item.bytes_per_second = 0;
                    recovered.insert(item.id.clone(), item);
                } else {
                    recovered.insert(item.id.clone(), item);
                }
            }
        }

        let engine = Self {
            client: Client::builder()
                .connect_timeout(Duration::from_secs(20))
                // Bound stalled reads without imposing a total-download deadline.
                .read_timeout(Duration::from_secs(60))
                .user_agent("DownloadX Ultimate/0.1.0")
                .build()
                .map_err(|e| format!("Cannot initialize HTTP client: {e}"))?,
            downloads: Arc::new(Mutex::new(recovered)),
            cancellations: Arc::new(Mutex::new(HashMap::new())),
            pause_requests: Arc::new(Mutex::new(HashSet::new())),
            database: Arc::new(Mutex::new(database)),
            segment_budget: Arc::new(Semaphore::new(GLOBAL_SEGMENT_CONNECTION_BUDGET)),
        };

        let ids = engine
            .downloads
            .lock()
            .map_err(|_| "Download history is unavailable.".to_string())?
            .values()
            .filter(|item| item.state == DownloadState::Interrupted)
            .map(|item| item.id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            engine.persist(&id)?;
        }

        Ok(engine)
    }

    pub fn list(&self) -> Vec<DownloadSummary> {
        let mut items = self
            .downloads
            .lock()
            .map(|m| m.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        items.sort_by(|a, b| b.file_name.to_lowercase().cmp(&a.file_name.to_lowercase()));
        items
    }

    pub fn start(&self, raw_url: String, destination: String, local_address: Option<String>) -> Result<String, String> {
        let local_address = local_address
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        if let Some(address) = local_address.as_deref() {
            let parsed = address.parse::<std::net::IpAddr>()
                .map_err(|_| "The selected network source address is not a valid IP address.".to_string())?;
            if !crate::network::is_supported_source_ip(parsed) {
                return Err("Choose a supported unicast source IP. IPv6 link-local addresses are not supported until interface-scoped socket binding is available.".into());
            }
            crate::network::validate_source_address(address)?;
        }
        let parsed = Url::parse(&raw_url).map_err(|_| "Enter a valid HTTP or HTTPS URL.".to_string())?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("Only HTTP and HTTPS downloads are supported in this milestone.".into());
        }
        let host = parsed.host_str().ok_or("The URL has no valid host.")?.to_string();
        let segment = parsed
            .path_segments()
            .and_then(|parts| parts.filter(|p| !p.is_empty()).last())
            .unwrap_or("download.bin");
        let file_name = safe_file_name(segment);
        if destination.trim().is_empty() {
            return Err("Choose a destination folder first.".into());
        }
        let directory = PathBuf::from(destination.trim());
        let id = Uuid::new_v4().to_string();
        let item = DownloadSummary {
            id: id.clone(),
            file_name,
            source_host: host,
            destination: directory.display().to_string(),
            state: DownloadState::Connecting,
            progress: 0.0,
            downloaded_bytes: 0,
            total_bytes: None,
            bytes_per_second: 0,
            connections: 1,
            source_url: Some(raw_url.clone()),
            etag: None,
            last_modified: None,
            local_address: local_address.clone(),
        };
        self.downloads
            .lock()
            .map_err(|_| "Download state is unavailable.".to_string())?
            .insert(id.clone(), item);
        if let Err(error) = self.persist(&id) {
            if let Ok(mut items) = self.downloads.lock() {
                items.remove(&id);
            }
            return Err(error);
        }

        let cancellation = CancellationToken::new();
        if let Ok(mut tasks) = self.cancellations.lock() {
            tasks.insert(id.clone(), cancellation.clone());
        }
        let engine = self.clone();
        let task_id = id.clone();
        tauri::async_runtime::spawn(async move {
            match engine
                .transfer(task_id.clone(), raw_url, directory, cancellation)
                .await
            {
                Ok(()) => engine.set_state(&task_id, DownloadState::Completed),
                Err(error) if error == "__DOWNLOADX_PAUSED__" => {
                    engine.set_state(&task_id, DownloadState::Paused)
                }
                Err(error) if error == "__DOWNLOADX_CANCELLED__" => {
                    engine.set_state(&task_id, DownloadState::Cancelled)
                }
                Err(_) => engine.set_state(&task_id, DownloadState::Failed),
            }
        });
        Ok(id)
    }

    pub fn pause(&self, id: &str) -> Result<(), String> {
        let state = self.downloads.lock().map_err(|_| "Download state is unavailable.")?.get(id).map(|item| item.state);
        match state {
            Some(DownloadState::Connecting | DownloadState::Downloading) => {},
            Some(_) => return Err("Only an active download can be paused.".into()),
            None => return Err("Download not found.".into()),
        }
        self.pause_requests.lock().map_err(|_| "Download controls are unavailable.")?.insert(id.to_string());
        let tasks = self.cancellations.lock().map_err(|_| "Download controls are unavailable.")?;
        tasks.get(id).ok_or("Download task is no longer active.")?.cancel();
        Ok(())
    }

    pub fn resume(&self, id: &str) -> Result<(), String> {
        let item = self.downloads.lock().map_err(|_| "Download state is unavailable.")?.get(id).cloned().ok_or("Download not found.")?;
        if !matches!(item.state, DownloadState::Paused | DownloadState::Interrupted | DownloadState::Failed) {
            return Err("Only paused, interrupted or failed downloads can be resumed.".into());
        }
        let url = item.source_url.clone().ok_or("This history item has no saved source URL and cannot be resumed.")?;
        // The saved source IP may have disappeared or moved while the app was closed.
        // Revalidate before changing state or spawning the transfer.
        if let Some(address) = item.local_address.as_deref() {
            crate::network::validate_source_address(address)?;
        }
        let directory = PathBuf::from(&item.destination);
        if let Ok(mut map) = self.downloads.lock() { if let Some(value) = map.get_mut(id) { value.state = DownloadState::Connecting; value.bytes_per_second = 0; } }
        self.persist(id)?;
        let token = CancellationToken::new();
        self.cancellations.lock().map_err(|_| "Download controls are unavailable.")?.insert(id.to_string(), token.clone());
        let engine = self.clone(); let task_id = id.to_string();
        tauri::async_runtime::spawn(async move {
            match engine.transfer(task_id.clone(), url, directory, token).await {
                Ok(()) => engine.set_state(&task_id, DownloadState::Completed),
                Err(error) if error == "__DOWNLOADX_PAUSED__" => engine.set_state(&task_id, DownloadState::Paused),
                Err(error) if error == "__DOWNLOADX_CANCELLED__" => engine.set_state(&task_id, DownloadState::Cancelled),
                Err(_) => engine.set_state(&task_id, DownloadState::Failed),
            }
        });
        Ok(())
    }

    pub fn cancel(&self, id: &str) -> Result<(), String> {
        let state = self
            .downloads
            .lock()
            .map_err(|_| "Download state is unavailable.")?
            .get(id)
            .map(|item| item.state);
        match state {
            Some(DownloadState::Connecting | DownloadState::Downloading) => {}
            Some(DownloadState::Completed) => {
                return Err("This download has already completed.".into())
            }
            Some(DownloadState::Cancelled) => {
                return Err("This download is already cancelled.".into())
            }
            Some(DownloadState::Failed) => return Err("This download has already failed.".into()),
            Some(_) => return Err("This download cannot be cancelled in its current state.".into()),
            None => return Err("Download not found.".into()),
        }
        // A user cancel must win over a queued pause request.
        if let Ok(mut pauses) = self.pause_requests.lock() {
            pauses.remove(id);
        }
        let tasks = self
            .cancellations
            .lock()
            .map_err(|_| "Download controls are unavailable.")?;
        let token = tasks.get(id).ok_or("Download task is no longer active.")?;
        token.cancel();
        Ok(())
    }

    fn persist(&self, id: &str) -> Result<(), String> {
        let snapshot = self
            .downloads
            .lock()
            .map_err(|_| "Download state is unavailable.".to_string())?
            .get(id)
            .cloned()
            .ok_or_else(|| "Download history item no longer exists.".to_string())?;
        let payload = serde_json::to_string(&snapshot)
            .map_err(|e| format!("Cannot serialize download history: {e}"))?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        self.database
            .lock()
            .map_err(|_| "Download history database is unavailable.".to_string())?
            .execute(
                "INSERT INTO downloads (id, payload, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET payload = excluded.payload, updated_at = excluded.updated_at",
                params![snapshot.id, payload, timestamp],
            )
            .map_err(|e| format!("Cannot save download history: {e}"))?;
        Ok(())
    }

    fn set_state(&self, id: &str, state: DownloadState) {
        if let Ok(mut map) = self.downloads.lock() {
            if let Some(item) = map.get_mut(id) {
                item.state = state;
                if state == DownloadState::Completed {
                    item.progress = 1.0;
                    if let Some(total) = item.total_bytes {
                        item.downloaded_bytes = total;
                    }
                }
                item.bytes_per_second = 0;
            }
        }
        let _ = self.persist(id);
        if matches!(
            state,
            DownloadState::Completed | DownloadState::Cancelled | DownloadState::Failed | DownloadState::Paused
        ) {
            if let Ok(mut tasks) = self.cancellations.lock() {
                tasks.remove(id);
            }
        }
    }

    async fn transfer(
        &self,
        id: String,
        url: String,
        directory: PathBuf,
        cancellation: CancellationToken,
    ) -> Result<(), String> {
        let (file_name, mut saved_etag, mut saved_modified, selected_local_address) = {
            let map = self.downloads.lock().map_err(|_| "Download state is unavailable.")?;
            let item = map.get(&id).ok_or("Download task no longer exists.")?;
            (item.file_name.clone(), item.etag.clone(), item.last_modified.clone(), item.local_address.clone())
        };
        // Reqwest's local_address binds each newly-created socket to this adapter's
        // local IP. It is supported on Windows; interface-name binding is not.
        let transfer_client = if let Some(address) = selected_local_address.as_deref() {
            let ip = address.parse::<std::net::IpAddr>()
                .map_err(|_| "The saved network source IP is invalid; choose an adapter again.".to_string())?;
            Client::builder()
                .connect_timeout(Duration::from_secs(20))
                .read_timeout(Duration::from_secs(60))
                .user_agent("DownloadX Ultimate/0.1.0")
                .local_address(ip)
                .build()
                .map_err(|error| format!("Could not bind the selected network source address: {error}"))?
        } else {
            self.client.clone()
        };
        fs::create_dir_all(&directory).await.map_err(|e| format!("Cannot create destination folder: {e}"))?;
        let final_path = directory.join(&file_name);
        if fs::try_exists(&final_path).await.unwrap_or(false) {
            return Err(format!("A file named {file_name} already exists in the destination folder."));
        }
        let temporary_path = directory.join(format!(".downloadx-{id}.part"));
        let result = async {
            let offset = match fs::metadata(&temporary_path).await {
                Ok(meta) => meta.len(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
                Err(error) => return Err(format!("Cannot inspect partial download: {error}")),
            };
            // New downloads use segmented mode only after a real 0-0 range
            // probe confirms byte ranges, a known size, and a stable validator.
            // Existing partial single-stream files continue through the strict
            // validator-aware resume path below.
            if offset == 0 {
                let probe = tokio::select! {
                    _ = cancellation.cancelled() => {
                        let requested_pause = self.pause_requests.lock().map(|mut set| set.remove(&id)).unwrap_or(false);
                        return Err(if requested_pause { "__DOWNLOADX_PAUSED__".into() } else { "__DOWNLOADX_CANCELLED__".into() });
                    },
                    result = crate::probe::probe(&url) => result.ok(),
                };
                if let Some(capabilities) = probe {
                    // Make validators discovered by the initial probe available to
                    // automatic mid-stream recovery in this same transfer session.
                    saved_etag = capabilities.etag.clone();
                    saved_modified = capabilities.last_modified.clone();
                    if capabilities.supports_ranges
                        && capabilities.content_length.is_some_and(|size| size >= crate::segmented::MIN_SEGMENT_SIZE * 2)
                        && (capabilities.etag.is_some() || capabilities.last_modified.is_some())
                    {
                        let total = capabilities.content_length.unwrap();
                        let connections = crate::segmented::plan_segments(total, 8)?.len() as u16;
                        if let Ok(mut map) = self.downloads.lock() {
                            if let Some(item) = map.get_mut(&id) {
                                item.state = DownloadState::Downloading;
                                item.total_bytes = Some(total);
                                item.downloaded_bytes = 0;
                                item.progress = 0.0;
                                item.connections = connections;
                                item.etag = capabilities.etag.clone();
                                item.last_modified = capabilities.last_modified.clone();
                            }
                        }
                        self.persist(&id)?;
                        let telemetry = Arc::new(Mutex::new((Instant::now(), 0u64, 0u64, Instant::now())));
                        let telemetry_clock = telemetry.clone();
                        let telemetry_engine = self.clone();
                        let telemetry_id = id.clone();
                        let on_progress: Arc<dyn Fn(u64) + Send + Sync> = Arc::new(move |received| {
                            let now = Instant::now();
                            let (speed, should_persist) = if let Ok(mut sample) = telemetry_clock.lock() {
                                if now.duration_since(sample.0) >= Duration::from_millis(500) {
                                    let elapsed = now.duration_since(sample.0).as_secs_f64().max(0.001);
                                    sample.2 = (received.saturating_sub(sample.1) as f64 / elapsed) as u64;
                                    sample.0 = now;
                                    sample.1 = received;
                                }
                                let persist = now.duration_since(sample.3) >= Duration::from_secs(1);
                                if persist { sample.3 = now; }
                                (sample.2, persist)
                            } else { (0, false) };
                            if let Ok(mut map) = telemetry_engine.downloads.lock() {
                                if let Some(item) = map.get_mut(&telemetry_id) {
                                    item.downloaded_bytes = received.min(total);
                                    item.progress = (received as f64 / total as f64).clamp(0.0, 1.0);
                                    item.bytes_per_second = speed;
                                }
                            }
                            if should_persist { let _ = telemetry_engine.persist(&telemetry_id); }
                        });
                        let assembled = crate::segmented::download_segmented(
                            &transfer_client,
                            &capabilities.final_url,
                            &directory,
                            &id,
                            total,
                            connections,
                            capabilities.etag.as_deref(),
                            capabilities.last_modified.as_deref(),
                            cancellation.clone(),
                            self.segment_budget.clone(),
                            on_progress,
                        ).await;
                        let assembled = match assembled {
                            Ok(path) => path,
                            Err(error) if error == "__DOWNLOADX_CANCELLED__" => {
                                let requested_pause = self.pause_requests.lock().map(|mut set| set.remove(&id)).unwrap_or(false);
                                if !requested_pause {
                                    crate::segmented::cleanup_segmented_state(&directory, &id).await?;
                                    if let Ok(mut map) = self.downloads.lock() {
                                        if let Some(item) = map.get_mut(&id) {
                                            item.downloaded_bytes = 0;
                                            item.progress = 0.0;
                                            item.bytes_per_second = 0;
                                        }
                                    }
                                }
                                self.persist(&id)?;
                                return Err(if requested_pause { "__DOWNLOADX_PAUSED__".into() } else { "__DOWNLOADX_CANCELLED__".into() });
                            }
                            Err(error) => {
                                // Completed segment bytes remain durable and are
                                // restored by the resume manifest on the next attempt.
                                if let Ok(mut map) = self.downloads.lock() {
                                    if let Some(item) = map.get_mut(&id) {
                                        item.bytes_per_second = 0;
                                    }
                                }
                                self.persist(&id)?;
                                return Err(error);
                            },
                        };
                        if fs::try_exists(&final_path).await.unwrap_or(false) {
                            let _ = fs::remove_file(&assembled).await;
                            return Err("Destination file appeared during download; refusing to overwrite it.".into());
                        }
                        fs::rename(&assembled, &final_path).await
                            .map_err(|e| format!("Could not finalize segmented download: {e}"))?;
                        crate::segmented::cleanup_segmented_state(&directory, &id).await?;
                        if let Ok(mut map) = self.downloads.lock() {
                            if let Some(item) = map.get_mut(&id) {
                                item.downloaded_bytes = total;
                                item.progress = 1.0;
                                item.connections = connections;
                            }
                        }
                        self.persist(&id)?;
                        return Ok(());
                    }
                }
            }

            if offset == 0 {
                // If the probe no longer qualifies for segmented mode, never
                // leave old segment state beside a single-stream fallback.
                crate::segmented::cleanup_segmented_state(&directory, &id).await?;
            }
            let mut request = transfer_client.get(&url);
            // A byte offset alone is not enough to prove that the remote object
            // is unchanged. Without a saved validator, restart from byte zero.
            if offset > 0 {
                if let Some(validator) = saved_etag.as_ref().or(saved_modified.as_ref()) {
                    request = request
                        .header(reqwest::header::RANGE, format!("bytes={offset}-"))
                        .header(reqwest::header::IF_RANGE, validator);
                }
            }
            // Retry transient server overload responses before consuming a body.
            // The request is bodyless, so Reqwest can safely clone it for each attempt.
            let mut retry_attempt = 0u64;
            let response = loop {
                let retry_request = request.try_clone()
                    .ok_or_else(|| "Cannot safely retry this download request.".to_string())?;
                let response = tokio::select! {
                    _ = cancellation.cancelled() => {
                        let requested_pause = self.pause_requests.lock().map(|mut set| set.remove(&id)).unwrap_or(false);
                        return Err(if requested_pause { "__DOWNLOADX_PAUSED__".into() } else { "__DOWNLOADX_CANCELLED__".into() });
                    },
                    result = retry_request.send() => result.map_err(|e| format!("Connection failed: {e}"))?,
                };
                if crate::segmented::is_transient_server_status(response.status()) && retry_attempt < 3 {
                    let delay = crate::segmented::transient_retry_delay(response.headers(), retry_attempt);
                    drop(response);
                    retry_attempt += 1;
                    tokio::select! {
                        _ = cancellation.cancelled() => {
                            let requested_pause = self.pause_requests.lock().map(|mut set| set.remove(&id)).unwrap_or(false);
                            return Err(if requested_pause { "__DOWNLOADX_PAUSED__".into() } else { "__DOWNLOADX_CANCELLED__".into() });
                        },
                        _ = tokio::time::sleep(delay) => {}
                    }
                    continue;
                }
                break response;
            };
            let status = response.status();
            let mut append = false;
            let total;
            if offset > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT {
                let range = response.headers().get(reqwest::header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).ok_or("Server omitted Content-Range while resuming.")?;
                let (start, end, full) = parse_content_range(range).ok_or("Server returned an invalid Content-Range while resuming.")?;
                if start != offset || end < start || full <= end || end + 1 != full {
                    return Err("Server returned a mismatched byte range; partial data was preserved.".into());
                }
                if response.content_length().is_some_and(|length| length != end - start + 1) {
                    return Err("Server returned an inconsistent range length; partial data was preserved.".into());
                }
                let response_etag = response.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok());
                let response_modified = response.headers().get(reqwest::header::LAST_MODIFIED).and_then(|v| v.to_str().ok());
                if saved_etag.as_deref().is_some_and(|v| response_etag != Some(v))
                    || (saved_etag.is_none() && saved_modified.as_deref().is_some_and(|v| response_modified != Some(v))) {
                    return Err("The remote file changed; partial data was preserved and cannot be safely appended.".into());
                }
                total = Some(full);
                append = true;
            } else if offset > 0 && status == reqwest::StatusCode::OK {
                // If-Range failed, no validator was available, or the server
                // ignored Range: safely restart from byte zero.
                total = response.content_length();
            } else if status == reqwest::StatusCode::PARTIAL_CONTENT {
                return Err("Server returned partial content without a validated resume request.".into());
            } else {
                if !status.is_success() {
                    return Err(format!("Server returned HTTP {}.", status.as_u16()));
                }
                total = response.content_length();
            }
            if let Ok(mut map) = self.downloads.lock() {
                if let Some(item) = map.get_mut(&id) {
                    item.state = DownloadState::Downloading;
                    item.total_bytes = total;
                    item.etag = response.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()).map(str::to_owned).or(item.etag.clone());
                    item.last_modified = response.headers().get(reqwest::header::LAST_MODIFIED).and_then(|v| v.to_str().ok()).map(str::to_owned).or(item.last_modified.clone());
                    if !append { item.downloaded_bytes = 0; }
                }
            }
            self.persist(&id)?;
            let mut options = OpenOptions::new();
            options.write(true).create(true);
            if append { options.append(true); } else { options.truncate(true); }
            let mut file = options.open(&temporary_path).await.map_err(|e| format!("Cannot open temporary file: {e}"))?;
            let mut stream = response.bytes_stream();
            let started = Instant::now();
            let mut last_persist = Instant::now();
            let mut received = if append { offset } else { 0 };
            loop {
                let next = tokio::select! {
                    _ = cancellation.cancelled() => {
                        file.flush().await.map_err(|e| format!("Cannot flush paused download: {e}"))?;
                        file.sync_all().await.map_err(|e| format!("Cannot sync paused download: {e}"))?;
                        drop(file);
                        let requested_pause = self.pause_requests.lock().map(|mut set| set.remove(&id)).unwrap_or(false);
                        return Err(if requested_pause { "__DOWNLOADX_PAUSED__".into() } else { "__DOWNLOADX_CANCELLED__".into() });
                    },
                    value = stream.next() => value,
                };
                let Some(next) = next else { break; };
                let chunk = match next {
                    Ok(chunk) => chunk,
                    Err(stream_error) => {
                        // A dropped response body can be resumed only from an exact
                        // byte offset protected by the same strong/weak HTTP validator.
                        let validator = saved_etag.as_deref().or(saved_modified.as_deref())
                            .ok_or_else(|| format!("Transfer interrupted and the server supplied no validator for safe automatic resume: {stream_error}"))?;
                        file.flush().await.map_err(|e| format!("Cannot flush interrupted download: {e}"))?;
                        file.sync_all().await.map_err(|e| format!("Cannot sync interrupted download: {e}"))?;
                        if retry_attempt >= 3 {
                            return Err(format!("Transfer interrupted after {retry_attempt} automatic resume attempts: {stream_error}"));
                        }
                        let resumed = loop {
                            let retry_request = transfer_client.get(&url)
                                .header(reqwest::header::RANGE, format!("bytes={received}-"))
                                .header(reqwest::header::IF_RANGE, validator);
                            let resumed = tokio::select! {
                                _ = cancellation.cancelled() => {
                                    let requested_pause = self.pause_requests.lock().map(|mut set| set.remove(&id)).unwrap_or(false);
                                    return Err(if requested_pause { "__DOWNLOADX_PAUSED__".into() } else { "__DOWNLOADX_CANCELLED__".into() });
                                },
                                result = retry_request.send() => result.map_err(|e| format!("Automatic resume request failed: {e}"))?,
                            };
                            if crate::segmented::is_transient_server_status(resumed.status()) && retry_attempt < 3 {
                                let delay = crate::segmented::transient_retry_delay(resumed.headers(), retry_attempt);
                                drop(resumed);
                                retry_attempt += 1;
                                tokio::select! {
                                    _ = cancellation.cancelled() => {
                                        let requested_pause = self.pause_requests.lock().map(|mut set| set.remove(&id)).unwrap_or(false);
                                        return Err(if requested_pause { "__DOWNLOADX_PAUSED__".into() } else { "__DOWNLOADX_CANCELLED__".into() });
                                    },
                                    _ = tokio::time::sleep(delay) => {}
                                }
                                continue;
                            }
                            break resumed;
                        };
                        if resumed.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                            return Err(format!("Automatic resume refused HTTP {}; partial data was preserved.", resumed.status().as_u16()));
                        }
                        let range_header = resumed.headers().get(reqwest::header::CONTENT_RANGE)
                            .and_then(|value| value.to_str().ok())
                            .ok_or("Automatic resume response omitted Content-Range; partial data was preserved.")?;
                        let (range_start, range_end, range_total) = parse_content_range(range_header)
                            .ok_or("Automatic resume response had an invalid Content-Range; partial data was preserved.")?;
                        if range_start != received || range_end + 1 != range_total
                            || total.is_some_and(|expected| expected != range_total) {
                            return Err("Automatic resume response did not continue at the exact saved offset; partial data was preserved.".into());
                        }
                        let resumed_etag = resumed.headers().get(reqwest::header::ETAG).and_then(|value| value.to_str().ok());
                        let resumed_modified = resumed.headers().get(reqwest::header::LAST_MODIFIED).and_then(|value| value.to_str().ok());
                        if (saved_etag.is_some() && resumed_etag != saved_etag.as_deref())
                            || (saved_etag.is_none() && saved_modified.is_some() && resumed_modified != saved_modified.as_deref()) {
                            return Err("Remote validator changed during automatic resume; partial data was preserved.".into());
                        }
                        if resumed.content_length().is_some_and(|length| length != range_end - range_start + 1) {
                            return Err("Automatic resume response length did not match Content-Range; partial data was preserved.".into());
                        }
                        retry_attempt += 1;
                        stream = resumed.bytes_stream();
                        continue;
                    }
                };
                file.write_all(&chunk).await.map_err(|e| format!("Disk write failed: {e}"))?;
                received = received.saturating_add(chunk.len() as u64);
                if let Ok(mut map) = self.downloads.lock() {
                    if let Some(item) = map.get_mut(&id) {
                        item.downloaded_bytes = received;
                        item.progress = total.filter(|n| *n > 0).map(|n| (received as f64 / n as f64).clamp(0.0, 1.0)).unwrap_or(0.0);
                        item.bytes_per_second = (received.saturating_sub(if append { offset } else { 0 }) as f64 / started.elapsed().as_secs_f64().max(0.001)) as u64;
                    }
                }
                if last_persist.elapsed() >= Duration::from_secs(1) { self.persist(&id)?; last_persist = Instant::now(); }
            }
            file.flush().await.map_err(|e| format!("Disk flush failed: {e}"))?;
            file.sync_all().await.map_err(|e| format!("Could not sync downloaded file: {e}"))?;
            drop(file);
            if let Some(expected) = total {
                if received != expected { return Err(format!("Incomplete transfer: received {received} of {expected} bytes.")); }
            }
            if fs::try_exists(&final_path).await.unwrap_or(false) {
                return Err("Destination file appeared during download; refusing to overwrite it.".into());
            }
            fs::rename(&temporary_path, &final_path).await.map_err(|e| format!("Could not finalize download: {e}"))?;
            Ok::<(), String>(())
        }.await;
        // Keep partial bytes after recoverable failures so users can retry.
        // Explicit cancellation is the only action that discards partial data.
        if result.as_ref().err().is_some_and(|e| e == "__DOWNLOADX_CANCELLED__") {
            let _ = fs::remove_file(&temporary_path).await;
        }
        result?;
        Ok(())
    }

}

fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let value = value.strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let start: u64 = start.parse().ok()?;
    let end: u64 = end.parse().ok()?;
    let total: u64 = total.parse().ok()?;
    if start > end || end >= total { return None; }
    Some((start, end, total))
}

fn safe_file_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c == ' ' || c == '.');
    if trimmed.is_empty() {
        "download.bin".into()
    } else {
        trimmed.chars().take(180).collect()
    }
}

#[cfg(test)]
mod tests {
    use tokio_util::sync::CancellationToken;
    use super::{parse_content_range, safe_file_name, DownloadEngine};
    use downloadx_core::{DownloadState, DownloadSummary};
    use std::{path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

    fn temporary_database() -> PathBuf {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("downloadx-test-{stamp}.sqlite3"))
    }

    #[test]
    fn parses_valid_content_range_for_resume() {
        assert_eq!(parse_content_range("bytes 500-999/2000"), Some((500, 999, 2000)));
        assert_eq!(parse_content_range("bytes 0-0/1"), Some((0, 0, 1)));
    }

    #[test]
    fn rejects_invalid_content_range_for_resume() {
        assert_eq!(parse_content_range("bytes 500-999/*"), None);
        assert_eq!(parse_content_range("items 500-999/2000"), None);
        assert_eq!(parse_content_range("bytes 9-2/2000"), None);
        assert_eq!(parse_content_range("bytes 0-2000/2000"), None);
    }

    #[test]
    fn sanitizes_windows_unsafe_filename_characters() {
        assert_eq!(safe_file_name("bad:name?.zip"), "bad_name_.zip");
    }

    #[test]
    fn uses_fallback_for_empty_filename() {
        assert_eq!(safe_file_name("..."), "download.bin");
    }

    #[test]
    fn persists_and_restores_download_history() {
        let path = temporary_database();
        let engine = DownloadEngine::new(path.clone()).unwrap();
        let item = DownloadSummary {
            id: "history-test".into(),
            file_name: "archive.zip".into(),
            source_host: "example.com".into(),
            destination: "C:/Downloads".into(),
            state: DownloadState::Completed,
            progress: 1.0,
            downloaded_bytes: 2048,
            total_bytes: Some(2048),
            bytes_per_second: 0,
            connections: 1,
            source_url: None,
            etag: None,
            last_modified: None,
            local_address: None,
        };
        engine.downloads.lock().unwrap().insert(item.id.clone(), item);
        engine.persist("history-test").unwrap();
        drop(engine);

        let restored = DownloadEngine::new(path.clone()).unwrap();
        let items = restored.list();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].file_name, "archive.zip");
        assert_eq!(items[0].state, DownloadState::Completed);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite3-shm"));
        let _ = std::fs::remove_file(path.with_extension("sqlite3-wal"));
    }

    #[test]
    fn marks_in_progress_downloads_interrupted_after_restart() {
        let path = temporary_database();
        let engine = DownloadEngine::new(path.clone()).unwrap();
        let item = DownloadSummary {
            id: "interrupted-test".into(),
            file_name: "partial.zip".into(),
            source_host: "example.com".into(),
            destination: "C:/Downloads".into(),
            state: DownloadState::Downloading,
            progress: 0.4,
            downloaded_bytes: 400,
            total_bytes: Some(1000),
            bytes_per_second: 100,
            connections: 1,
            source_url: None,
            etag: None,
            last_modified: None,
            local_address: None,
        };
        engine.downloads.lock().unwrap().insert(item.id.clone(), item);
        engine.persist("interrupted-test").unwrap();
        drop(engine);

        let restored = DownloadEngine::new(path.clone()).unwrap();
        let item = restored.list().into_iter().next().unwrap();
        assert_eq!(item.state, DownloadState::Interrupted);
        assert_eq!(item.bytes_per_second, 0);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite3-shm"));
        let _ = std::fs::remove_file(path.with_extension("sqlite3-wal"));
    }

    async fn test_engine(
        file_name: &str,
        directory: &std::path::Path,
        source_url: String,
        etag: Option<String>,
    ) -> (DownloadEngine, String) {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let database = std::env::temp_dir().join(format!("downloadx-transfer-{stamp}.sqlite3"));
        let engine = DownloadEngine::new(database).unwrap();
        let id = format!("transfer-{stamp}");
        let parsed = url::Url::parse(&source_url).unwrap();
        let item = DownloadSummary {
            id: id.clone(),
            file_name: file_name.into(),
            source_host: parsed.host_str().unwrap_or("localhost").into(),
            destination: directory.display().to_string(),
            state: DownloadState::Connecting,
            progress: 0.0,
            downloaded_bytes: 0,
            total_bytes: None,
            bytes_per_second: 0,
            connections: 1,
            source_url: Some(source_url),
            etag,
            last_modified: None,
            local_address: None,
        };
        engine.downloads.lock().unwrap().insert(id.clone(), item);
        (engine, id)
    }

    async fn one_shot_http_server(
        full_body: &'static [u8],
        range_body: &'static [u8],
        range_etag: &'static str,
    ) -> (String, tokio::task::JoinHandle<Vec<std::net::IpAddr>>) {
        use std::time::Duration;
        use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener, time::timeout};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut peer_addresses = Vec::new();
            // Fresh transfers perform HEAD, a one-byte range probe, then GET.
            // Resume tests make only one request, so stop accepting after a short idle window.
            for _ in 0..3 {
                let accepted = timeout(Duration::from_secs(2), listener.accept()).await;
                let Ok(Ok((mut socket, peer))) = accepted else { break; };
                peer_addresses.push(peer.ip());
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    if count == 0 { break; }
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") { break; }
                }
                let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
                if request.starts_with("head ") {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                        full_body.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                } else if request.contains("range: bytes=0-0") {
                    socket.write_all(
                        b"HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nContent-Range: bytes 0-0/6\r\nETag: \"v1\"\r\nConnection: close\r\n\r\na"
                    ).await.unwrap();
                } else if request.contains("range: bytes=3-") {
                    let response = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes 3-{}/6\r\nETag: {}\r\nConnection: close\r\n\r\n",
                        range_body.len(), 2 + range_body.len(), range_etag
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                    socket.write_all(range_body).await.unwrap();
                } else {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                        full_body.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                    socket.write_all(full_body).await.unwrap();
                }
            }
            peer_addresses
        });
        (format!("http://{address}/sample.bin"), server)
    }

    async fn transient_retry_http_server() -> (String, tokio::task::JoinHandle<usize>) {
        use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut transfer_attempts = 0usize;
            for _ in 0..4 {
                let Ok((mut socket, _)) = listener.accept().await else { break; };
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    if count == 0 { break; }
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") { break; }
                }
                let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
                if request.starts_with("head ") {
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nETag: \"retry-v1\"\r\nConnection: close\r\n\r\n").await.unwrap();
                } else if request.contains("range: bytes=0-0") {
                    socket.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nContent-Range: bytes 0-0/6\r\nETag: \"retry-v1\"\r\nConnection: close\r\n\r\na").await.unwrap();
                } else {
                    transfer_attempts += 1;
                    if transfer_attempts == 1 {
                        socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                    } else {
                        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nETag: \"retry-v1\"\r\nConnection: close\r\n\r\nabcdef").await.unwrap();
                    }
                }
            }
            transfer_attempts
        });
        (format!("http://{address}/retry.bin"), server)
    }

    #[tokio::test]
    async fn single_stream_retries_transient_503_before_writing_body() {
        let directory = std::env::temp_dir().join(format!(
            "downloadx-single-retry-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let (url, server) = transient_retry_http_server().await;
        let (engine, id) = test_engine("retry.bin", &directory, url.clone(), None).await;
        engine.transfer(id, url, directory.clone(), CancellationToken::new()).await.unwrap();
        assert_eq!(server.await.unwrap(), 2);
        assert_eq!(std::fs::read(directory.join("retry.bin")).unwrap(), b"abcdef");
        let _ = std::fs::remove_dir_all(directory);
    }

    async fn interrupted_body_resume_server() -> (String, tokio::task::JoinHandle<(usize, bool)>) {
        use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut transfer_attempts = 0usize;
            let mut saw_if_range = false;
            for _ in 0..4 {
                let Ok((mut socket, _)) = listener.accept().await else { break; };
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    if count == 0 { break; }
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") { break; }
                }
                let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
                if request.starts_with("head ") {
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nETag: \"resume-v1\"\r\nConnection: close\r\n\r\n").await.unwrap();
                } else if request.contains("range: bytes=0-0") {
                    socket.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nContent-Range: bytes 0-0/6\r\nETag: \"resume-v1\"\r\nConnection: close\r\n\r\na").await.unwrap();
                } else if request.starts_with("get ") && request.contains("range: bytes=3-") {
                    transfer_attempts += 1;
                    saw_if_range = request.contains("if-range: \"resume-v1\"");
                    socket.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\nETag: \"resume-v1\"\r\nConnection: close\r\n\r\ndef").await.unwrap();
                } else {
                    transfer_attempts += 1;
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nETag: \"resume-v1\"\r\nConnection: close\r\n\r\nabc").await.unwrap();
                }
            }
            (transfer_attempts, saw_if_range)
        });
        (format!("http://{address}/resume.bin"), server)
    }

    #[tokio::test]
    async fn resumes_interrupted_single_stream_body_from_validated_offset() {
        let directory = std::env::temp_dir().join(format!(
            "downloadx-body-resume-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let (url, server) = interrupted_body_resume_server().await;
        let (engine, id) = test_engine("resume.bin", &directory, url.clone(), None).await;
        engine.transfer(id, url, directory.clone(), CancellationToken::new()).await.unwrap();
        let (attempts, saw_if_range) = server.await.unwrap();
        assert_eq!(attempts, 2);
        assert!(saw_if_range, "automatic continuation must send the saved If-Range validator");
        assert_eq!(std::fs::read(directory.join("resume.bin")).unwrap(), b"abcdef");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test]
    async fn transfer_downloads_a_complete_file_from_local_http_server() {
        let directory = std::env::temp_dir().join(format!(
            "downloadx-full-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let (url, server) = one_shot_http_server(b"abcdef", b"def", "\"v1\"").await;
        let (engine, id) = test_engine("sample.bin", &directory, url.clone(), None).await;
        engine.transfer(id.clone(), url, directory.clone(), CancellationToken::new()).await.unwrap();
        server.await.unwrap();
        assert_eq!(std::fs::read(directory.join("sample.bin")).unwrap(), b"abcdef");
        let _ = std::fs::remove_dir_all(directory);
    }


    #[tokio::test]
    async fn selected_source_ip_is_used_for_actual_transfer_sockets() {
        // 127.0.0.2 is a valid loopback source on Windows and requires no
        // additional adapter or external network access.
        let directory = std::env::temp_dir().join(format!(
            "downloadx-source-bind-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let (url, server) = one_shot_http_server(b"abcdef", b"def", "\"v1\"").await;
        let (engine, id) = test_engine("sample.bin", &directory, url.clone(), None).await;
        engine.downloads.lock().unwrap().get_mut(&id).unwrap().local_address =
            Some("127.0.0.2".into());

        engine.transfer(id, url, directory.clone(), CancellationToken::new()).await.unwrap();
        let peers = server.await.unwrap();

        assert_eq!(std::fs::read(directory.join("sample.bin")).unwrap(), b"abcdef");
        assert_eq!(peers.len(), 3, "expected HEAD, range probe, and transfer requests");
        assert_eq!(
            peers.last(),
            Some(&"127.0.0.2".parse::<std::net::IpAddr>().unwrap()),
            "the actual download request must originate from the selected source IP"
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test]
    async fn transfer_resumes_only_with_matching_saved_validator() {
        let directory = std::env::temp_dir().join(format!(
            "downloadx-resume-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let (url, server) = one_shot_http_server(b"abcdef", b"def", "\"v1\"").await;
        let (engine, id) = test_engine("sample.bin", &directory, url.clone(), Some("\"v1\"".into())).await;
        std::fs::write(directory.join(format!(".downloadx-{id}.part")), b"abc").unwrap();
        engine.transfer(id, url, directory.clone(), CancellationToken::new()).await.unwrap();
        server.await.unwrap();
        assert_eq!(std::fs::read(directory.join("sample.bin")).unwrap(), b"abcdef");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test]
    async fn transfer_restarts_from_zero_when_no_validator_was_saved() {
        let directory = std::env::temp_dir().join(format!(
            "downloadx-restart-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let (url, server) = one_shot_http_server(b"abcdef", b"def", "\"v1\"").await;
        let (engine, id) = test_engine("sample.bin", &directory, url.clone(), None).await;
        std::fs::write(directory.join(format!(".downloadx-{id}.part")), b"old").unwrap();
        engine.transfer(id, url, directory.clone(), CancellationToken::new()).await.unwrap();
        server.await.unwrap();
        assert_eq!(std::fs::read(directory.join("sample.bin")).unwrap(), b"abcdef");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test]
    async fn transfer_preserves_partial_file_when_remote_validator_changes() {
        let directory = std::env::temp_dir().join(format!(
            "downloadx-validator-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let (url, server) = one_shot_http_server(b"abcdef", b"def", "\"v2\"").await;
        let (engine, id) = test_engine("sample.bin", &directory, url.clone(), Some("\"v1\"".into())).await;
        let partial = directory.join(format!(".downloadx-{id}.part"));
        std::fs::write(&partial, b"abc").unwrap();
        let result = engine.transfer(id, url, directory.clone(), CancellationToken::new()).await;
        server.await.unwrap();
        assert!(result.is_err());
        assert_eq!(std::fs::read(&partial).unwrap(), b"abc");
        assert!(!directory.join("sample.bin").exists());
        let _ = std::fs::remove_dir_all(directory);
    }

}
