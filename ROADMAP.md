# Ethoria roadmap

**Current phase · 5C — Warp performance and efficiency**

**Latest completed · [5C.2 — HTTP connection reuse and conditional grouping](#phase-5c2)**

**Next · [5C.3 — CPU, storage and memory optimization](#phase-5c3)**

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

[Phase 5C.1](https://github.com/Kishu1105/Ethoria/commit/89803ba028dc6985435b15abb0b96e6c1adbbc53) introduced independent scheduling. A free reader can request the next available range while its partner is still working. The scheduler allows two readers and tracks at most 32 pieces of the file at once. The [regression tests](src/download/warp/continuous_tests.rs) cover a slow first range, reassignment, cancellation, retries and changes to the remote file.

### Phase 5C.2

**Complete · HTTP connection reuse and conditional grouping**

The test-only Warp client can keep two idle connections per host, one for each reader. When the server keeps a connection open, a reader can reuse it for another request. Normal keeps its existing limit of one idle connection per host.

Warp uses the first one-byte probe to choose a request size once per file. On fast connections, small requests let a free reader take more work sooner. Larger requests slowed some local transfers and could leave one reader waiting for a slow partner. When each response takes longer to start, grouping adjacent ranges cuts the number of times a reader must wait for a response.

| Probe and file size | Maximum per request |
| --- | --- |
| Probe took less than 50 ms or needed a retry | 4 MiB |
| First probe took at least 50 ms, file 32 to under 64 MiB | 4 MiB |
| First probe took at least 50 ms, file 64 to under 128 MiB | 8 MiB |
| First probe took at least 50 ms, file at least 128 MiB | 16 MiB |

Grouping remains experimental. **The 50 ms threshold needs more testing.** Opening a new connection can make the probe slow even when later requests are fast.

Warp uses this strategy only for eligible files of at least 32 MiB. Each reader streams into bounded buffers. Warp still checks and syncs each 4 MiB piece separately, including a shorter final piece. After an interruption, it retries missing pieces individually and checks that the remote file is unchanged. The last piece of a response waits for a clean end, and a final SHA-256 check covers the file. The [grouped request tests](src/download/warp/group_tests.rs) exercise these safeguards. Recovery across app restarts remains planned for [Phase 5D](#phase-5d).

### Phase 5C.3

**Next · CPU, storage and memory optimization**

CPU cost varied under bandwidth limits. We need longer comparisons at matched speeds to understand where the time goes.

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
| 5C.1 | Continuous scheduling for two independent readers |
| [5C.2](#phase-5c2) | HTTP connection reuse and conditional grouping of adjacent ranges |

See [Contributing](CONTRIBUTING.md) to propose a change. Use the [security policy](SECURITY.md) for private vulnerability reports.
