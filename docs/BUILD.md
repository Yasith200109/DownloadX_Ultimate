# Windows development setup

## Prerequisites
- Windows 10 or 11 x64.
- Node.js 22 LTS and npm.
- Rust stable with the MSVC toolchain.
- Microsoft C++ Build Tools and the Windows SDK.
- WebView2 Runtime.

## Run the desktop app
1. Clone this repository.
2. Run npm install from the repository root.
3. Run npm run tauri dev.

## Build a Windows installer
Run npm run tauri build. Tauri is configured to produce NSIS and MSI bundles.

## Troubleshooting
- If the Rust build reports a missing application icon, confirm src-tauri/icons/icon.ico is present.
- If WebView2 or MSVC prerequisites are missing, install them before retrying.
- Use cargo test --workspace to run Rust tests and npm run build to validate the frontend independently.
