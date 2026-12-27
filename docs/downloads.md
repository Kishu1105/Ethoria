# Managing downloads

[Back to Ethoria](../README.md)

## Files and folders

Use direct HTTP or HTTPS links. Ethoria rejects URLs containing a username or password. In **Multiple URLs**, blank lines are ignored. Correct the indicated invalid lines and exact duplicates before submitting. Each file uses the selected destination.

For a single file, an edited name takes precedence. Otherwise the server can supply a filename when the transfer starts. If a file already exists, Ethoria chooses a numbered name such as `Manual (1).pdf`. A dotted progress track means the total size is unknown. The dashboard shows the combined speed of running transfers. The waveform is decorative.

## Queue order and bandwidth

Open **Queued** and use a row's actions to move it up, down, first or last. Positions refer to the entire queue even during a search. **Start Next** moves a file ahead of other waiting files. It does not interrupt a running download. Removing a waiting entry leaves existing files alone.

- **Pause Queue** prevents new starts. Active files can keep transferring or retrying.
- **Pause All** also asks eligible active transfers to pause. Transfers that cannot pause safely may continue.
- **Resume Queue** allows waiting files to start. Resume an individually paused file from its own row.

Set a global cap on the dashboard or in Settings. Use a row's menu to limit that file or set **Priority**. High, Normal and Low use relative weights of 4, 2 and 1 when sharing a global limit. Actual rates depend on available capacity, server speed and individual caps. With the global limit off, individual limits still apply. Priority does not change queue order.

Speeds use decimal units. One MB/s equals 1,000,000 bytes per second. The meter shows a recent sample, so short bursts can differ from a sustained limit.

## After a disconnect or restart

Ethoria retries selected transient failures up to five times per user-started attempt. A server's requested wait can delay **Retry now**. Check disk space and permissions if storage errors persist.

1. After a restart, open **Paused** or **Review saved**. Ethoria waits for your instruction before it sends new download requests.
2. Reconnect a missing drive or unlock the destination. Keep the original `.part` file in place. Choose **Resume** for a verified transfer or **Finish** when the complete file is ready to publish.
3. For an expired link, **Replace URL** is available on eligible rows. The replacement must match the origin, path, strong ETag and length. Checking the existing prefix downloads it again and uses bandwidth.
4. If verification fails, **Restart** begins again. Confirm only when you are willing to lose the saved progress.

Ethoria writes to an exclusive partial file and records durable progress in SQLite. Recovery checks file identity, length and a SHA-256 digest of the saved prefix before reuse. Uncommitted bytes may be downloaded again. A crash before ownership is recorded can leave an unverified partial file. Ethoria does not scan for unrelated partial files to delete.

## Local privacy

The database lives in `%LOCALAPPDATA%\Ethoria\ethoria.db`. Windows protects source URLs, paths and recovery details with the current user's Data Protection API. Filenames, sizes, statuses and timestamps remain readable. Keep the database, its journals, signed links and screenshots of personal downloads out of bug reports.

Close Ethoria before backing up the whole data folder. Opening a newer version may upgrade the database beyond what older builds can read.
