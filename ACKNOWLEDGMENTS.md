# Acknowledgments

## HTTP range and coverage checks

Ethoria contributors adapted portions of [FluxDown](https://github.com/zerx-lab/FluxDown/tree/1711460e2e7c068256f0a237226eef92cdea1b24) by its upstream contributors on 2026-12-27. The source revision is `1711460e2e7c068256f0a237226eef92cdea1b24` (v0.6.15-rc.1), under the [GNU Affero General Public License v3](LICENSE). Ethoria uses version 3 only.

- [http_resume.rs, lines 50–84](https://github.com/zerx-lab/FluxDown/blob/1711460e2e7c068256f0a237226eef92cdea1b24/native/engine/src/http_resume.rs#L50-L84) informed the adapted finite response checks in `src/download/warp/probe.rs`. Changes include checked half-open intervals, Ethoria's header and validator helpers, and separate body completion checks.
- [segment_coordinator.rs, lines 4678–4728](https://github.com/zerx-lab/FluxDown/blob/1711460e2e7c068256f0a237226eef92cdea1b24/native/engine/src/segment_coordinator.rs#L4678-L4728) supplied coverage checks adapted in `src/download/warp/plan.rs` for ordered, bounded windows without sorting or inclusive-end arithmetic.

These adaptations are test-only and carry no warranty as provided in the license.
