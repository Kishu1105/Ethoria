# Contributing to Ethoria

Start small. A clear bug report, a better explanation of a confusing control or a test for a missed edge case all help. Please read the [code of conduct](CODE_OF_CONDUCT.md) and use [private reporting](SECURITY.md) for security concerns.

## Current focus

Our current focus is **[Phase 5C.4B — Intelligent reader scaling](ROADMAP.md#phase-5c4b)**. When does a second reader save enough time to justify opening another connection? Warp already [adjusts request sizes](ROADMAP.md#phase-5c4a) during a transfer. The next step is to study when to use one reader or two.

The [full roadmap](ROADMAP.md) covers CPU and memory work, adaptive connections, recovery and the Windows beta. Normal is the working desktop mode. Warp is test-only. Contributions to Normal, accessibility, documentation and tests are welcome throughout these phases.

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
| Reader count | [Coordinator](src/download/warp/parallel.rs) and [request policy](src/download/warp/sizing.rs) | Compare one and two readers on identical files. Keep the sizing policy fixed and vary how much work remains when the second reader starts. |
| Connection setup | [Loopback server](src/download/warp/loopback.rs) | Compare opening a second connection with reusing an idle one. Record time to the first useful byte and time to verified completion. |
| Unequal readers | [Continuous scheduling tests](src/download/warp/continuous_tests.rs) | Slow one reader near the end of a transfer. Measure how long its partner waits and check that no range is assigned twice. |
| Changing conditions | [Policy tests](src/download/warp/sizing_tests.rs) | Change response delays at the same byte offset in each run. Can a proposed reader policy distinguish a short spike from a lasting change without repeatedly switching reader counts? |
| CPU efficiency | [Measurement harness](src/download/warp/measure.rs) and [verification](src/download/warp/integrity.rs) | Compare CPU seconds per verified GiB at matched transfer rates, especially on systems with fewer cores. Include final verification. |
| Shared bandwidth | [Grouped request tests](src/download/warp/group_tests.rs) | Run competing files under a shared limit. Check that each file keeps one bandwidth share, priorities still apply and both global and per-host request limits hold. |
| Resource cleanup | [Positional writer](src/download/warp/positional.rs) | Repeat completion and cancellation. Group remaining Windows handles by type and check whether counts stabilize after workers exit. |
| Independent checks | [Storage tests](src/download/warp/storage_tests.rs) | Test altered piece data and a wrong expected whole-file hash separately. Include a short final block and check that both buffers can be reused after a read error. |

After [setting up a working copy](#set-up-a-working-copy), run these test groups from the repository root.

```powershell
cargo test --locked --offline sizing::tests
cargo test --locked --offline group_tests
cargo test --locked --offline continuous_tests
cargo test --locked --offline positional::tests
```

For a performance change, compare one variable at a time against the same baseline. Include the commit, Windows and Rust versions, release build settings, file size, server behavior and number of runs. Share a small before-and-after table with elapsed time, request and connection counts, CPU time, memory and the integrity result. Identify local loopback results clearly.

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
