<p align="center">
  <img src="docs/assets/ethoria.svg" width="92" height="92" alt="Ethoria's dot-matrix download arrow">
</p>

<h1 align="center">Ethoria</h1>

<p align="center"><strong>Pause now. Pick up tomorrow.</strong></p>

<p align="center">
  A native Windows download manager built in Rust.<br>
  Queue direct links, resume interrupted downloads, and decide how much bandwidth each file gets.
</p>

<p align="center">
  <a href="#build-and-run"><img src="docs/assets/windows.svg" alt="Windows 10 and 11 x64"></a>
  <a href="#normal-and-warp"><img src="docs/assets/status.svg" alt="Pre-alpha · Check mode availability"></a>
  <a href="LICENSE"><img src="docs/assets/license.svg" alt="License AGPL-3.0-only"></a>
</p>

<p align="center">
  <a href="#features"><strong>Features</strong></a> ·
  <a href="#build-and-run"><strong>Build from source</strong></a> ·
  <a href="#recovery-and-privacy"><strong>Recovery</strong></a> ·
  <a href="ROADMAP.md"><strong>Roadmap</strong></a> ·
  <a href="CONTRIBUTING.md"><strong>Contribute</strong></a>
</p>

![Ethoria in dark mode showing three active downloads, their individual progress and combined speed](docs/screenshots/dark.png)

## Features

| What you want to do | How Ethoria helps |
| --- | --- |
| **Queue a batch** | Paste one HTTP or HTTPS link per line. Reorder waiting files while the current transfers continue. |
| **Leave room for a call** | Set a shared speed limit or cap a single file. Adjust either while downloads are running. |
| **Give one file priority** | Choose High, Normal or Low to divide a shared limit between files without changing the queue order. |
| **Take a break** | Pause supported transfers and close Ethoria. Your queue and history stay on this PC. You decide when to resume. |
| **Recover after a crash** | Ethoria checks the saved portion of each interrupted file and shows which downloads can continue. |
| **Find a download** | Press <kbd>Ctrl</kbd> + <kbd>F</kbd> to search by name. Filter by status or file type, with separate categories for ZIP and other archives. |

<details>
<summary><strong>Explore the light theme, queue and settings</strong></summary>

### Light theme

![Three downloads in a warm-white library with a black speed panel](docs/screenshots/light.png)

### Download queue

![Two files waiting in queue while three transfers are active](docs/screenshots/queue.png)

### Settings

![Default download folder, simultaneous transfers, global speed limit, mode and theme controls](docs/screenshots/settings.png)

</details>

*Screenshots show synthetic files served locally. The speeds shown are specific to those transfers.*

## Normal and Warp

Ethoria is **pre-alpha**. Start with a nonessential file and choose **Normal**.

| Mode | Availability | How it works |
| --- | --- | --- |
| **Normal** | Default | One stream per file. Three files can download at once by default. Choose from one to eight, with up to three active requests per hostname. |
| **Warp** | Experimental, test-only | The prototype reads two parts of a file in parallel. The desktop selector is a preview. It blocks both single links and batches in Warp mode. |

See the [roadmap](ROADMAP.md) for planned work on adaptive connections and recovery.

## Build and run

Ethoria is currently available as source code. On **Windows 10 or 11 x64**, install Git, [stable Rust with Cargo](https://rustup.rs/) using the MSVC toolchain, and Visual Studio Build Tools with **Desktop development with C++** and a Windows SDK. The interface requires an OpenGL-capable graphics driver.

Open PowerShell in the folder where you keep projects.

```powershell
git clone https://github.com/Kishu1105/Ethoria.git
Set-Location Ethoria
cargo run --release --locked
```

Cargo downloads dependencies, builds Ethoria and opens the app. To build without launching, use `cargo build --release --locked`. With Cargo's default settings, you can reopen `target\release\ethoria.exe` directly.

## Your first download

1. Select **New Download** and paste a direct HTTPS link. For a batch, choose **Multiple URLs** and enter one link per line.
2. Check the destination and select **Normal**. For a single file, you can edit the suggested filename.
3. Select **Start Download** for one file or **Start Queue** for a batch. If you see **Add to Queue**, the files join the waiting list. A running queue starts them as slots open.

**Taking a break?** Choose **Pause Queue** to stop new transfers from starting. Choose **Pause All** to pause supported transfers too. Wait for **Paused** before closing. When you return, resume individual files or use **Start Queue** or **Resume Queue** for waiting files.

## Recovery and privacy

**Can every download resume?** The server must support byte ranges and provide enough information to confirm it is still serving the same file. Keep the original `.part` file in place. If verification fails, you may need to restart the download. Check the publisher's signature or checksum before trusting a completed file.

**What if a link expires?** Choose **Replace URL** on eligible downloads. Ethoria compares the saved portion with the server's copy, which uses additional bandwidth.

**What stays on my PC?** Ethoria stores history and preferences in a local SQLite database. Windows protects saved URLs, paths and recovery details under your user account. Filenames, sizes, statuses and timestamps remain readable. Keep the database and signed links private.

The [download and recovery guide](docs/downloads.md) covers queue controls, bandwidth sharing, backups and recovery options.

## Contribute

Try a [first contribution](CONTRIBUTING.md#first-contributions), [report a bug or suggest a feature](https://github.com/Kishu1105/Ethoria/issues/new/choose), or help test recovery after a connection drops. Remove private links and paths from screenshots and logs. Follow the [code of conduct](CODE_OF_CONDUCT.md) and use the [security policy](SECURITY.md) for vulnerabilities.

## License

Ethoria is distributed under the [GNU Affero General Public License, version 3 only](LICENSE) (`AGPL-3.0-only`), without warranty. See [Acknowledgments](ACKNOWLEDGMENTS.md) for adapted code and third-party notices.
