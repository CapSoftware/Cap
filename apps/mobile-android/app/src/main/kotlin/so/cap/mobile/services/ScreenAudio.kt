package so.cap.mobile.services

import android.content.Context
import android.media.projection.MediaProjection
import android.widget.Toast
import so.cap.media.MicrophoneCapture
import so.cap.media.ScreenCapture
import so.cap.media.SegmentWriter

internal class ScreenAudio
private constructor(
    val microphone: ScreenMicrophoneControl?,
    private val stopInput: () -> Unit,
) {
    fun stop() = stopInput()

    companion object {
        fun start(
            microphone: Boolean,
            granted: Boolean,
            open: (ScreenMicrophoneControl) -> (() -> Unit)?,
            warn: (String) -> Unit,
        ): ScreenAudio? {
            if (!granted) return null
            val control = ScreenMicrophoneControl(microphone)
            val stop =
                try {
                    open(control)
                } catch (_: SecurityException) {
                    null
                } catch (_: IllegalStateException) {
                    null
                }
            if (stop == null) {
                warn(
                    if (microphone) "Microphone unavailable. Recording video without sound."
                    else "App audio unavailable. Recording video without sound."
                )
                return null
            }
            return ScreenAudio(control.takeIf { microphone }, stop)
        }
    }
}

internal suspend fun Context.startScreenAudio(
    projection: MediaProjection,
    writer: SegmentWriter,
    microphone: Boolean,
    granted: Boolean,
    feed: LiveRecordingFeed,
): ScreenAudio? {
    var warning: String? = null
    val audio =
        opening({ it.audio?.stop() }) {
                Opened(
                    ScreenAudio.start(
                        microphone,
                        granted,
                        open = { control ->
                            val sink: (ByteArray, Long) -> Unit = { pcm, timeUs ->
                                control.process(pcm)
                                if (control.microphoneSource) feed.heard(pcm)
                                writer.appendAudio(pcm, timeUs)
                            }
                            val input =
                                if (control.microphoneSource)
                                    MicrophoneCapture(sink, feed::signalled)
                                else ScreenCapture.appAudio(projection, sink)
                            if (input.start()) input::stop else null
                        },
                        warn = { warning = it },
                    )
                )
            }
            .audio
    warning?.let { Toast.makeText(this, it, Toast.LENGTH_LONG).show() }
    when {
        audio?.microphone != null -> feed.microphone(on = true)
        audio != null -> feed.live.appSound = true
        microphone -> feed.live.microphone = MicrophoneStatus.UNAVAILABLE
    }
    return audio
}

private class Opened(val audio: ScreenAudio?)
