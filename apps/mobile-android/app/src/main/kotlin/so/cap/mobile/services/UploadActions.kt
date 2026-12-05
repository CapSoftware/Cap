package so.cap.mobile.services

import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.mobile.CapApplication
import so.cap.mobile.app.preparingTag

object UploadActions {
    private const val ACTION_CANCEL_UPLOAD = "so.cap.mobile.action.CANCEL_UPLOAD"
    private const val EXTRA_CAP_ID = "capId"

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

    internal fun cancelAction(intent: Intent) = intent.action == ACTION_CANCEL_UPLOAD

    internal fun cancelCapId(intent: Intent) =
        intent.takeIf(::cancelAction)?.getStringExtra(EXTRA_CAP_ID)
}

class UploadActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val capId = UploadActions.cancelCapId(intent) ?: return
        val pending = goAsync()
        CoroutineScope(Dispatchers.IO).launch {
            try {
                val services = (context.applicationContext as CapApplication).services
                val record = services.pendingUploads.records.firstOrNull { it.capId == capId }
                val recording = services.recordingUploads.jobs.firstOrNull { it.capId == capId }
                if (recording != null) {
                    services.recordingUploads.discard(recording.id)
                    CapId.parse(capId)?.let { id ->
                        try {
                            services.api.deleteCap(id)
                        } catch (_: CapApiException) {}
                    }
                } else if (record != null) {
                    services.workManager.cancelUniqueWork(UploadWorker.workName(capId)).result.get()
                    services.pendingUploads.remove(capId)
                    CapId.parse(capId)?.let { id ->
                        try {
                            services.api.deleteCap(id)
                        } catch (_: CapApiException) {}
                    }
                }
                val manager = context.getSystemService(NotificationManager::class.java)
                manager.cancel(capId, 1)
                manager.cancel(preparingTag(capId), 1)
            } finally {
                pending.finish()
            }
        }
    }
}
