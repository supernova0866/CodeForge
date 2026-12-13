# Dusk Editor (Tauri)

Barebone desktop shell: Rust only does file read/write/list/create/rename/delete (delete goes to the trash)
and Discord presence. Everything else (tree, tabs, workspaces, formatter, RPC text/throttle) is JS in `src/index.html`.

## Build on GitHub Actions
1. Push this folder to a repo's `main` branch (or run the workflow manually).
2. Download the artifact from the finished run: installer under `bundle/`, plus a portable `dusk-editor.exe`.
   The workflow builds Windows only; edit the `os:` matrix for macOS/Linux.

## Local dev (optional)
Needs Rust + Node.
    npm install
    npx tauri icon app-icon.png
    npm run vendor
    npx tauri dev

Workspaces and Discord settings are stored in the webview's localStorage.
