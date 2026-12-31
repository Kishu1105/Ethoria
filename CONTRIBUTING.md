# Contributing to Ethoria

Start small. A clear bug report, a better explanation of a confusing control or a test for a missed edge case all help. Please read the [code of conduct](CODE_OF_CONDUCT.md) and use [private reporting](SECURITY.md) for security concerns.

## Current focus

Our current priority is **[Phase 5C.6A — Storage efficiency and ownership validation](ROADMAP.md#phase-5c6a)**. [Comparative testing](ROADMAP.md#phase-5c5) highlighted the cost of checking partial files on Windows. Help isolate that cost and test changes that preserve file safety.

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
| Windows filesystem performance | [File ownership checks](src/download/storage.rs) | Time directory resolution, opening the file for attributes and checking its identity separately. Compare an idle disk with a busy one. |
| Ownership regressions | [Storage tests](src/download/warp/storage_tests.rs) | Replace a synthetic partial file or add a hard link between writes. Check that Warp refuses the next write and leaves unrelated files untouched. |
| Safe positional writes | [Positional writer](src/download/warp/positional.rs) | Deliver pieces out of order, include a short final piece and interrupt a write. Check offsets and ensure an incomplete piece never counts as verified. |
| Storage benchmarks | [Measurement harness](src/download/warp/measure.rs) | Use the same synthetic data and destination volume. Separate write time, time waiting for data to reach disk and the final reread. |
| CPU and memory | [Verification](src/download/warp/integrity.rs) and [reader tests](src/download/warp/reader_tests.rs) | Record CPU seconds per verified GiB, peak private memory and retained handles after pooled connections expire. Repeat on a lower-end PC and report logical processor count. |
| Synthetic network fixtures | [Loopback server](src/download/warp/loopback.rs) and [scheduling tests](src/download/warp/continuous_tests.rs) | Try a shared cap and a per-connection cap separately. Change the response delay partway through. Record how long readers overlap and check that verified pieces survive an interruption. |

After [setting up a working copy](#set-up-a-working-copy), run these test groups from the repository root.

```powershell
cargo test --locked --offline download::storage::tests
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
