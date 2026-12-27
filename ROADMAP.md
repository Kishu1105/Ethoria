# Ethoria roadmap

Ethoria is in pre-alpha. The list below separates features available in the Windows app from work under consideration. Priorities can change.

## Available today

| Area | What you can do |
| --- | --- |
| Transfers | Download direct HTTP and HTTPS links, paste multiple URLs and run several files at once in Normal mode. |
| Queue | Save and reorder waiting files, start the next one, pause the queue or remove entries. |
| Recovery | Pause and resume supported transfers, retry transient failures and review interrupted downloads after a crash. |
| History | Restore the queue, download records and preferences after closing the app. |
| Bandwidth | Cap total or per-file speed and share limited bandwidth using High, Normal and Low priorities. |
| Interface | Switch between light and dark themes, search by filename and filter by status or file type. |

## Experimental

**Warp** reads separate byte ranges of a file in controlled tests. The prototype checks server support and file identity, uses up to two readers and verifies the assembled data. The desktop selector is a preview. Use Normal for all downloads.

## Planned work

- **Adaptive Warp downloads.** Assign work as readers finish and decide when extra connections are useful. Respect server limits and retain a safe single-stream path.
- **Efficiency.** Measure CPU time per file, memory retention and connection reuse. Keep idle work and buffering bounded.
- **Advanced recovery.** Investigate verified segmented progress across restarts and clearer recovery choices.
- **Browser integration.** Explore an explicit handoff of links with control over permissions and private data.
- **Scheduling.** Explore start times and download windows for the existing queue.
- **Everyday use.** Improve keyboard navigation, progress details and the layout of long lists on small screens.

See the [download guide](docs/downloads.md) for current limitations and [Contributing](CONTRIBUTING.md) to suggest a change.
