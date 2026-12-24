package so.cap.mobile.services

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.widget.Toast
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.LiveKind
import so.cap.mobile.app.LivePhase
import so.cap.mobile.app.LiveState

object UploadActions {
    private const val ACTION_CANCEL_UPLOAD = "so.cap.mobile.action.CANCEL_UPLOAD"
    internal const val ACTION_COPY_LINK = "so.cap.mobile.action.COPY_LINK"
    internal const val ACTION_RETRY_RECORDING = "so.cap.mobile.action.RETRY_RECORDING"
    private const val ACTION_RETRY_UPLOAD = "so.cap.mobile.action.RETRY_UPLOAD"
    private const val EXTRA_UPLOAD_ID = "uploadId"
    internal const val EXTRA_CAP_ID = "capId"
    internal const val EXTRA_JOB_ID = "jobId"
    internal const val EXTRA_TITLE = "title"
    internal const val EXTRA_LINK = "link"
    internal const val EXTRA_KIND = "kind"

    fun share(context: Context, capId: String, shareUrl: String): PendingIntent {
        val send =
            Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, shareUrl)
        return PendingIntent.getActivity(
            context,
            capId.hashCode(),
            Intent.createChooser(send, null),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
    }

    fun cancelUpload(context: Context, capId: String): PendingIntent =
        PendingIntent.getBroadcast(
            context,
            capId.hashCode(),
            Intent(context, UploadActionReceiver::class.java)
                .setAction(ACTION_CANCEL_UPLOAD)
                .putExtra(EXTRA_CAP_ID, capId),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    fun copyLink(
        context: Context,
        capId: String,
        title: String,
        shareUrl: String,
        kind: LiveKind?,
    ): PendingIntent =
        PendingIntent.getBroadcast(
            context,
            capId.hashCode(),
            Intent(context, UploadActionReceiver::class.java)
                .setAction(ACTION_COPY_LINK)
                .putExtra(EXTRA_CAP_ID, capId)
                .putExtra(EXTRA_TITLE, title)
                .putExtra(EXTRA_LINK, shareUrl)
                .putExtra(EXTRA_KIND, kind?.name)
                .setIdentifier(kind?.name),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    fun retryRecording(context: Context, jobId: String, capId: String?): PendingIntent =
        PendingIntent.getBroadcast(
            context,
            jobId.hashCode(),
            Intent(context, UploadActionReceiver::class.java)
                .setAction(ACTION_RETRY_RECORDING)
                .putExtra(EXTRA_JOB_ID, jobId)
                .putExtra(EXTRA_CAP_ID, capId),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    fun retryUpload(context: Context, uploadId: String): PendingIntent =
        PendingIntent.getBroadcast(
            context,
            uploadId.hashCode(),
            Intent(context, UploadActionReceiver::class.java)
                .setAction(ACTION_RETRY_UPLOAD)
                .putExtra(EXTRA_UPLOAD_ID, uploadId),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    internal fun retryUploadId(intent: Intent) =
        intent.takeIf { it.action == ACTION_RETRY_UPLOAD }?.getStringExtra(EXTRA_UPLOAD_ID)

    internal fun cancelAction(intent: Intent) = intent.action == ACTION_CANCEL_UPLOAD

    internal fun cancelCapId(intent: Intent) =
        intent.takeIf(::cancelAction)?.getStringExtra(EXTRA_CAP_ID)
}

class UploadActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        UploadActions.retryUploadId(intent)?.let { id ->
            val services = (context.applicationContext as CapApplication).services
            services.notifications.cancel(id)
            services.uploadCenter.retry(id)
            return
        }
        when (intent.action) {
            UploadActions.ACTION_COPY_LINK -> copyLink(context, intent)
            UploadActions.ACTION_RETRY_RECORDING -> retryRecording(context, intent)
            else -> cancelUpload(context, intent)
        }
    }

    private fun copyLink(context: Context, intent: Intent) {
        val capId = intent.getStringExtra(UploadActions.EXTRA_CAP_ID) ?: return
        val link = intent.getStringExtra(UploadActions.EXTRA_LINK) ?: return
        context
            .getSystemService(ClipboardManager::class.java)
            .setPrimaryClip(
                ClipData.newPlainText(context.getString(R.string.cap_link_clip_label), link)
            )
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            Toast.makeText(context, R.string.cap_link_copied, Toast.LENGTH_SHORT).show()
        }
        val kind =
            LiveKind.entries.firstOrNull {
                it.name == intent.getStringExtra(UploadActions.EXTRA_KIND)
            } ?: return
        val notifications = (context.applicationContext as CapApplication).services.notifications
        notifications.post(
            capId,
            notifications.upload(
                intent.getStringExtra(UploadActions.EXTRA_TITLE).orEmpty(),
                kind,
                LiveState(
                    LivePhase.Done,
                    1.0,
                    capId = capId,
                    shareUrl = link,
                    linkCopied = true,
                ),
                stale = false,
            ),
        )
    }

    private fun retryRecording(context: Context, intent: Intent) {
        val jobId = intent.getStringExtra(UploadActions.EXTRA_JOB_ID) ?: return
        val services = (context.applicationContext as CapApplication).services
        services.recordingCoordinator.start()
        services.notifications.cancel(intent.getStringExtra(UploadActions.EXTRA_CAP_ID) ?: jobId)
        val pending = goAsync()
        CoroutineScope(Dispatchers.IO).launch {
            try {
                if (services.recordingUploads.retry(jobId)) RecordingUploadWorker.enqueue(context)
            } finally {
                pending.finish()
            }
        }
    }

    private fun cancelUpload(context: Context, intent: Intent) {
        val capId = UploadActions.cancelCapId(intent) ?: return
        val pending = goAsync()
        CoroutineScope(Dispatchers.IO).launch {
            try {
                val services = (context.applicationContext as CapApplication).services
                val record = services.pendingUploads.ofCap(capId)
                val recording = services.recordingUploads.jobs.firstOrNull { it.capId == capId }
                if (recording != null) {
                    services.recordingUploads.discard(recording.id)
                    CapDeletionWorker.enqueue(services.workManager, capId, recording.userId)
                        .result
                        .get()
                } else if (record != null) {
                    services.uploadCenter.giveUp(record)
                }
                services.notifications.cancel(capId)
            } finally {
                pending.finish()
            }
        }
    }
}
