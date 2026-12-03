mod engine;
mod network;
mod network_binding;
mod probe;
pub mod segmented;

use downloadx_core::{DownloadProbe, DownloadSummary};
use engine::DownloadEngine;
use tauri::{Manager, State};

#[tauri::command]
fn get_network_adapters() -> Result<network::NetworkSnapshot, String> {
    network::discover_adapters()
}

#[tauri::command]
fn get_downloads(engine: State<'_, DownloadEngine>) -> Vec<DownloadSummary> {
    engine.list()
}

#[tauri::command]
async fn probe_download(url: String) -> Result<DownloadProbe, String> {
    probe::probe(&url).await
}

#[tauri::command]
fn start_download(
    url: String,
    destination: String,
    local_address: Option<String>,
    engine: State<'_, DownloadEngine>,
) -> Result<String, String> {
    engine.start(url, destination, local_address)
}

#[tauri::command]
fn pause_download(id: String, engine: State<'_, DownloadEngine>) -> Result<(), String> {
    engine.pause(&id)
}

#[tauri::command]
fn resume_download(id: String, engine: State<'_, DownloadEngine>) -> Result<(), String> {
    engine.resume(&id)
}

#[tauri::command]
fn cancel_download(id: String, engine: State<'_, DownloadEngine>) -> Result<(), String> {
    engine.cancel(&id)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let app_data_dir = app.path().app_data_dir()?;
            let database_path = app_data_dir.join("downloads.sqlite3");
            let engine = DownloadEngine::new(database_path)
                .map_err(std::io::Error::other)?;
            app.manage(engine);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_downloads,
            get_network_adapters,
            probe_download,
            start_download,
            pause_download,
            resume_download,
            cancel_download
        ])
        .run(tauri::generate_context!())
        .expect("error while running DownloadX Ultimate");
}
