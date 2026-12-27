# Ethoria roadmap

**Current phase · 5C — Warp performance and efficiency**

**Completed · [5C.1 — Continuous scheduling](https://github.com/Kishu1105/Ethoria/commit/89803ba028dc6985435b15abb0b96e6c1adbbc53)**

**Next · [5C.2 — HTTP connection reuse and fewer requests](#phase-5c2)**

Ethoria is a **pre-alpha Windows download manager**. Use **Normal** for downloads in the desktop app. **Warp** is a test-only prototype. The selector is a preview. Completing an engine milestone does not enable Warp in the app.

[Find a first task](CONTRIBUTING.md#first-contributions) · [Help with Warp](CONTRIBUTING.md#working-on-warp) · [Browse open issues](https://github.com/Kishu1105/Ethoria/issues) · [Build from source](README.md#build-and-run)

## Where we are

| Phase | Status | Work |
| --- | --- | --- |
| 1–4 | Complete | Windows interface, Normal downloads, recovery, queue and bandwidth controls |
| 5A–5B | Complete | Warp design, two-reader prototype and public source launch |
| [5C](#phase-5c) | **Current** | Make parallel downloads efficient and decide when they help |
| [5D](#phase-5d) | Planned | Save and safely recover segmented downloads |
| [5E](#phase-5e) | Planned | Validate the Windows app and decide whether to enable Warp |
| [6](#phase-6) | Planned | First public Windows beta build |

The order reflects current priorities. Dates and release decisions depend on the evidence from each phase.

## Available today

| Area | What you can do |
| --- | --- |
| Transfers | Download direct HTTP and HTTPS links, paste multiple URLs and run several files at once in Normal mode. |
| Queue | Save and reorder waiting files, start the next one, pause the queue or remove entries. |
| Recovery | Pause and resume supported transfers, retry transient failures and review interrupted downloads after a crash. |
| History | Restore the queue, download records and preferences after closing the app. |
| Bandwidth | Cap total or per-file speed and share limited bandwidth using High, Normal and Low priorities. |
| Interface | Switch between light and dark themes, search by filename and filter by status or file type. |

See the [download guide](docs/downloads.md) for everyday use and limitations.

## Phase 5C

### Phase 5C.1 — Continuous scheduling · Complete

Previously, Warp waited for both readers to finish a pair of ranges. Now a free reader can request the next available range while its partner is still working. The scheduler allows two readers and tracks at most 32 pieces of the file at once. The [regression tests](src/download/warp/continuous_tests.rs) cover a slow first range, reassignment, cancellation, retries and changes to the remote file.

One question remains open. In local tests with a 5 MB/s limit per connection, CPU time per GiB increased in five of six pairs. We want a longer, matched-speed comparison before drawing conclusions about the cause.

### Phase 5C.2

**Next up — reuse HTTP connections and reduce request count.** A connection can carry several requests. We need to measure the two costs separately.

1. **Measure connection reuse.** Compare the current client with a test configuration that can keep two idle connections per host. Keep request size fixed for this experiment.
2. **Group adjacent ranges.** Compare 4, 8 and 16 MiB requests while keeping a separate integrity check for every 4 MiB. Stream into the existing buffers. Include short final ranges and responses that end early.
3. **Check the trade-off.** Repeat the slow-reader test. Larger requests may leave one reader waiting or force a retry to transfer more data. Count those bytes and measure cancellation time alongside speed.

For a 512 MiB file, the current approach needs 128 data requests and one discovery request. A 16 MiB span could bring that to **32 data requests plus one probe** on an uninterrupted transfer. This is a target to test. Fewer requests alone are insufficient if completion time, CPU use or recovery gets worse.

**A useful first test**

Start with the [HTTP client](src/download/client.rs), [coordinator](src/download/warp/parallel.rs) or [local test server](src/download/warp/loopback.rs). Count requests and accepted connections separately so both experiments can use the same test.

### Phase 5C.3 — CPU, storage and memory

- Measure CPU seconds per verified GiB at matched transfer rates. Profile network wakeups, hashing, file writes, synchronization and final verification separately.
- Test whether a slow write blocks the other reader. Keep the writer bounded and preserve exclusive file ownership.
- Compare Windows working set and private bytes separately. Repeat transfers and cleanup to check for retained buffers, tasks and handles.

Keep changes that reduce measured overhead while preserving integrity checks and responsiveness.

### Phase 5C.4 — Adaptive connections

- Start with a single reader and try a second only when enough work remains to offset connection setup. Use useful bytes written per second to decide whether to keep it.
- Simulate shared bandwidth caps, slow responses, server cooldowns and several files competing for the same host. Give each file one share of bandwidth regardless of reader count.
- Evaluate a third reader only after the two-reader policy is reliable. The current prototype stays at two. Respect host and global request limits, including probes and retries.

### Phase 5C.5 — Comparative benchmarks

Compare Normal, fixed-reader Warp and adaptive Warp under the same conditions. Use unrestricted transfers, per-connection limits, a shared cap, delayed responses and uneven readers. For comparisons with other clients, record actual concurrency and differences in verification or persistence.

Report completion time through final verification, CPU time per GiB, peak memory, requests, connections and replayed bytes. Run paired trials in alternating order and report variability. Use the results to identify when Normal should remain the preferred mode.

## Phase 5D

**Goal — recover a file even when its completed pieces are out of order.** Normal already supports recovery. Warp needs a record of which ranges reached disk safely.

| Step | Planned work | What to demonstrate |
| --- | --- | --- |
| 5D.1 | Store verified range records and protected recovery details. Rehearse database migration on isolated copies. | A checkpoint never claims bytes that have yet to reach disk. Existing Normal history survives migration. |
| 5D.2 | Test pause, restart, cancellation, interrupted finalization and disk failures. | Resume only verified ranges. Reject changed remote content and replaced partial files. Preserve unrelated files. |
| 5D.3 | Connect recovery to the queue and explain fallback or restart choices in the interface while Warp remains disabled for ordinary use. | Reopening the app makes no automatic download requests. A user can understand what was saved and what action is safe. |

## Phase 5E

**Goal — decide whether Warp is ready for opt-in use.**

- **5E.1 · Performance and endurance.** Repeat large-file and mixed-queue tests. Check sustained limits, priority fairness, idle resource use and Normal performance. Every successful synthetic transfer must match its source byte for byte and by SHA-256.
- **5E.2 · Windows integration.** Rehearse migration and rollback. Check both themes, display scaling, keyboard controls, shutdown and recovery under load. Verify the app can stop admitting new Warp jobs without losing saved work.

Normal remains the default. Enabling Warp requires a separate review of the measured benefit, unresolved risks and recovery tests.

## Phase 6

**First public Windows beta.** Prepare a versioned Windows x64 build, matching source, checksums, third-party notices, release notes and known limitations. Test a clean setup and document how to report problems without exposing download links or personal files. The source is public today. A downloadable beta is a separate milestone.

## Ideas without a scheduled phase

- **Browser integration.** Explore an explicit handoff of links with control over permissions and private data.
- **Scheduling.** Explore start times and download windows for the existing queue.
- **Everyday use.** Improve keyboard navigation, progress details and the layout of long lists on small screens.

## Completed milestones

| Phase | What changed |
| --- | --- |
| 1 | Native Windows interface, dark and light themes, search and file categories |
| 2–2.5 | Streaming HTTP and HTTPS downloads, cancellation, retries and memory profiling |
| 3A–3C | Pause and resume, persistent history and preferences, crash recovery and network retries |
| 4A–4B.5 | Persistent queue, batch links, concurrent downloads and interface refinements |
| 4C.1–4C.3 | Global and per-file limits, weighted priorities and cleanup of retained bandwidth state |
| 5A–5A.1 | Warp architecture, licensing and source reuse review |
| 5B.1–5B.3 | HTTP range checks, bounded planning, positional writes, integrity checks and a two-reader prototype |
| 5B.4–5B.5 | Contributor documentation, public roadmap and source launch |

See [Contributing](CONTRIBUTING.md) to propose a change. Use the [security policy](SECURITY.md) for private vulnerability reports.
