# Recording spool and upload recovery

All web recording pipelines keep a local IndexedDB spool when browser storage is available. Captured chunks are persisted in order, and the in-memory backup is disabled while the spool is healthy. Before a spool starts, it checks that the browser can store recording data: WebKit private sessions reject Blob writes and then stop answering IndexedDB requests, so those recordings use the in-memory backup from the start. Every IndexedDB request also has a deadline, so a stuck request cannot hold Stop. A storage failure during capture falls back to an in-memory backup. A browser may deny or evict local storage, so this is recovery protection rather than a guarantee against data loss.

The video and its share URL are created before capture starts, and every pipeline uploads multipart parts during capture. Chromium records WebM; Safari keeps its MP4 and Firefox its WebM, and the parts are the same bytes the recorder produced. The spool stores the video id, share URL, upload subpath, dimensions and recorded length with the chunks. The media server prepares playback and thumbnails; browser-side conversion is not required to finish a web recording.

Stop waits for the recorder's final data and stop events and flushes pending local writes before completing the upload. A missing stop event has a 30-second deadline and leaves available data recoverable. The share URL is exposed while the upload finishes, and opens automatically after the server confirms receipt. Playback can still be processing at that point.

## Failure handling

- A failed live upload can switch to the durable recording and continue capture. Stop then uploads the full saved recording to the same video.
- Failed uploads retain the spool, available download, and video URL. The open dashboard retries on reconnect and makes up to three additional attempts at ten-second intervals. The user can also retry without recording again.
- An uncertain completion retains the original uploader. A manual retry checks that same multipart upload; it does not create a replacement or delete the remote object. A later missing-session response remains uncertain. The server can reconcile S3 completion against the exact ordered part ETags and total byte count. If the provider uses an incompatible ETag format, or processing has already removed the raw source, an unconfirmed completion remains recoverable rather than being guessed successful.
- Encoder failures expose the available recording for download or explicit upload, without automatically presenting a partial recording as successful capture.
- New recording releases a failed attempt for a fresh take while retaining its disk backup, which recovery then uploads to its own video. An uncertain remote upload is left intact.
- Closing the dialog after an upload error retains the retry state. Leaving the page preserves the disk spool and suspends local uploads without aborting a possibly completed remote object. A before-unload prompt protects active capture and unsent recordings where the browser supports it.
- Successful, confirmed uploads delete the spool. Explicitly restarting an active recording discards that recording. Downloading a recovered recording does not delete its backup; dismissal does.

## Recovery after reload

The recorder holds a Web Lock named after its spool session for as long as it owns the recording. The browser releases the lock when the tab closes, reloads or crashes. Recovery scans run when the dashboard recorder mounts and once per minute. A scan skips every session whose lock is still held, and recovers a lock-guarded session as soon as its lock is free. Sessions without a lock (Web Locks unavailable, or recorded by an older version) keep the idle rule: sessions updated within three minutes are skipped because they may still belong to a live or paused recording in another tab, and active sessions send a heartbeat every fifteen seconds.

A recovered session with a saved upload target is uploaded to its original video. The scan takes the session's lock first, so only one tab uploads it, and asks the server for the video's upload state:

- Still uploading: the whole spool is uploaded to the same subpath in a new multipart upload with the saved length and dimensions, then the spool is deleted. The share link the user already has keeps working.
- Already processing, processed or failed in processing: the server has the recording, so the spool is deleted without uploading.
- No upload row: aborting a multipart upload deletes the row, and so does finishing processing. Before finalizing, Stop and recovery mark the spool as possibly completed, clear that mark only after a definite failure, and mark it uploaded once the server confirms. A missing row deletes a spool marked uploaded, keeps a spool marked possibly completed on the device, and uploads any other spool.
- Video gone, a recording the browser cut short, or the server rejects the upload: the recording stays on the device as a download.
- Server state unavailable, or the upload fails: the recording stays on the device as a download and the next scans try again, up to five times.

Sessions without an upload target (from older versions) are offered as downloads. Recovery retains disk data until it is uploaded or explicitly dismissed.

Multipart S3 reconciliation follows the [AWS composite ETag definition](https://docs.aws.amazon.com/AmazonS3/latest/userguide/checking-object-integrity-upload.html). The raw upload endpoint also rejects missing or repeated part numbers and checks the stored object size before acknowledging success.
