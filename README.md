# Ethoria Download Manager

Ethoria is a native download manager in development for Windows 10 and 11 on x64. It uses Rust 2024 and egui through eframe. The goal is reliable downloads with a responsive interface and low idle resource use.

## Version 0.1.0 · Phase 4C.2

Ethoria downloads independent HTTP and HTTPS files simultaneously in **Normal** mode. The first launch uses dark theme and Normal mode. Ethoria restores history, the waiting queue, theme, mode, destination and window placement on subsequent launches.

### Download a file

1. In File Explorer, open `target\release` and double-click `ethoria.exe`. The release build opens without a console.
2. Click **New Download**, then press **Ctrl+V** to paste a direct link. Prefer HTTPS. Addresses with embedded usernames or passwords are rejected.
3. Review the filename. Edit it to keep your choice. Otherwise a valid filename from the server can take priority over the name from the final URL, the original URL or the fallback.
4. Keep the Windows Downloads folder or select **Browse**. The next download starts with the last submitted folder.
5. Select **Normal** and click **Start Download**. **Warp** remains available as a preview. Acceleration is unavailable, so choose Normal explicitly to start.
6. Follow the row for measured speed, bytes, progress and estimated time. Sizes use decimal units (1 MB = 1,000,000 bytes). A dotted track indicates an unknown total. The static waveform is decorative.
7. Click the **Pause** icon to save your progress. Other files continue independently. The dashboard adds the measured rates of rows currently downloading.
8. Choose **Resume** on a paused row to request only the remaining bytes. If the server cannot safely resume, **Restart** asks before discarding progress and downloading again. A temporary interruption can leave a resumable record.
9. **Cancel** discards unfinished data. **Retry** starts a cancelled or failed transfer from byte zero. Removing a paused row requires confirmation.

**Wait for Paused before closing.** A saved pause survives normal shutdown. When the server advertises ranges and has a safe validator, you can also select **Pause and exit** during a transfer. After relaunch, resume is manual and requires a new server check. Closing offers **Pause and exit** when all active files can safely pause. Otherwise, keep the app open, use **Pause All** to save supported files, or explicitly cancel active downloads and exit. Existing paused and queued files are retained.

**Clear…** removes completed history after confirmation. You can include failed and cancelled entries. Downloaded files remain on disk. Missing files can be downloaded again as fresh copies.

Click the folder icon on a completed row to open its directory. Ethoria never launches the downloaded file. Removing a completed row keeps the file on disk. Hover over a name for its full path.

Use **Ctrl+F** to search filenames without regard to case and **Esc** to close search or dismiss the draft. Search combines with the selected category. ZIP is separate from Archives. Unrecognized extensions remain under **All Downloads**. **Paused** shows retained downloads. Switch themes at the bottom of the sidebar.

### Manage the queue

1. Open **New Download**. **Start Download** starts a single file when the queue is enabled and a slot is free. Choose **Add to Queue** to save it for later. With a running queue, additions can start as soon as capacity allows.
2. For a batch, select **Multiple URLs** and paste one HTTP or HTTPS link per line. Blank lines are ignored. Check the valid count and correct the indicated invalid or duplicate lines before submitting. Each link shares the selected folder and uses Normal mode. Ethoria determines the final filename when each transfer starts.
3. Select **Queued** in the sidebar to see the waiting order. **Actions** lets you move a file up, down, to the top or to the bottom, or remove its queue record. The positions are global even when search hides other files. **Start Next** prioritizes a file without interrupting the active one. An explicitly paused queue stays paused until resumed.
4. Choose **Start Queue** or **Resume Queue** to process waiting files in order. After restarting Ethoria, saved files wait for your instruction. A new idle queue created with **Add to Queue** also waits.
5. **Pause Queue** stops new queue starts. Active files and their automatic retries can continue. **Pause All** also pauses eligible active transfers. Unsupported transfers keep running. **Resume Queue** leaves paused files alone. **Resume All** explicitly resumes eligible loaded pauses and restarts the queue. Review interrupted files individually.
6. Use **−** and **+** beside **Simultaneous downloads** to choose 1–8. The setting is saved in the existing preferences. New profiles start at 3. Profiles saved before Phase 4B retain 1. Lowering the limit lets active files finish. Raising it fills available slots.
7. **Resume** at capacity requests the next eligible slot during this session while the queue is running. The file stays safely paused across exit. Retry and confirmed restart need an available slot.

Each file uses one sequential transfer. Up to three requests can share a hostname, including redirects and Range requests. Other eligible hosts can pass a busy host without changing waiting order. HTTP 429 responses also impose a shared host cooldown. In multi-file mode a long retry wait can release a slot. Retries must regain capacity before reconnecting. A total of eight live attempts, including sleepers, bounds resources. Completing, cancelling, saving a manual pause or reaching a permanent HTTP failure frees the slot after cleanup and the history update. Exhausted retries or a destination problem can pause the queue. Fix the problem and choose **Resume Queue**. The affected file keeps its own retry or recovery action.

