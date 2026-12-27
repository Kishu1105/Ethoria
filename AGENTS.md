# Ethoria development guidelines

## Product and scope

Ethoria Download Manager is an independent, native Windows 10 and 11 x64 desktop application. The Cargo binary is `ethoria`, written in Rust 2024. Build toward an open-source release with reliable transfers, low idle CPU and memory use, and a clear interface. Explain visible changes, commands, limitations and decisions in plain language.

Normal mode supports concurrent HTTP and HTTPS transfers, a persistent queue, history, recovery, bandwidth limits and priorities. Preserve those features. Keep Warp test-only and block submissions in Warp mode until production activation is explicitly approved. Keep the release executable free of a console window. Never invent files, speeds or test results. Use synthetic downloads only in isolated tests and clearly identified documentation captures.

## Licensing and independent identity

- Keep Ethoria open source under GNU AGPL version 3 only (`AGPL-3.0-only`). Preserve the official `LICENSE` text and matching Cargo metadata.
- Maintain Ethoria's independent repository, history and checkpoints. Do not fork or mirror another project. Preserve the Ethoria and Warp names, original interface and visual identity. Avoid third-party branding or suggestions of affiliation or endorsement.
- Before importing code, compare it with the existing implementation and verify provenance, license compatibility and obligations for each component and dependency. Prefer selective reuse when it demonstrably reduces work without compromising performance, memory, security, stability or maintainability. Avoid unrelated frameworks and services.
- Credit actual authors accurately. When incorporating code, record its origin, version or revision, source paths, modifications and dates. Centralize concise factual credits in `ACKNOWLEDGMENTS.md` where permitted. Keep required copyright, license, warranty and attribution notices in place, including prominent modification notices. Never claim reuse before incorporation.
- Keep product names out of unrelated UI, documentation, identifiers and promotional material. Required legal notices take precedence. Before distribution, verify corresponding source availability, license and notice delivery, and any applicable remote network source offer.

## Engineering

- Write application logic and UI only in Rust. Use eframe and its egui re-export. Keep the interface native. Avoid web runtimes and embedded browsers.
- Keep startup in `main.rs`, session state in `app.rs`, models in `src/models` and rendering in `src/ui`. Use enums for categories and download modes. Share controls through `components.rs`. Avoid mutable globals, placeholder modules and unrelated refactoring.
- Keep ZIP separate from Archives. Compare final extensions without regard to ASCII case. Keep filename hints separate from network validation and actual destination handling.
- Keep UI work event-driven. Future engine work should use a separate module and pass commands and progress events across a clear boundary. Never block the UI on downloads, disk writes or worker completion.
- Add dependencies only for current functionality. Review features and Windows compatibility, preserve `Cargo.lock` and keep `target/` out of Git. Reuse the existing Tokio runtime, Reqwest client, Rustls certificate checks and SQLite worker. Protect sensitive metadata with Windows DPAPI. Do not weaken file ownership, integrity or recovery checks.
- **Normal** prioritizes reliable, efficient transfers and low resource usage. **Warp** is preview-only. Its future goal is higher throughput using adaptive segmentation within server limits. Support servers that do not accept ranges.

## Visual system

- Use an original, industrial, monochrome design. All interface colors come from #10100F and #F9F7F0 by blending or opacity. Keep the speed panel predominantly black in both themes.
- Centralize typography, color, spacing and corner radii in `src/ui/theme.rs`. Use restrained rounded corners, thin rules, flat surfaces, legible sans-serif text and monospace technical labels. Keep dot-matrix artwork original and generated in Rust.
- Preserve the default 1200 × 750 and minimum 900 × 600 logical window sizes, native window controls, DPI scaling and both themes. Check focus, hover, selection and keyboard behavior.

## Performance

- Avoid busy loops, idle repaint requests, unnecessary threads, large state clones and repeated per-frame calculations. Cache reusable geometry when useful. Keep the decorative waveform static.
- Measure before claiming performance improvements. State build profile, hardware, workload and measurement method when reporting numbers. Prefer clear code over speculative optimization.

## Verification and project safety

Preserve working functionality. Never silently remove features or overwrite unrelated owner changes. Add focused tests for changes and regressions. Keep local benchmark reports, reference code, private history backups and personal paths outside Git. For documentation-only changes, validate links, rendering, assets and the Git diff. For a complete code validation pass, run

```powershell
cargo fmt
cargo fmt --check
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build
cargo build --release
git status --short --branch --untracked-files=all
```

Fix warnings at their source. Never fabricate test results. Distinguish passed checks, failed checks and checks that could not run. For UI changes, launch the release app when possible and verify themes, categories, modes, search, dialog controls, resizing and shutdown. Confirm layouts at the minimum and default sizes. Preserve TLS verification when resolving dependencies.

Keep the existing repository and branch unless instructed otherwise. Follow the project guidelines in [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md). Do not commit, push, publish, create a remote or select a software license without explicit owner authorization.
