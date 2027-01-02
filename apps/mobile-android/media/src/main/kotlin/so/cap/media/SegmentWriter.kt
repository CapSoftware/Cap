package so.cap.media

import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import android.os.SystemClock
import android.view.Surface
import java.nio.ByteBuffer
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.android.asCoroutineDispatcher
import kotlinx.coroutines.cancel

enum class SegmentTrack(val label: String) {
    VIDEO("video"),
    AUDIO("audio"),
}

class Segment(val track: SegmentTrack, val index: Int, val duration: Double, val bytes: Long) {
    val isInitialization: Boolean
        get() = index == 0

    val fileName: String
        get() =
            if (isInitialization) "${track.label}_init.mp4"
            else String.format(Locale.ROOT, "%s_%06d.m4s", track.label, index)
}

class SegmentWriterException(val reason: Reason, val keptSeconds: Double = 0.0) :
    Exception(reason.message) {
    enum class Reason(val message: String) {
        CANT_ENCODE("The camera's video couldn't be encoded."),
        WRITE_FAILED("Cap couldn't save the recording. Free up some space and try again."),
        UNFINISHED("Cap couldn't finish saving the recording."),
    }
}

enum class VideoEndOfInput {
    SIGNAL,
    WITHHOLD,
}

class SegmentWriter(
    private val sink: SegmentSink,
    private val video: VideoFormat,
    audio: Boolean,
    segmentInterval: Double = 2.0,
    private val onSegment: (Segment) -> Unit,
    private val onFailure: (SegmentWriterException) -> Unit,
    private val videoEndOfInput: VideoEndOfInput = VideoEndOfInput.SIGNAL,
    private val onStart: (originUs: Long) -> Unit = {},
) {
    interface Input {
        val handingOverNs: Long

        fun encodeTo(surface: Surface)

        fun pace(divisor: Int)
    }

    private val thread =
        HandlerThread("so.cap.media.SegmentWriter", Process.THREAD_PRIORITY_VIDEO).apply {
            start()
        }
    private val handler = Handler(thread.looper)
    private val scope = CoroutineScope(handler.asCoroutineDispatcher())
    private val files =
        SegmentFiles(sink, onSegment) {
            handler.post { fail(SegmentWriterException.Reason.WRITE_FAILED) }
        }
    private val drain = Drain(scope, ::release)
    private val startedAt = SystemClock.elapsedRealtime()
    private val interval = segmentInterval
    private val videoTimeline = VideoTimeline(video.fps)
    private val audioTimeline = AudioTimeline(AudioEncoder.SAMPLE_RATE)
    private val governor = CaptureGovernor()
    @Volatile private var videoEncoder: VideoEncoder
    private var parameters: Pair<ByteArray, ByteArray>? = null
    private var restarts = 0
    private var input: Input? = null
    private val audioEncoder: AudioEncoder?
    private var videoWriter: Fmp4Writer? = null
    private var audioWriter: Fmp4Writer? = null
    private val earlyAudio = ArrayDeque<Pair<ByteArray, Long>>()
    private var audioPacketsEnd = 0L
    private var requestedMark = -1L
    private var lastSync = 0L
    private var audioBroken = false
    private var finishing = false
    private var paused = false
    private var videoDone = false
    private var failure: SegmentWriterException.Reason? = null
    private var released = false
    private var stopUs: Long? = null
    private var endUs = 0L

    val videoOriginUs: Long?
        get() = videoTimeline.offsetUs

    private val failed: Boolean
        get() = failure != null

    @Volatile
    var duration = 0.0
        private set

    val inputSurface: Surface
        get() = videoEncoder.inputSurface

    internal val videoCodecName: String
        get() = videoEncoder.codecName

    internal val audioCodecName: String?
        get() = audioEncoder?.codecName

    init {
        try {
            videoEncoder = encoder()
        } catch (_: Exception) {
            files.close()
            thread.quitSafely()
            throw SegmentWriterException(SegmentWriterException.Reason.CANT_ENCODE)
        }
        audioEncoder =
            if (audio) {
                try {
                    AudioEncoder(
                        handler,
                        onConfiguration = ::audioConfiguration,
                        onPacket = ::audioPacket,
                        onEnd = ::audioEnded,
                        onError = { audioFailed() },
                    )
                } catch (_: Exception) {
                    videoEncoder.release()
                    files.close()
                    thread.quitSafely()
                    throw SegmentWriterException(SegmentWriterException.Reason.CANT_ENCODE)
                }
            } else {
                null
            }
    }

    private fun encoder() =
        VideoEncoder(
            video,
            interval.toFloat(),
            handler,
            onParameters = ::videoParameters,
            onSample = ::videoSample,
            onEnd = ::videoEnded,
            onError = { handler.post(::videoFailed) },
            endOfInput = videoEndOfInput,
        )

    fun follow(input: Input) {
        handler.post { this.input = input }
    }

    fun surfaceFailed(surface: Surface) {
        handler.post { if (surface === videoEncoder.inputSurface) videoFailed() }
    }

    fun heated(level: Int) {
        handler.post { if (!released && governor.heated(level)) applyPace() }
    }

    fun pause(timeUs: Long) {
        handler.post {
            if (finishing || paused) return@post
            paused = true
            videoTimeline.pause(timeUs)
        }
    }

    fun resume(timeUs: Long) {
        handler.post {
            if (finishing || !paused) return@post
            paused = false
            videoTimeline.resume(timeUs)
            videoEncoder.requestSyncFrame()
        }
    }

    fun appendAudio(pcm: ByteArray, timeUs: Long) {
        handler.post {
            if (finishing || failed || audioBroken || audioEncoder == null) return@post
            if (paused) return@post
            val offset = videoTimeline.offsetUs
            if (offset == null) {
                earlyAudio.addLast(pcm to timeUs)
                if (earlyAudio.size > EARLY_AUDIO_BUFFERS) earlyAudio.removeFirst()
            } else {
                audio(pcm, timeUs, offset)
            }
        }
    }

    fun finish(stopUs: Long? = null, completion: (Result<Double>) -> Unit) {
        handler.post {
            if (finishing) return@post
            finishing = true
            val reason = failure
            if (reason != null) {
                files.flush {
                    handler.post {
                        release()
                        completion(Result.failure(SegmentWriterException(reason, files.seconds)))
                    }
                }
                return@post
            }
            this.stopUs = stopUs.takeUnless { paused }
            drain.start(backlogUs(), completion) {
                keep()
                files.flushed()
                files.seconds
            }
            saving += this
            try {
                videoEncoder.finish()
            } catch (_: IllegalStateException) {
                fail(SegmentWriterException.Reason.CANT_ENCODE)
            }
        }
    }

    fun cancel(cancelled: () -> Unit = {}) {
        handler.post {
            finishing = true
            release()
            cancelled()
        }
    }

    private fun audio(pcm: ByteArray, timeUs: Long, offset: Long) {
        if (!videoTimeline.takes(timeUs)) return
        val early = AudioTimeline.bytesBefore(offset - timeUs)
        if (early >= pcm.size) return
        val startUs = maxOf(timeUs, offset)
        val silence =
            audioTimeline.silenceBefore(startUs - offset - videoTimeline.pausedUs) ?: return
        appendSilence(silence)
        appendPcm(if (early > 0) pcm.copyOfRange(early.toInt(), pcm.size) else pcm)
    }

    private fun videoParameters(sps: ByteArray, pps: ByteArray) {
        val known = parameters
        if (known != null) {
            if (!known.first.contentEquals(sps) || !known.second.contentEquals(pps)) {
                fail(SegmentWriterException.Reason.CANT_ENCODE)
            }
            return
        }
        parameters = sps to pps
        videoWriter = open(SegmentTrack.VIDEO, Fmp4Track.Video(video.width, video.height, sps, pps))
    }

    // Android takes the encoder away when something more important needs it, and drivers crash.
    // Neither has to end the recording: the picture holds its last frame while a new encoder
    // starts.
    internal fun videoFailed() {
        if (failed || released) return
        val input = input
        if (finishing || input == null || restarts >= MOST_RESTARTS) {
            return fail(SegmentWriterException.Reason.CANT_ENCODE)
        }
        restarts += 1
        videoEncoder.release()
        try {
            videoEncoder = encoder()
        } catch (_: Exception) {
            return fail(SegmentWriterException.Reason.CANT_ENCODE)
        }
        requestedMark = -1L
        applyPace()
        input.encodeTo(videoEncoder.inputSurface)
    }

    private fun applyPace() {
        val input = input ?: return
        val step = governor.step
        videoEncoder.setBitrate((video.bitrate * step.bitrate).toInt())
        input.pace(step.divisor)
    }

    private fun videoSample(data: ByteBuffer, timeUs: Long, sync: Boolean) {
        if (failed || released) return
        val writer = videoWriter ?: return fail(SegmentWriterException.Reason.CANT_ENCODE)
        when (videoTimeline.videoSample(timeUs, sync)) {
            VideoTimeline.Sample.DROP -> return
            VideoTimeline.Sample.REQUEST_SYNC -> {
                if (!finishing) videoEncoder.requestSyncFrame()
                return
            }
            VideoTimeline.Sample.KEEP -> Unit
        }
        val starting = videoTimeline.offsetUs == null
        val time = videoTimeline.ticks(timeUs)
        if (starting) onStart(timeUs)
        writer.append(data, time, sync)
        duration = videoTimeline.endUs / MICROS
        val input = input
        if (input != null && !finishing) {
            if (governor.encoded(CaptureClock.nowUs(), input.handingOverNs / 1_000)) applyPace()
        }
        val offset = videoTimeline.offsetUs
        while (offset != null && earlyAudio.isNotEmpty()) {
            val (pcm, start) = earlyAudio.removeFirst()
            if (!finishing) audio(pcm, start, offset)
        }
        if (finishing) return
        if (sync) lastSync = time
        val syncDue =
            if (sink.sharesOneFile) lastSync + VideoTimeline.ticks90k((interval * MICROS).toLong())
            else writer.nextMark
        if (!sync && time >= syncDue && requestedMark != syncDue) {
            requestedMark = syncDue
            videoEncoder.requestSyncFrame()
        }
        appendSilence(audioTimeline.silenceBehindVideo(videoTimeline.endUs))
    }

    private fun videoEnded() {
        if (failed || released || !finishing) return
        videoDone = true
        if (videoTimeline.offsetUs == null) return complete(0)
        endUs = videoTimeline.finish(stopUs)
        duration = endUs / MICROS
        videoWriter?.finish(VideoTimeline.ticks90k(endUs))
        if (failed) return
        val encoder = audioEncoder
        if (encoder == null || audioBroken) return complete(endUs)
        appendSilence(audioTimeline.silenceUntil(endUs))
        val cutoff = audioTimeline.end
        appendSilence(AudioEncoder.DELAY_FRAMES.toLong())
        if (audioBroken) return complete(endUs)
        try {
            encoder.finish(cutoff)
        } catch (_: IllegalStateException) {
            complete(endUs)
        }
    }

    private fun audioConfiguration(configuration: ByteArray) {
        if (audioWriter != null || failed || released) return
        val track =
            Fmp4Track.Audio(
                AudioEncoder.SAMPLE_RATE,
                AudioEncoder.CHANNELS,
                AudioEncoder.BITRATE,
                configuration,
            )
        audioWriter = open(SegmentTrack.AUDIO, track)
    }

    private fun audioPacket(data: ByteBuffer, time: Long) {
        if (failed || released || audioBroken) return
        audioWriter?.append(data, time, true)
        audioPacketsEnd = time + AudioEncoder.FRAMES_PER_PACKET
    }

    private fun audioEnded() {
        if (failed || released || audioBroken) return
        audioWriter?.finish(audioPacketsEnd)
        if (!failed) complete(endUs)
    }

    private fun audioFailed() {
        if (audioBroken) return
        audioBroken = true
        if (videoDone && !failed && !released) complete(endUs)
    }

    private fun appendPcm(pcm: ByteArray): Boolean {
        val encoder = audioEncoder ?: return false
        try {
            encoder.encode(pcm)
        } catch (_: IllegalStateException) {
            audioBroken = true
            return false
        }
        audioTimeline.advance((pcm.size / AudioEncoder.BYTES_PER_FRAME).toLong())
        return true
    }

    private fun appendSilence(frames: Long) {
        var remaining = frames
        while (remaining > 0 && !audioBroken && audioEncoder != null) {
            val chunk = minOf(remaining, AudioEncoder.SAMPLE_RATE.toLong()).toInt()
            if (!appendPcm(ByteArray(chunk * AudioEncoder.BYTES_PER_FRAME))) return
            remaining -= chunk
        }
    }

    private fun open(track: SegmentTrack, format: Fmp4Track): Fmp4Writer {
        // A segment is played on its own, so it has to start on a key frame. A struggling encoder
        // can take ten seconds to answer a request for one, and nothing would be on disk until it
        // did. One file is only ever played whole, so its fragments are written on time instead.
        val whole = sink.sharesOneFile
        val trackId = if (whole) track.ordinal + 1 else 1
        val length = if (whole) FRAGMENT_SECONDS else interval
        val writer =
            Fmp4Writer(format, Math.round(length * format.timescale), trackId, !whole) { fragment ->
                val seconds = fragment.duration.toDouble() / format.timescale
                files.write(
                    Segment(track, fragment.index, seconds, fragment.bytes.toLong()),
                    fragment::writeTo,
                    fragment::recycle,
                )
            }
        val initialization = writer.initialization()
        files.write(
            Segment(track, 0, 0.0, initialization.size.toLong()),
            { it.write(initialization) },
        )
        return writer
    }

    private fun fail(reason: SegmentWriterException.Reason) {
        if (failed || released) return
        if (reason != SegmentWriterException.Reason.WRITE_FAILED) keep()
        failure = reason
        files.flush {
            handler.post {
                val failure = SegmentWriterException(reason, files.seconds)
                onFailure(failure)
                drain.end(Result.failure(failure))
            }
        }
    }

    private fun complete(endUs: Long) {
        files.flush {
            handler.post { if (!failed) drain.end(Result.success(endUs / MICROS)) }
        }
    }

    private fun backlogUs(): Long {
        val nowUs = SystemClock.elapsedRealtimeNanos() / 1_000
        val recordedUs = nowUs - startedAt * 1_000
        val video = maxOf(0L, recordedUs - videoTimeline.pausedUsAt(nowUs) - videoTimeline.endUs)
        val audio =
            maxOf(0L, audioTimeline.end - audioPacketsEnd) * 1_000_000 / AudioEncoder.SAMPLE_RATE
        return video + audio
    }

    private fun keep() {
        if (!videoDone) videoWriter?.finish(VideoTimeline.ticks90k(videoTimeline.endUs))
        audioWriter?.finish(audioPacketsEnd)
    }

    private fun release() {
        if (released) return
        released = true
        scope.cancel()
        videoEncoder.release()
        audioEncoder?.release()
        files.close()
        thread.quitSafely()
        saving -= this
    }

    private companion object {
        const val MICROS = 1_000_000.0
        const val EARLY_AUDIO_BUFFERS = 64
        const val MOST_RESTARTS = 3
        const val FRAGMENT_SECONDS = 1.0

        // MediaCodec holds its Java object only weakly, so a writer whose owner has let go of it
        // while it waits for the end of stream would be finalised with its codecs and never
        // complete.
        val saving: MutableSet<SegmentWriter> = ConcurrentHashMap.newKeySet()
    }
}