Waiting entries have no download buffer, network request or partial file. Removing one changes the database only. Schema version 3 adds queue order and processing preferences to the existing SQLite database. URLs and destinations stay in the Windows-protected download records. Opening an older database upgrades it in place. Earlier versions of Ethoria cannot read the upgraded schema.

### Speed limits

The speedometer on the toolbar and the global control in Settings share one limit across all downloads. Use a row's menu to limit just that file. **Unlimited** is the default for both. An unrestricted file still shares the global allowance. Changing a limit takes effect during the transfer without reconnecting. For **Custom**, enter a positive decimal with up to three decimal places in KB/s or MB/s. One KB/s is 1,000 bytes per second and one MB/s is 1,000,000. Developer benchmarks labelled MiB/s use 1,048,576 bytes per second.

The meter reports recent speed. The limiter controls sustained response payload including replacement-link verification, excluding protocol overhead. A pending network frame and transport buffers can arrive ahead of the meter. Each budget carries at most 100 ms of unused credit or one whole byte plus a fractional timer correction at very low rates. A short sample can differ from the chosen speed. Eligible files share available bandwidth according to their priorities.

Schema version 4 stores positive whole bytes per second separately from protected metadata. No saved value means Unlimited. Only confirmed changes are saved. Back up the closed database before upgrading if you need to return to a previous build.

### Download priorities

Open the three-dot menu or right-click a download and choose **Priority**. High (↑), Normal and Low (↓) have weights of 4, 2 and 1. Normal is the default and has no indicator. Priority affects bandwidth only when you set a global speed limit. With Unlimited selected, individual caps still apply. You can change a priority while a file is running, queued, paused or waiting for a retry. Priority never changes the queue order, starts a file or raises a host limit.

With a 14 MB/s budget and three busy files set to High, Normal and Low, expect about 8, 4 and 2 MB/s. If High can use only 2 MB/s, the other two can share the remaining 12 MB/s at about 8 and 4 MB/s. Actual rates also depend on server speed and storage. The limiter charges each file for the bytes it receives, adjusted by weight. A file waiting on its server makes room for others, and returning files can only catch up by a bounded amount.

Schema 5 adds a table for High and Low overrides. The upgrade preserves speed limits and protected history. Missing or unknown priorities use Normal. Temporary scheduling counters stay in memory. Reopening Ethoria keeps the saved choices and waits for your instruction before resuming.

### Recover an interrupted file

- While Ethoria is open, temporary network errors and selected server errors can trigger up to five retries per user-started attempt. Delays start around 2, 5, 10, 20 and 40 seconds, with up to 255 ms of jitter. A server's longer `Retry-After` delay takes priority. You can pause or cancel the wait. **Retry now** is available when the server allows it. Small bursts of progress do not reset this limit.
- After an unexpected exit, Ethoria checks saved transfers in the background. It makes no download requests on startup. Use **Review saved** or **Paused** and choose **Resume** to continue a verified transfer. **Finish** publishes an already downloaded file without contacting the server. Reconnect an unavailable drive or release a file lock before choosing **Retry**.
- If a signed link expires, use **Replace URL** on an eligible saved row. Ethoria accepts a renewed link only for the same origin and path with a matching strong ETag and total length. It downloads the saved prefix again to compare SHA-256 before requesting the remaining bytes. This extra check costs bandwidth. A different host or path requires a separate download. Keep the original partial until you decide what to do.
- A damaged, missing or unverified partial cannot be resumed. Check the destination first. Choose **Restart** only if you want to begin again. Ethoria saves the request before connecting. It then saves the exclusive file identity and a zero-byte checkpoint before writing any response bytes. A crash before the first progress checkpoint requires a confirmed restart. If creation was interrupted before the identity was recorded, an empty partial may remain. Ethoria leaves unverified files alone.

### How transfers work

