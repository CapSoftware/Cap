package so.cap.mobile.app

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.RecordingUploads

class RecordingCoordinator(
    val recordings: RecordingUploads,
    private val api: CapApi,
    private val scope: CoroutineScope,
    private val startUploads: () -> Unit,
) {
    var session: SessionModel? = null

    fun cameraRecordingStopped(jobId: String) {
        startUploads()
        session?.refreshLibraries()
    }

    fun deleteCap(capId: String) {
        val id = CapId.parse(capId) ?: return
        scope.launch {
            try {
                api.deleteCap(id)
                session?.refreshLibraries()
            } catch (_: CapApiException) {}
        }
    }
}