internal class VideoTimeline(fps: Int) {
    enum class Sample {
        KEEP,
        DROP,
        REQUEST_SYNC,
    }

    private val frameUs = 1_000_000L / maxOf(1, fps)
    private var lastTicks = -1L

    var offsetUs: Long? = null
        private set

    var endUs = 0L
        private set

    var pausedUs = 0L
        private set

    private var pausedAtUs: Long? = null

    private var resumedAtUs = Long.MIN_VALUE
    private var dependentSample = Sample.KEEP

    fun pause(timeUs: Long) {
        pausedAtUs = timeUs
        val offset = offsetUs ?: return
        endUs = maxOf(timeUs - offset - pausedUs, micros90k(lastTicks + 1))
    }

    fun resume(timeUs: Long) {
        val pausedAt = pausedAtUs ?: return
        pausedAtUs = null
        resumedAtUs = timeUs
        dependentSample = Sample.REQUEST_SYNC
        if (offsetUs != null) pausedUs += timeUs - pausedAt
    }

    fun pausedUsAt(nowUs: Long): Long {
        val pausedAt = pausedAtUs ?: return pausedUs
        return pausedUs + if (offsetUs == null) 0L else nowUs - pausedAt
    }

    fun takes(timeUs: Long): Boolean =
        timeUs >= resumedAtUs && pausedAtUs.let { it == null || timeUs < it }

