# Ethoria roadmap

**Current phase · 5C — Warp performance and efficiency**

**Latest completed · [5C.5 — Comparative benchmarking and performance analysis](#phase-5c5)**

**Current priority · [5C.6A — Storage efficiency and ownership validation](#phase-5c6a)**

Ethoria is a **pre-alpha Windows download manager**. Use **Normal** for downloads in the desktop app. **Warp** is a test-only prototype. The selector is a preview. Completing an engine milestone does not enable Warp in the app.

[Find a first task](CONTRIBUTING.md#first-contributions) · [Help with Warp](CONTRIBUTING.md#working-on-warp) · [Browse open issues](https://github.com/Kishu1105/Ethoria/issues) · [Build from source](README.md#build-and-run)

## Where we are

| Phase | Status | Work |
| --- | --- | --- |
| 1–4 | Complete | Windows interface, Normal downloads, recovery, queue and bandwidth controls |
| 5A–5B | Complete | Warp design, two-reader prototype and public source launch |
| [5C](#phase-5c) | **Current** | Make parallel downloads efficient and decide when they help |
| [5D](#phase-5d) | Planned | Persistent segmented recovery |
| [5E](#phase-5e) | Planned | Production Warp integration and release readiness |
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

Warp uses a one-byte probe as a starting hint. Smaller requests let a free reader take more work sooner. When each response takes a while to start, grouping adjacent ranges reduces the number of waits. [Phase 5C.4A](#phase-5c4a) added the ability to reconsider the size as requests finish.

| Probe and file size | Initial request size |
| --- | --- |
| Probe took less than 50 ms or needed a retry | 4 MiB |
| First probe took at least 50 ms, file 32 to under 64 MiB | 4 MiB |
| First probe took at least 50 ms, file 64 to under 128 MiB | 8 MiB |
| First probe took at least 50 ms, file at least 128 MiB | 16 MiB |

Grouping remains experimental. **The 50 ms threshold needs more testing.** Opening a new connection can make the probe slow even when later requests are fast.

Warp uses this strategy only for eligible files of at least 32 MiB. Each reader streams into bounded buffers. Warp still checks and syncs each 4 MiB piece separately, including a shorter final piece. After an interruption, it retries missing pieces individually and checks that the remote file is unchanged. The last piece of a response waits for a clean end, and a final SHA-256 check covers the file. The [grouped request tests](src/download/warp/group_tests.rs) exercise these safeguards. Recovery across app restarts remains planned for [Phase 5D](#phase-5d).

### Phase 5C.3

**Complete · Parallel integrity verification**

Warp rereads the finished file once. While one thread rebuilds an ordered record from the hashes of 4 MiB pieces, a temporary worker calculates the ordinary SHA-256 of the entire file in byte order. Warp compares the rebuilt record with the one saved during the transfer. These independent checks share two [reusable writer buffers](src/download/warp/positional.rs). A buffer is available for reuse only after both checks have read it.

In controlled local tests, [parallel verification](src/download/warp/integrity.rs) finished sooner but used more CPU time per verified GiB. The benefit on systems with fewer cores or competing downloads still needs testing.

### Phase 5C.4

**Complete · Adaptive connections and resource use**

#### Phase 5C.4A

**Complete · Adaptive request sizing**

Test-only Warp compares how long readers wait for response headers with how long it takes to receive and store 4 MiB of data. If the first connection was slow but later responses start quickly, Warp can switch to smaller requests. If later responses repeatedly start slowly, it can group more pieces. The [request policy](src/download/warp/sizing.rs) uses existing traffic and waits for consistent evidence before changing its choice.

Only new requests can change size. Warp chooses up to 4, 8 or 16 MiB depending on file size and available work. A slow reader or an active bandwidth limit can bring the next request back to a single piece. After an interruption, Warp retries missing pieces individually. Each 4 MiB piece and any shorter final piece still gets its own integrity check.

The timing thresholds remain experimental. Connection setup and server delays can be difficult to separate. CPU cost and performance under changing conditions still need testing. The prototype still allows at most two readers.

#### Phase 5C.4B

**Complete · Intelligent adaptive reader scaling**

Experimental Warp starts an adaptive transfer with one reader. If enough work and connection capacity remain, a second reader can try a real range of the file. The [controller](src/download/warp/scaling.rs) uses completed pieces to compare how much data reaches disk per second with one reader and with two. If the benefit is too small, it lets the extra reader finish its current request and stops assigning it new work.

Reader count and [request size](#phase-5c4a) are separate decisions. Both readers share one bandwidth allocation for the file. Global and per-host request limits still apply. In 5C.4B, the controller used one reader for retries and whenever a client-side speed limit applied. [5C.4C](#phase-5c4c) refined both decisions.

Short downloads and changing server delays can make the initial estimate unreliable. Warp remains **experimental and test-only**. The desktop app continues to use Normal mode.

#### Phase 5C.4C

**Complete · Resource-aware optimization and stabilization**

Warp can try a second reader during the first response. It samples the first 512 KiB and considers response delay, time spent writing and the file’s available bandwidth. A speed limit can leave room for a second reader if one connection cannot fill it. When both readers slow down on a shared link, Warp can stop assigning work to the helper sooner. The helper finishes its current request before releasing its slot.

On the first retry, Warp starts with one missing piece. Once it verifies and saves that piece, it can try two independent 4 MiB requests if enough work remains. Later retries stay serial. Warp still checks each piece and rereads the completed file. This recovery works within the current transfer. Recovery across restarts is planned for [Phase 5D](#phase-5d).

Repeated tests with one reusable HTTP client covered completion, cancellation and interrupted transfers. They tracked memory, handles and tasks through connection pool expiry. **Warp remains experimental and test-only. Normal is the production desktop engine.**

### Phase 5C.5

**Complete · Comparative benchmarking and performance analysis**

Local tests compared Normal with fixed and adaptive reader counts in experimental Warp. They measured time to a verified file, CPU use and how often readers worked simultaneously. A second connection can help when a server limits each connection separately. When all connections share one limit, another reader may add work without increasing the available bandwidth.

The tests also identified time spent checking file ownership on Windows. Before defining what Warp saves for recovery, we need to understand which storage operations are essential, when extra requests help and how much CPU verification needs. These questions guide the three steps below. Warp remains **experimental and test-only**.

### Phase 5C.6

#### Phase 5C.6A

**Current · Storage efficiency and ownership-validation optimization**

Measure the cost of checking a partial file, writing at a specific offset and flushing data to disk. Look for repeated work while keeping every check for a changed directory, replaced file, reparse point or extra hard link. A piece must reach disk and pass verification before Warp records it as complete.

#### Phase 5C.6B

**Planned · Request grouping and adaptive scheduling**

Reduce unnecessary HTTP requests. Test whether accounting for connection setup and changing response delays helps Warp decide when to group ranges or add a reader, especially near the end of a short transfer. Keep memory bounded and respect server limits.

#### Phase 5C.6C

**Planned · CPU optimization and performance validation**

Investigate buffer allocations and reduce CPU time per verified GiB. Repeat tests on different processor configurations, including lower-core systems. Check sustained throughput, memory and handle use over repeated transfers before deciding whether more readers are justified.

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
| [5C.3](#phase-5c3) | Independent piece and whole-file checks in one final reread using bounded buffers |
| [5C.4A](#phase-5c4a) | Adaptive sizing of new requests based on response delays and delivery time |
| [5C.4B](#phase-5c4b) | Adaptive selection between one and two readers using observed transfer rates |
| [5C.4C](#phase-5c4c) | Earlier reader trials, bandwidth-aware scheduling and guarded parallel retry |
| [5C.5](#phase-5c5) | Comparative benchmarking and performance analysis across server limits and reader counts |

See [Contributing](CONTRIBUTING.md) to propose a change. Use the [security policy](SECURITY.md) for private vulnerability reports.
