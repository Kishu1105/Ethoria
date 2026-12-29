# Acknowledgments

## HTTP range and coverage checks

Ethoria contributors adapted portions of [FluxDown](https://github.com/zerx-lab/FluxDown/tree/1711460e2e7c068256f0a237226eef92cdea1b24) by its upstream contributors on 2026-12-27. The source revision is `1711460e2e7c068256f0a237226eef92cdea1b24` (v0.6.15-rc.1), under the [GNU Affero General Public License v3](LICENSE). Ethoria uses version 3 only.

- [http_resume.rs, lines 50–84](https://github.com/zerx-lab/FluxDown/blob/1711460e2e7c068256f0a237226eef92cdea1b24/native/engine/src/http_resume.rs#L50-L84) informed the adapted finite response checks in `src/download/warp/probe.rs`. Changes include checked half-open intervals, Ethoria's header and validator helpers, and separate body completion checks.
- [segment_coordinator.rs, lines 4678–4728](https://github.com/zerx-lab/FluxDown/blob/1711460e2e7c068256f0a237226eef92cdea1b24/native/engine/src/segment_coordinator.rs#L4678-L4728) supplied coverage checks adapted in `src/download/warp/plan.rs` for ordered, bounded windows without sorting or inclusive-end arithmetic.
- [request_path.rs, lines 57–70](https://github.com/zerx-lab/FluxDown/blob/1711460e2e7c068256f0a237226eef92cdea1b24/native/engine/src/segment_coordinator/request_path.rs#L57-L70) supplied the timing smoother adapted on 2026-12-29 in `src/download/warp/sizing.rs`. Ethoria applies the quarter-weight update to bounded per-reader delivery time per 4 MiB, separately from header timing, without shared atomic state.

These adaptations are test-only and carry no warranty as provided in the license.

## Dependencies and fonts

The [manifest](Cargo.toml) and [lockfile](Cargo.lock) identify the libraries used to build Ethoria. Their authors retain their copyright and their own license terms. Ethoria uses egui through eframe, Tokio, Reqwest with Rustls, and rusqlite with bundled SQLite, among other dependencies.

The Windows interface uses local Segoe UI fonts when available. Ethoria does not distribute Windows font files. The [egui default font package](https://crates.io/crates/epaint_default_fonts/0.38.1) supplies fallback fonts and icons. Its default set includes Hack (Source Foundry and earlier contributors, including Bitstream Vera), Ubuntu Light (Ubuntu Font Licence 1.0) and an icon subset derived from John Slegers' Emoji Icon Font (MIT). The package also contains optional emoji fonts. See its font directory for the copyright and license texts.

## Redistributing builds

Include the applicable third-party license texts, copyright statements and required notices for the exact build, including fonts, data files and native components. This summary does not replace those notices. When distributing a binary, also provide its matching Corresponding Source under the [GNU AGPL version 3](LICENSE). Keep the notices above with source distributions.
