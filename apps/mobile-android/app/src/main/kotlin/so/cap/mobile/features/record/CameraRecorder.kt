package so.cap.mobile.features.record

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.view.Surface
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploads
import so.cap.media.CameraCapture
import so.cap.media.CaptureClock
import so.cap.media.GlFrameRenderer
import so.cap.media.MicrophoneCapture
import so.cap.media.SegmentTrack
import so.cap.media.SegmentWriter
import so.cap.media.SegmentWriterException
import so.cap.media.VideoFormat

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
    private var microphone: MicrophoneCapture? = null
    @Volatile private var microphoneOn = false
    private var paused = false
    private var pending = 0
    private var released = false

    fun execute(command: RecorderCommand) {
        when (command) {
            is RecorderCommand.Open ->
                capture()?.open(command.facing) ?: model.cameraFailed(UNAVAILABLE)
            RecorderCommand.Flip -> camera?.flip()
            RecorderCommand.Close -> camera?.close()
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
            is CameraCapture.Event.Running -> model.cameraRunning(event.facing)
            CameraCapture.Event.Interrupted -> model.cameraInterrupted()
            is CameraCapture.Event.Failed -> model.cameraFailed(event.message)
        }
    }

    private fun start(job: RecordingJob, microphoneEnabled: Boolean) {
        val renderer = renderer ?: return model.recordingCouldNotStart(UNAVAILABLE)
        val writer =
            try {
                SegmentWriter(
                    recordings.directory(job.id),
                    VideoFormat(
                        job.format.width,
                        job.format.height,
                        job.format.fps,
                        VideoFormat.CAMERA_BITRATE,
                    ),
                    audio = job.hasAudio,
                    onSegment = { segment ->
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
                        main.post { model.recordingFailed(failure.reason.message) }
                    },
                )
            } catch (failure: SegmentWriterException) {
                model.recordingCouldNotStart(failure.reason.message)
                return
            }
        this.writer = writer
        renderer.startEncoding(writer.inputSurface, job.format.width, job.format.height) {
            main.post { model.recordingFailed(SegmentWriterException.Reason.CANT_ENCODE.message) }
        }
        microphoneOn = microphoneEnabled && job.hasAudio
        paused = false
        if (job.hasAudio) {
            microphone =
                MicrophoneCapture { pcm, timeUs ->
                    if (!microphoneOn) pcm.fill(0)
                    writer.appendAudio(pcm, timeUs)
                }
                    .takeIf { it.start() }
            if (microphone == null) {
                microphoneOn = false
                model.microphoneStartFailed(job.id)
            }
        }
    }

    private fun setPaused(paused: Boolean) {
        if (this.paused == paused) return
        val writer = writer ?: return
        val nowUs = CaptureClock.nowUs()
        if (paused) writer.pause(nowUs) else writer.resume(nowUs)
        this.paused = paused
    }

    private fun setMicrophone(enabled: Boolean) {
        microphoneOn = enabled && microphone != null
    }

    private fun stop() {
        val writer = writer ?: return
        val renderer = renderer ?: return
        this.writer = null
        microphone?.stop()
        microphone = null
        pending++
        renderer.stopEncoding {
            writer.finish(CaptureClock.nowUs()) { result ->
                main.post {
                    pending--
                    model.recordingFinished(result)
                    settle()
                }
            }
        }
    }

    private fun cancel() {
        val writer = writer ?: return
        val renderer = renderer ?: return
        this.writer = null
        microphone?.stop()
        microphone = null
        pending++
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
    }

    private companion object {
        const val UNAVAILABLE = "This device's camera isn't available."
    }
}
