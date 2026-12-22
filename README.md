# Ethoria Download Manager

Ethoria is a native download manager in development for Windows 10 and 11 on x64. It uses Rust 2024 and egui through eframe. The goal is reliable downloads with a responsive interface and low idle resource use.

## Version 0.1.0 · Phase 2

Ethoria downloads one direct HTTP or HTTPS file at a time in **Normal** mode. The session starts with an empty library, dark theme and Normal mode. Closing Ethoria clears the list and settings. Saved files stay on disk.

### Download a file

1. In File Explorer, open `target\release` and double-click `ethoria.exe`. The release build opens without a console.
2. Click **New Download**, then press **Ctrl+V** to paste a direct link. Prefer HTTPS. Addresses with embedded usernames or passwords are rejected.
3. Review the filename. Edit it to keep your choice. Otherwise a valid filename from the server can take priority over the name from the final URL, the original URL or the fallback.
4. Keep the Windows Downloads folder or select **Browse**. The next download starts with the last submitted folder.
5. Select **Normal** and click **Start Download**. **Prism** remains available as a preview. Acceleration is unavailable, so choose Normal explicitly to start.
6. Follow the row for measured speed, bytes, progress and estimated time. Sizes use decimal units (1 MB = 1,000,000 bytes). A dotted track indicates an unknown total. The static waveform is decorative.
7. Use **Cancel** to stop a transfer. **Retry** restarts a failed or cancelled transfer from byte zero. Closing the app while busy offers a choice to keep downloading or cancel and exit.

Click the folder icon on a completed row to open its directory. Ethoria never launches the downloaded file. Removing a row clears only its record. Hover over a name for its full path.

Use **Ctrl+F** to search filenames without regard to case and **Esc** to close search or dismiss the draft. Search combines with the selected category. ZIP is separate from Archives. Unrecognized extensions remain under **All Downloads**. Paused stays at zero. Switch themes at the bottom of the sidebar.

### How transfers work

- A background worker starts on the first transfer. It reuses one single-thread Tokio runtime and one Reqwest client with Rustls certificate checks. GET follows up to ten redirects and refuses HTTPS downgrades. The connection timeout is 15 seconds and the read timeout is 30 seconds. There is no whole-file time limit.
- Each attempt has its own cancellation signal and a channel holding only the latest progress snapshot. The UI samples active transfers about five times per second. Once idle it waits for events.
- The worker streams the response through a 256 KiB write buffer to an exclusively created `.part` file beside the destination. It requests unencoded bytes, checks any known length, flushes, syncs and verifies the stored byte count before renaming. Length checks alone cannot verify the source or detect every corruption. With no length or framing, an early clean disconnect can look like a complete response.
- Existing files are preserved. Conflicts use numbered names such as `example (1).zip`. On cancellation or failure, the worker requests deletion through its own partial file handle. A forced exit, system crash or Windows cleanup error may leave a partial file. Ethoria never scans for other partial files to delete.
- URLs, including query strings, remain in the session record for retry. Errors omit the URL. There is no persistent history.

## Build from source

Use stable Rust for `x86_64-pc-windows-msvc`, Cargo, the MSVC C++ build tools and a Windows SDK. The project was built with Rust 1.100.1. The Glow renderer needs a working OpenGL graphics driver.

Open PowerShell in the project folder. On the development computer, run

```powershell
Set-Location "$HOME\Projects\Ethoria"
cargo build --locked
cargo run --locked
```

Close the app before rebuilding it. To build and run the optimized release, use

```powershell
cargo build --release --locked
.\target\release\ethoria.exe
```

Cargo uses `Cargo.lock` to select exact dependency versions. A fresh build usually needs access to crates.io. With all required packages already cached, `cargo build --release --locked --offline` works without a registry connection. If a TLS error occurs and the cache is incomplete, use a trusted connection with certificate verification enabled to fetch the locked dependencies.

### Development checks

```powershell
cargo fmt --check
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
```

The automated tests use temporary folders, local Rust HTTP servers on loopback and headless egui input. They need no public internet connection once dependencies are cached. For a separate HTTPS smoke test, download a small trusted file into an empty test folder and compare its SHA-256 hash with an independently obtained copy using PowerShell's `Get-FileHash`.

## Project structure

| Path | Purpose |
| --- | --- |
| `Cargo.toml`, `Cargo.lock` | Package settings and exact dependency versions |
| `src/main.rs` | Native window settings and startup |
| `src/app.rs` | Session state, dialog drafts and eframe entry points |
| `src/folders.rs` | Background Windows folder lookup, selection and Explorer actions |
| `src/download/mod.rs` | Session records, identifiers, status and user commands |
| `src/download/engine.rs`, `client.rs` | Worker, cancellation, HTTP policy and error translation |
| `src/download/filename.rs`, `storage.rs` | URL and filename validation, exclusive writes and publication |
| `src/download/progress.rs`, `tests.rs` | Speed, ETA, formatting and local HTTP integration tests |
| `src/ui/download_row.rs` | Filtered, scrolling rows and their actions |
| `src/models/` | Category, extension rules and download modes |
| `src/ui/mod.rs` | Dashboard, sidebar and modal layout |
| `src/ui/theme.rs`, `src/ui/components.rs` | Palette, fonts, spacing and shared controls |
| `src/ui/sidebar.rs`, `src/ui/dashboard.rs`, `src/ui/dialog.rs` | Navigation, speed display, library, status and URL entry |
| `src/ui/icons.rs`, `src/ui/waveform.rs` | Rust-drawn window icon, symbols and cached waveform |
| `src/ui/tests.rs` | Headless interaction tests |
| `AGENTS.md` | Guidance for future development |
| `target/` | Generated builds, excluded from Git |

## Planned work

The library currently permits one active attempt. Future scheduling can track multiple attempts by record ID while retaining separate progress and cancellation channels. Resume will need server validation and a policy for retaining partial files. Persistent history, crash recovery, scheduling, bandwidth controls, browser integration and adaptive Prism segmentation remain future work.

No software license has been selected.
