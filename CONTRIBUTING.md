# Contributing to Ethoria

Start small. A clear bug report, a better explanation of a confusing control or a test for a missed edge case all help. Please read the [code of conduct](CODE_OF_CONDUCT.md) and use [private reporting](SECURITY.md) for security concerns.

## First contributions

Check open issues and discuss your idea before starting. These are suggestions, not assigned tasks.

- Walk through the [build instructions](README.md#build-and-run) on a clean Windows setup and document any missing prerequisite.
- Add a short troubleshooting example for a server that ignores a resume request.
- Add a table-driven test for mixed-case compound extensions such as `sample.TAR.GZ` and `sample.ZIP`.
- Test that queue positions stay clear when a search hides the next file.
- Check both themes at 125% and 150% scaling. Report any clipped labels with window size and a synthetic screenshot.
- Review keyboard focus in **Multiple URLs** after correcting an invalid line and propose a regression test.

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

Review `git status` and the staged diff. Commit only related files, push the branch to your fork and open a pull request against `main`. Explain what changed, why and how you checked it. Link related issues and include sanitized screenshots for visual changes.

Contribute only material you can share under [AGPL-3.0-only](LICENSE). Discuss reuse before importing code or assets. Keep required copyright, warranty and license notices, identify modifications and dates, and record the exact origin, revision and affected files in [Acknowledgments](ACKNOWLEDGMENTS.md). Preserve Ethoria's independent branding.
