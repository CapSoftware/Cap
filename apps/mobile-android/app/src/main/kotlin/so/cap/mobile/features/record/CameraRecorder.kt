package so.cap.mobile.features.record

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.view.Surface
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingCut
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploads
import so.cap.media.CameraCapture
import so.cap.media.CaptureClock
import so.cap.media.CaptureHeat
import so.cap.media.GlFrameRenderer
import so.cap.media.MicrophoneCapture
import so.cap.media.SegmentFolder
import so.cap.media.SegmentTrack
import so.cap.media.SegmentWriter
import so.cap.media.SegmentWriterException
import so.cap.media.VideoFormat
import so.cap.mobile.services.LiveRecordingFeed
import so.cap.mobile.services.LiveRecordings
import so.cap.mobile.services.MicrophoneStatus
import so.cap.mobile.services.RecordingBlocker
import so.cap.mobile.services.RecordingKind
import so.cap.mobile.services.RecordingReadiness
import so.cap.mobile.services.RecordingStage
import so.cap.mobile.services.ScreenRecordingStop
import so.cap.mobile.services.ScreenRecordingStops
import so.cap.mobile.services.end
import so.cap.mobile.services.explained

class CameraRecorder(
    private val context: Context,
    private val model: RecordModel,
    private val recordings: RecordingUploads,
) {
    private val main = Handler(Looper.getMainLooper())
    private var renderer: GlFrameRenderer? = null
    private var camera: CameraCapture? = null
    private var viewfinder: Surface? = null
    private var rotation = 0
    private var writer: SegmentWriter? = null
    private var heat: CaptureHeat? = null
    private var microphone: MicrophoneCapture? = null
    @Volatile private var microphoneOn = false
    private var paused = false
    private var pending = 0
    private var released = false
    private val scope = MainScope()
    private var feed: LiveRecordingFeed? = null
    private var failure: SegmentWriterException.Reason? = null

    fun execute(command: RecorderCommand) {
        when (command) {
            is RecorderCommand.Open ->
                capture()?.open(command.facing) ?: model.cameraFailed(UNAVAILABLE)
            RecorderCommand.Flip -> camera?.flip()
            RecorderCommand.Close -> camera?.close()
            is RecorderCommand.Zoom -> camera?.zoom(command.ratio)
            is RecorderCommand.Focus ->
                camera?.focus(command.x, command.y, rotation, command.width, command.height)
            is RecorderCommand.Rotate -> {
                rotation = command.degrees
                renderer?.setDisplayRotation(command.degrees)
            }
            is RecorderCommand.Start -> start(command.job, command.microphoneOn)
            RecorderCommand.Stop -> stop()
            is RecorderCommand.SetPaused -> setPaused(command.paused)
            is RecorderCommand.SetMicrophone -> setMicrophone(command.enabled)
            RecorderCommand.Cancel -> cancel()
        }
    }

    fun setViewfinder(surface: Surface?) {
        viewfinder = surface
        renderer?.setViewfinder(surface)
    }

    fun release() {
        released = true
        if (model.phase == RecordPhase.Finishing) stop() else cancel()
        camera?.close()
        camera = null
        settle()
    }

    private fun capture(): CameraCapture? {
        camera?.let {
            return it
        }
        if (released) return null
        val renderer =
            try {
                GlFrameRenderer()
            } catch (_: IllegalStateException) {
                return null
            }
        renderer.setDisplayRotation(rotation)
        renderer.setViewfinder(viewfinder)
        this.renderer = renderer
        val short = model.recordingQuality
        val long = short * 16 / 9
        return CameraCapture(
                context,
                renderer,
                targetWidth = long,
                targetHeight = short,
                targetFrameRate = model.recordingFramesPerSecond,
            ) { event ->
                main.post { handle(event) }
            }
            .also { camera = it }
    }

    private fun handle(event: CameraCapture.Event) {
        when (event) {
            is CameraCapture.Event.Running -> model.cameraRunning(event.facing, event.zoom)
            CameraCapture.Event.Interrupted -> model.cameraInterrupted()
            is CameraCapture.Event.Failed -> model.cameraFailed(event.message)
        }
    }

    private fun start(job: RecordingJob, microphoneEnabled: Boolean) {
        val renderer = renderer ?: return model.recordingCouldNotStart(UNAVAILABLE)
        val live = LiveRecordings.begin(RecordingKind.CAMERA)
        val feed =
            LiveRecordingFeed(
                live,
                recordings.directory(job.id),
                RecordingReadiness.forecast(RecordingKind.CAMERA),
                scope,
                onNoSpace = model::stop,
            )
        failure = null
        RecordingReadiness.obstacle(context, RecordingKind.CAMERA)?.let {
            LiveRecordings.refuse(live, it)
            return model.recordingCouldNotStart(context.getString(it.message))
        }
        val writer =
            try {
                SegmentWriter(
                    SegmentFolder(recordings.directory(job.id)),
                    VideoFormat(
                        job.format.width,
                        job.format.height,
                        job.format.fps,
                        VideoFormat.cameraBitrate(job.format.fps),
                    ),
                    audio = job.hasAudio,
                    onSegment = { segment ->
                        feed.recorded(segment)
                        recordings.add(
                            RecordedSegment(
                                when (segment.track) {
                                    SegmentTrack.VIDEO -> RecordingTrack.VIDEO
                                    SegmentTrack.AUDIO -> RecordingTrack.AUDIO
                                },
                                segment.index,
                                segment.duration,
                                segment.bytes,
                            ),
                            job.id,
                        )
                    },
                    onFailure = { failure ->
                        main.post {
                            this.failure = failure.reason
                            model.recordingFailed(failure.reason.message)
                        }
                    },
                    onStart = live::started,
                )
            } catch (failure: SegmentWriterException) {
                LiveRecordings.refuse(live, RecordingBlocker.NO_ENCODER)
                model.recordingCouldNotStart(failure.reason.message)
                return
            }
        this.writer = writer
        this.feed = feed
        live.stage = RecordingStage.RECORDING
        feed.watchSpace()
        feed.followUpload(recordings, job.id)
        renderer.encodeInto(writer, job.format.width, job.format.height, held = false)
        heat = CaptureHeat(context, writer)
        microphoneOn = microphoneEnabled && job.hasAudio
        paused = false
        if (job.hasAudio) {
            microphone =
                MicrophoneCapture(
                        { pcm, timeUs ->
                            if (!microphoneOn) pcm.fill(0)
                            feed.heard(pcm)
                            writer.appendAudio(pcm, timeUs)
                        },
                        feed::signalled,
                    )
                    .takeIf { it.start() }
            if (microphone == null) {
                microphoneOn = false
                live.microphone = MicrophoneStatus.UNAVAILABLE
                model.microphoneStartFailed(job.id)
            } else {
                feed.microphone(microphoneOn)
            }
        }
    }

    private fun setPaused(paused: Boolean) {
        if (this.paused == paused) return
        val writer = writer ?: return
        val nowUs = CaptureClock.nowUs()
        if (paused) writer.pause(nowUs) else writer.resume(nowUs)
        feed?.live?.let { if (paused) it.paused(nowUs) else it.resumed(nowUs) }
        this.paused = paused
    }

    private fun setMicrophone(enabled: Boolean) {
        microphoneOn = enabled && microphone != null
        if (microphone != null) feed?.microphone(microphoneOn)
    }

    private fun stop() {
        val writer = writer ?: return
        val renderer = renderer ?: return
        this.writer = null
        heat?.stop()
        heat = null
        microphone?.stop()
        microphone = null
        pending++
        val feed = feed
        feed?.live?.stage = RecordingStage.SAVING
        feed?.saving()
        renderer.stopEncoding {
            writer.finish(CaptureClock.nowUs()) { result ->
                main.post {
                    pending--
                    model.recordingFinished(result, feed?.let { end(it, result) })
                    settle()
                }
            }
        }
    }

    private fun cancel() {
        val writer = writer ?: return
        val renderer = renderer ?: return
        this.writer = null
        heat?.stop()
        heat = null
        microphone?.stop()
        microphone = null
        pending++
        feed?.let {
            it.stop()
            LiveRecordings.drop(it.live)
        }
        renderer.stopEncoding {
            writer.cancel()
            main.post {
                pending--
                settle()
            }
        }
    }

    private fun settle() {
        if (!released || pending > 0) return
        renderer?.release()
        renderer = null
        scope.cancel()
    }

    private fun end(feed: LiveRecordingFeed, result: Result<Double>): RecordingCut? {
        feed.stop()
        val stop =
            when {
                failure != null -> ScreenRecordingStop.FAILED
                feed.live.space?.seconds == 0L -> ScreenRecordingStop.NO_SPACE
                else -> ScreenRecordingStop.APP
            }
        val kept = result.getOrDefault(0.0) >= ScreenRecordingStops.MINIMUM_SECONDS
        val end =
            stop.end(failure).explained {
                RecordingReadiness.spaceLeft(context, RecordingKind.CAMERA)
            }
        LiveRecordings.end(feed.live, end, kept || failure != null)
        return end.cut
    }

    private companion object {
        const val UNAVAILABLE = "This device's camera isn't available."
    }
}