- A background worker starts on the first transfer. It reuses one Tokio runtime with two async worker threads and one Reqwest client with Rustls certificate checks. GET follows up to ten redirects and refuses HTTPS downgrades. The connection timeout is 15 seconds and the read timeout is 30 seconds. There is no whole-file time limit.
- Each attempt has its own cancellation signal and a channel holding only the latest progress snapshot. The UI samples active transfers about five times per second. Once idle it waits for events.
- The worker streams the response through a 256 KiB write buffer to an exclusively created `.part` file beside the destination. It requests unencoded bytes, checks any known length, flushes, syncs and verifies the stored byte count before renaming. Length checks alone cannot verify the source or detect every corruption. With no length or framing, an early clean disconnect can look like a complete response.
- With new data, the worker checkpoints after about 5 seconds or 8 MiB, whichever comes first. It flushes and synchronizes the file, verifies identity and length, then waits for a SQLite transaction to record the offset, timestamp, protected source and incremental SHA-256 digest. Pause and controlled pause-and-exit save progress immediately. A failed transaction leaves the last committed checkpoint in force.
- During recovery, Windows file identity, path, length and the digest of the entire committed prefix must match. Inspection leaves the file untouched. On explicit recovery Ethoria rechecks the exclusive handle before discarding any uncommitted tail. A verified end of response and intended final name are committed before rename. If Ethoria exits after rename, it verifies the published file before reconciling its history.
- Pausing drops the response, syncs and checks the file and releases the write buffer. The worker retains the exclusive Windows handle. Before resuming it compares the requested directory, file identity, length and write position. On a later launch Ethoria reopens the saved partial exclusively and checks its Windows file identity, length and SHA-256 digest before reuse or deletion.
- Resume uses a single open-ended byte range with If-Range. A strong ETag takes priority. With no ETag, Ethoria accepts a Last-Modified timestamp only when the server Date is at least 60 seconds later. A resumed response must be a matching, single, identity-encoded 206 suffix ending at the verified total. Ethoria requires the validator to be repeated. A full response, rejected range or changed resource cannot be appended.
- Existing files are preserved. Conflicts use numbered names such as `example (1).zip`. On cancellation or an unrecoverable initial failure, the worker requests deletion through its own partial file handle. A forced exit, system crash or Windows cleanup error may leave a partial file. Ethoria never scans for other partial files to delete.
- SQLite is bundled. Ethoria stores history in `%LOCALAPPDATA%\Ethoria\ethoria.db` and loads 64 records per page. Only one instance can use the database. Windows current-user DPAPI protects source URLs, paths and resume details. Display names, sizes, states and timestamps remain readable. If a source cannot be unlocked, supply a new URL for a fresh copy.
- For storage errors, check disk space and permissions and retry. If history is damaged, close Ethoria and preserve the entire data directory before restoring a trusted backup. Ethoria does not repeatedly retry storage errors.

## Build from source

Use stable Rust for `x86_64-pc-windows-msvc`, Cargo, the MSVC C++ build tools and a Windows SDK. The project was built with Rust 1.100.1. The Glow renderer needs a working OpenGL graphics driver.

Build paths below assume Cargo's default target directory. For a local override, use the target directory shown by `cargo metadata --no-deps --format-version 1`, or launch with `cargo run --release --locked`.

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

Set the process environment variable `ETHORIA_BENCH_DIR` to an existing scratch directory to relocate the large transfer tests. By default they use the system temporary directory. Separate 100 MiB tests cover repeated pauses, connection loss with server delays and two forced terminations of isolated child test processes. They compare every byte after recovery. These tests do not simulate a physical loss of power. The automated tests use temporary folders, local Rust HTTP servers on loopback and headless egui input. They need no public internet connection once dependencies are cached. For a separate HTTPS smoke test, download a small trusted file into an empty test folder and compare its SHA-256 hash with an independently obtained copy using PowerShell's `Get-FileHash`.

For an optional local bandwidth benchmark, set `ETHORIA_WEIGHT_PROFILE` in the current process to one or more letters from A through K, then run `cargo test --release --locked --offline weighted_profile -- --nocapture`. Use an empty scratch directory with at least 3 GiB free for the full suite. It compares all files over the same interval and checks their contents after completion. The GRANTS lines measure actual limited payload at the shared bucket. WINDOW uses the latest sampled progress, including for the unrestricted case.

## Project structure

| Path | Purpose |
| --- | --- |
| `Cargo.toml`, `Cargo.lock` | Package settings and exact dependency versions |
| `src/persistence/` | SQLite migrations, history worker, preferences and Windows DPAPI |
| `src/main.rs`, `src/window.rs` | Native window settings and startup |
| `src/app.rs` | Session state, dialog drafts and eframe entry points |
| `src/folders.rs` | Background Windows folder lookup, selection and Explorer actions |
| `src/download/mod.rs` | Session records, identifiers, status and user commands |
| `src/queue/mod.rs`, `src/download/scheduling.rs` | Waiting IDs, order, batch validation, scheduling and handoff to the worker |
| `src/queue/parallel_tests.rs` | Simultaneous request limits, forced recovery, integrity and loopback measurements |
| `src/queue/tests.rs` | Queue behavior, scale, forced exit and five-file cross-process tests |
| `src/download/engine.rs`, `client.rs` | Worker, cancellation, HTTP policy and error translation |
| `src/download/engine/transfer.rs`, `retry.rs` | Checkpoints, finalization, retry limits and server delays |
| `src/download/recovery_tests.rs` | Isolated process termination, network loss, storage recovery and integrity tests |
| `src/download/filename.rs`, `storage.rs` | URL and filename validation, exclusive writes and publication |
| `src/download/range.rs`, `resume_tests.rs` | HTTP validator and range checks, pause and integrity tests |
| `src/download/allocation.rs`, `src/queue/priority_profile.rs` | Weighted byte accounting for active files and controlled loopback benchmarks |
| `src/download/bandwidth.rs`, `src/ui/speed.rs` | Shared and per-file speed budgets, presets and custom editor |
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

Time-based scheduling, browser integration and adaptive Warp segmentation remain future work.

## License

Ethoria is licensed under the [GNU Affero General Public License version 3 only](LICENSE) (`AGPL-3.0-only`).
