package so.cap.mobile.services

import kotlin.coroutines.CoroutineContext
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.PlanStatus
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingUploads

enum class ScreenRecordingStop {
    APP,
    NOTIFICATION,
    SYSTEM,
    LOCKED,
    LIMIT,
    FAILED,
}

class ScreenRecordingStops(
    scope: CoroutineScope,
    limit: Duration?,
    private val onStop: (ScreenRecordingStop) -> Unit,
) {
    var reason: ScreenRecordingStop? = null
        private set

    private var limitTimer: Job? = limit?.let {
        scope.launch {
            delay(it)
            stop(ScreenRecordingStop.LIMIT)
        }
    }

    fun lift() {
        limitTimer?.cancel()
        limitTimer = null
    }

    fun stop(reason: ScreenRecordingStop) {
        if (this.reason != null) return
        this.reason = reason
        lift()
        onStop(reason)
    }

    companion object {
        val FREE_LIMIT = 300.seconds
        const val MINIMUM_SECONDS = 1.0
    }
}

suspend fun screenRecordingIsUnlimited(api: CapApi, saved: () -> PlanStatus?): Boolean =
    try {
        api.plan().upgraded
    } catch (_: CapApiException) {
        saved()?.upgraded == true
    }

suspend fun concludeScreenRecording(
    uploads: RecordingUploads,
    api: CapApi,
    jobId: String,
    durationSeconds: Double,
    context: CoroutineContext = Dispatchers.IO,
): Boolean =
    try {
        withContext(context) { keepScreenRecording(uploads, api, jobId, durationSeconds) }
    } finally {
        RecordingUploads.markActive(jobId, false)
    }

suspend fun keepScreenRecording(
    uploads: RecordingUploads,
    api: CapApi,
    jobId: String,
    durationSeconds: Double,
): Boolean {
    val job = uploads.job(jobId) ?: return false
    if (
        job.phase != RecordingJob.Phase.FAILED &&
            durationSeconds >= ScreenRecordingStops.MINIMUM_SECONDS
    ) {
        uploads.finish(jobId, durationSeconds)
        return true
    }
    val capId = uploads.discard(jobId)?.let(CapId::parse) ?: return false
    try {
        api.deleteCap(capId)
    } catch (_: CapApiException) {}
    return false
}
