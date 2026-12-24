package so.cap.mobile.services

import java.io.File
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.CapInPictureLog
import so.cap.kit.PictureArea
import so.cap.kit.RecordingSpace
import so.cap.kit.RecordingUploads
import so.cap.kit.SoundLevel
import so.cap.media.AudioSource
import so.cap.media.MicrophoneSignal
import so.cap.media.Segment
import so.cap.media.SegmentTrack

internal class LiveRecordingFeed(
    val live: LiveRecording,
    private val directory: File,
    private val forecast: RecordingSpace,
    private val scope: CoroutineScope,
    private val oneApp: Boolean = false,
    private val onNoSpace: () -> Unit,
) {
    private val sound = SoundLevel(AudioSource.SAMPLE_RATE) { live.level = it }
    private val jobs = mutableListOf<Job>()

    private var spaceWatch: Job? = null

    val cap = CapInPictureLog()

    @Volatile private var muted = false
    @Volatile private var signal = MicrophoneSignal.LIVE

    fun watchSpace() {
        spaceWatch = scope.launch {
            while (true) {
                val space =
                    withContext(Dispatchers.IO) {
                        synchronized(forecast) { RecordingReadiness.spaceLeft(directory, forecast) }
                    }
                live.space = space
                if (space.seconds == 0L) onNoSpace()
                delay(CHECK_EVERY)
            }
        }
    }

    /**
     * Cap being in front is what the picture shows then, which nobody wants as its cover. A picture
     * of one app never has Cap in it.
     */
    fun followCap(shows: Flow<Boolean>, onChange: () -> Unit = {}) {
        if (oneApp) return
        jobs += scope.launch {
            shows.collect {
                cap.screen(it, live.elapsedMillis() / 1_000.0)
                onChange()
            }
        }
    }

    fun controls(area: PictureArea?, open: Boolean) {
        if (oneApp) return
        cap.controls(area, open, live.elapsedMillis() / 1_000.0)
    }

    fun followUpload(uploads: RecordingUploads, jobId: String, onRefused: () -> Unit = {}) {
        jobs += scope.launch {
            uploads.transfer(jobId).collect { transfer ->
                live.transfer = transfer
                if (live.link is RecordingLink.Creating) {
                    val job = uploads.job(jobId)
                    val capId = job?.capId
                    val url = job?.shareUrl
                    if (capId != null && url != null) live.link = RecordingLink.Live(capId, url)
                }
                if (transfer.refused && live.link != RecordingLink.StaysOnPhone) {
                    live.link = RecordingLink.StaysOnPhone
                    onRefused()
                }
            }
        }
    }

    fun recorded(segment: Segment) {
        val seconds = if (segment.track == SegmentTrack.VIDEO) segment.duration else 0.0
        synchronized(forecast) { forecast.recorded(segment.bytes, seconds) }
        if (live.kind == RecordingKind.STUDIO) grew(segment.bytes)
    }

    fun recordedCamera(segment: Segment) {
        synchronized(forecast) { forecast.recorded(segment.bytes, 0.0) }
        grew(segment.bytes)
    }

    @Synchronized
    private fun grew(bytes: Long) {
        live.transfer = live.transfer.run { copy(recordedBytes = recordedBytes + bytes) }
    }

    fun heard(pcm: ByteArray) {
        if (live.stage == RecordingStage.RECORDING) sound.add(pcm)
    }

    fun microphone(on: Boolean) {
        muted = !on
        show()
    }

    fun signalled(signal: MicrophoneSignal) {
        this.signal = signal
        show()
    }

    fun saving() {
        spaceWatch?.cancel()
    }

    fun stop() {
        saving()
        jobs.forEach(Job::cancel)
        jobs.clear()
    }

    private fun show() {
        live.microphone =
            when {
                signal != MicrophoneSignal.LIVE -> MicrophoneStatus.TAKEN_BY_ANOTHER_APP
                muted -> MicrophoneStatus.MUTED
                else -> MicrophoneStatus.ON
            }
        if (live.microphone != MicrophoneStatus.ON) live.level = 0f
    }

    private companion object {
        val CHECK_EVERY = 5.seconds
    }
}