    fun videoSample(timeUs: Long, sync: Boolean): Sample {
        if (!takes(timeUs)) return Sample.DROP
        if (sync) dependentSample = Sample.KEEP
        if (dependentSample == Sample.REQUEST_SYNC) {
            dependentSample = Sample.DROP
            if (pausedAtUs == null) return Sample.REQUEST_SYNC
        }
        return dependentSample
    }

    fun ticks(timeUs: Long): Long {
        val offset = offsetUs ?: timeUs.also { offsetUs = it }
        val shifted = timeUs - offset - pausedUs
        val ticks = maxOf(ticks90k(shifted), lastTicks + 1)
        lastTicks = ticks
        val pausedAt = pausedAtUs
        endUs =
            if (pausedAt == null) {
                maxOf(endUs, shifted + frameUs)
            } else {
                maxOf(endUs, pausedAt - offset - pausedUs, micros90k(ticks + 1))
            }
        return ticks
    }

    fun finish(stopUs: Long?): Long {
        val offset = offsetUs ?: return 0
        if (stopUs != null) {
            val held = stopUs - offset - pausedUs - endUs
            if (held > frameUs && held < MAX_HOLD_US) endUs = stopUs - offset - pausedUs
        }
        return endUs
    }

    companion object {
        private const val MAX_HOLD_US = 5_000_000L

        fun ticks90k(timeUs: Long): Long = Math.floorDiv(timeUs * 9 + 50, 100L)

        private fun micros90k(ticks: Long): Long = Math.floorDiv(ticks * 100, 9L)
    }
}
