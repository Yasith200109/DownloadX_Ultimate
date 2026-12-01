use downloadx_core::DownloadSummary;
#[tauri::command]
fn get_downloads() -> Vec<DownloadSummary> { Vec::new() }
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() { tauri::Builder::default().invoke_handler(tauri::generate_handler![get_downloads]).run(tauri::generate_context!()).expect("error while running DownloadX Ultimate"); }