# Contributing to Ethoria

Start small. A clear bug report, a better explanation of a confusing control or a test for a missed edge case all help. Please read the [code of conduct](CODE_OF_CONDUCT.md) and use [private reporting](SECURITY.md) for security concerns.

## Current focus

Our next focus is **[Phase 5C.5 — Comparative benchmarks](ROADMAP.md#phase-5c5--comparative-benchmarks)**. [Phase 5C.4C](ROADMAP.md#phase-5c4c) added earlier reader trials, bandwidth-aware scaling and guarded parallel retry. Help compare Normal, fixed-reader Warp and adaptive Warp with reproducible local tests.

The [full roadmap](ROADMAP.md) covers CPU and memory work, adaptive connections, recovery and the Windows beta. Normal is the production desktop engine. Warp remains experimental and test-only. Contributions to Normal, accessibility, documentation and tests are welcome throughout these phases.

## First contributions

You can help without writing Rust. Pick an [open issue](https://github.com/Kishu1105/Ethoria/issues) and comment with what you plan to check. If someone is already working on it, offer a second test environment or review their results.

| Task | Where to start | What to share |
| --- | --- | --- |
| [#1 · Check the Windows build guide](https://github.com/Kishu1105/Ethoria/issues/1) | Follow [Build and run](README.md#build-and-run) on a clean Windows x64 setup. | Your Windows and Rust versions, the first unclear step and a suggested correction. |
| [#2 · Explain a failed resume](https://github.com/Kishu1105/Ethoria/issues/2) | Read [After a disconnect or restart](docs/downloads.md#after-a-disconnect-or-restart). | A short example showing why a server might ignore a range request and when restarting loses progress. |
| [#3 · Check display scaling](https://github.com/Kishu1105/Ethoria/issues/3) | Try both themes at 125% and 150% scaling. | The window size, scale and any clipped labels. Use synthetic downloads in screenshots. |

For a small Rust change, consider a table-driven test for mixed-case extensions such as `sample.TAR.GZ` and `sample.ZIP`, a queue test where search hides the next file, or a keyboard focus test after correcting a line in **Multiple URLs**. Check for existing coverage first.

## Working on Warp

Start with a small experiment or regression test. Check [open pull requests](https://github.com/Kishu1105/Ethoria/pulls) before taking on a larger change. If there is no matching issue, [propose one](https://github.com/Kishu1105/Ethoria/issues/new/choose) with the phase number, what you want to change and how you will verify it.

| Area | Starting point | Test idea |
| --- | --- | --- |
| CPU efficiency | [Measurement harness](src/download/warp/measure.rs) and [integrity checks](src/download/warp/integrity.rs) | Compare CPU seconds per verified GiB with four logical processors and with all processors available. Include final synchronization and verification. |
| Short downloads | [Coordinator](src/download/warp/parallel.rs) and [reader controller](src/download/warp/scaling.rs) | Compare one, two and adaptive readers on files near the 32 MiB threshold. Separate cold and warm starts. Record early reader retirements, retries and time to verified completion. |
| Variable delays | [Request policy](src/download/warp/sizing.rs) and [controller tests](src/download/warp/scaling_tests.rs) | Change response delays at the same byte offset in each run. Record request sizes, reader transitions and the time one reader spends waiting at the end. |
| Windows resources | [Reader integration tests](src/download/warp/reader_tests.rs) | Reuse one HTTP client across completions, interruptions and cancellations. Track Windows handles, tasks and memory after cleanup and again after pooled connections expire. |
| Storage costs | [Positional writer](src/download/warp/positional.rs) | Time writes, synchronization and Windows ownership checks separately. Preserve protection against file replacement and unexpected links. |
| Client speed limits | [Loopback server](src/download/warp/loopback.rs) | Set a cap above and below one reader’s delivery rate. Check how quickly the transfer responds to a changed cap and whether the extra connection helps. |
| Mixed priorities | [Grouped request tests](src/download/warp/group_tests.rs) | Run high- and low-priority files under a shared limit. Check that both make progress and that adding a reader never doubles a file’s bandwidth share. |
| Safe retries | [Continuous scheduling tests](src/download/warp/continuous_tests.rs) | Interrupt a grouped request. Measure replayed bytes and recovery time, then verify that completed pieces stay intact and stale writes are rejected. |
| Independent checks | [Storage tests](src/download/warp/storage_tests.rs) | Test altered piece data and a wrong expected whole-file hash separately. Include a short final block and check that both buffers can be reused after a read error. |

After [setting up a working copy](#set-up-a-working-copy), run these test groups from the repository root.

```powershell
cargo test --locked --offline scaling::tests
cargo test --locked --offline reader_tests
cargo test --locked --offline sizing::tests
cargo test --locked --offline group_tests
cargo test --locked --offline continuous_tests
cargo test --locked --offline positional::tests
```

For a performance change, compare one variable at a time against the same baseline. Include the commit, Windows and Rust versions, release build settings, file size, server behavior and number of runs. Share a small before-and-after table with elapsed time, request and connection counts, CPU time, memory and the integrity result. Separate engine measurements from desktop results. Label loopback tests and simulated delays clearly. Check finished files independently and report variation across alternating pairs.

## Set up a working copy

1. Fork the repository on GitHub and clone your fork. Open PowerShell in the cloned folder.
2. Install [Rust via rustup](https://rustup.rs/) using stable `x86_64-pc-windows-msvc`. Install Visual Studio's **Desktop development with C++** workload and a Windows SDK.
3. Create a topic branch and build the app.

```powershell
git switch -c improve-queue-help
rustup component add rustfmt clippy
cargo build --locked
cargo run --locked
```

The app uses your Windows profile. For tests, use temporary directories, isolated databases, loopback HTTP servers and synthetic files. Keep private links, local Cargo settings, binaries and personal history out of commits and screenshots.

## Working on the code

- Write the application in Rust. Keep UI rendering in `src/ui`, transfer code in `src/download`, scheduling in `src/queue` and persistence in `src/persistence`.
- Use existing theme tokens and controls. Check both themes and the 900 × 600 minimum window for UI changes.
- Preserve certificate verification, file ownership checks, recovery guarantees and Normal mode. Keep experimental Warp transfers behind the test boundary.
- Avoid idle polling, unbounded queues and large buffers. Support performance claims with the workload, hardware, build profile, measurement method and results.
- Keep `Cargo.lock` tracked. Explain any dependency or lockfile change.

## Check your work

For code changes, add a focused test for the behavior you changed. Run the relevant checks from the repository root.

```powershell
cargo fmt --check
cargo check --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
git diff --check
```

Run `cargo fmt` if formatting needs correction. For documentation-only changes, check the rendered Markdown, relative links and image paths. Describe anything you could not test.

## Open a pull request

Review `git status` and the staged diff. Commit only related files, push the branch to your fork and open a pull request against `main`. Explain what changed, why and how you checked it. Link related issues, mention the roadmap phase when applicable and include sanitized screenshots for visual changes. If your change completes a milestone, update the current and next steps in both [the roadmap](ROADMAP.md) and [Current focus](#current-focus).

Contribute only material you can share under [AGPL-3.0-only](LICENSE). Discuss reuse before importing code or assets. Keep required copyright, warranty and license notices, identify modifications and dates, and record the exact origin, revision and affected files in [Acknowledgments](ACKNOWLEDGMENTS.md). Preserve Ethoria's independent branding.
