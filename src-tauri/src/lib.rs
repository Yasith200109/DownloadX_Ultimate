mod engine;
use downloadx_core::DownloadSummary;
use engine::DownloadEngine;
use tauri::State;

#[tauri::command]
fn get_downloads(engine: State<'_, DownloadEngine>) -> Vec<DownloadSummary> { engine.list() }

#[tauri::command]
fn start_download(url: String, destination: String, engine: State<'_, DownloadEngine>) -> Result<String, String> {
    engine.start(url, destination)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default().manage(DownloadEngine::new())
        .invoke_handler(tauri::generate_handler![get_downloads, start_download])
        .run(tauri::generate_context!()).expect("error while running DownloadX Ultimate");
}