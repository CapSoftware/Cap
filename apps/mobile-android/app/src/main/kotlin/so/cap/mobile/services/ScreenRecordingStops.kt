package so.cap.mobile.services

import kotlin.coroutines.CoroutineContext
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource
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
import so.cap.kit.RecordingCut
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingSpace
import so.cap.kit.RecordingUploads
import so.cap.media.SegmentWriterException

enum class ScreenRecordingStop {
    APP,
    NOTIFICATION,
    OVERLAY,
    SYSTEM,
    LOCKED,
    LIMIT,
    NO_SPACE,
    FAILED,
}

internal fun ScreenRecordingStop.end(failure: SegmentWriterException.Reason?): RecordingEnd =
    when (this) {
        ScreenRecordingStop.APP,
        ScreenRecordingStop.NOTIFICATION,
        ScreenRecordingStop.OVERLAY -> RecordingEnd.STOPPED
        ScreenRecordingStop.SYSTEM -> RecordingEnd.CAPTURE_REVOKED
        ScreenRecordingStop.LOCKED -> RecordingEnd.PHONE_LOCKED
        ScreenRecordingStop.LIMIT -> RecordingEnd.TIME_LIMIT
        ScreenRecordingStop.NO_SPACE -> RecordingEnd.NO_SPACE
        ScreenRecordingStop.FAILED ->
            if (failure == SegmentWriterException.Reason.WRITE_FAILED) RecordingEnd.WRITE_FAILED
            else RecordingEnd.ENCODER_FAILED
    }

/** A phone that is full fails to write before it is measured as full. */
internal fun RecordingEnd.explained(spaceLeft: () -> SpaceLeft): RecordingEnd =
    if (
        this == RecordingEnd.WRITE_FAILED &&
            spaceLeft().seconds < RecordingSpace.MINIMUM_START_SECONDS
    ) {
        RecordingEnd.NO_SPACE
    } else {
        this
    }

class ScreenRecordingStops(
    private val scope: CoroutineScope,
    limit: Duration?,
    private val time: TimeSource = TimeSource.Monotonic,
    private val onStop: (ScreenRecordingStop) -> Unit,
) {
    var reason: ScreenRecordingStop? = null
        private set

    var limit: Duration? = limit
        private set

    private var remaining = limit
    private var since = time.markNow()
    private var limitTimer: Job? = limit?.let(::arm)

    fun pause() {
        val timer = limitTimer ?: return
        timer.cancel()
        limitTimer = null
        remaining = remaining?.minus(since.elapsedNow())
    }

    fun resume() {
        if (reason != null || limitTimer != null) return
        val left = remaining ?: return
        since = time.markNow()
        limitTimer = arm(left)
    }

    fun lift() {
        limitTimer?.cancel()
        limitTimer = null
        remaining = null
        limit = null
    }

    private fun arm(after: Duration): Job = scope.launch {
        delay(after)
        stop(ScreenRecordingStop.LIMIT)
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
    cut: RecordingCut? = null,
    context: CoroutineContext = Dispatchers.IO,
): Boolean =
    try {
        withContext(context) { keepScreenRecording(uploads, api, jobId, durationSeconds, cut) }
    } finally {
        RecordingUploads.markActive(jobId, false)
    }

suspend fun keepScreenRecording(
    uploads: RecordingUploads,
    api: CapApi,
    jobId: String,
    durationSeconds: Double,
    cut: RecordingCut? = null,
): Boolean {
    val job = uploads.job(jobId) ?: return false
    if (
        durationSeconds >= ScreenRecordingStops.MINIMUM_SECONDS &&
            (job.phase != RecordingJob.Phase.FAILED || job.recordedDuration != null)
    ) {
        uploads.finish(jobId, durationSeconds, cut)
        return true
    }
    val capId = uploads.discard(jobId)?.let(CapId::parse) ?: return false
    try {
        api.deleteCap(capId)
    } catch (_: CapApiException) {}
    return false
}
