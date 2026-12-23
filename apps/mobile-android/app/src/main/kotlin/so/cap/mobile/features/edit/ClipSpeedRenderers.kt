package so.cap.mobile.features.edit

import android.content.Context
import android.os.Handler
import androidx.annotation.OptIn
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackParameters
import androidx.media3.common.Timeline
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.Renderer
import androidx.media3.exoplayer.audio.AudioRendererEventListener
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.ForwardingAudioSink
import androidx.media3.exoplayer.audio.MediaCodecAudioRenderer
import androidx.media3.exoplayer.mediacodec.MediaCodecAdapter
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.video.MediaCodecVideoRenderer
import androidx.media3.exoplayer.video.VideoRendererEventListener
import java.nio.ByteBuffer
import java.util.TreeMap

internal fun MediaItem.Builder.setClipSpeed(speed: Double): MediaItem.Builder =
    setTag(speed.toFloat())

internal val MediaItem.clipSpeed: Float
    get() = localConfiguration?.tag as? Float ?: 1f

/**
 * Plays each media item at the speed it was given with [setClipSpeed]. The audio sink holds a few
 * hundred milliseconds of sound, so changing the player's speed when the next clip appears would be
 * late by that much. The sink here changes it on the first samples of the clip instead.
 *
 * The video decoder starts once the surface it draws on is there. Left to itself it starts on a
 * stand-in and moves over later, and a decoder that had already filled its buffers by then stayed
 * black for the whole playback.
 */
@OptIn(UnstableApi::class)
internal open class ClipSpeedRenderers(context: Context) : DefaultRenderersFactory(context) {
    override fun buildAudioRenderers(
        context: Context,
        extensionRendererMode: Int,
        mediaCodecSelector: MediaCodecSelector,
        enableDecoderFallback: Boolean,
        audioSink: AudioSink,
        eventHandler: Handler,
        eventListener: AudioRendererEventListener,
        out: ArrayList<Renderer>,
    ) {
        out +=
            ClipSpeedAudioRenderer(
                context,
                codecAdapterFactory,
                mediaCodecSelector,
                enableDecoderFallback,
                eventHandler,
                eventListener,
                ClipSpeedSink(audioSink),
            )
    }

    override fun buildVideoRenderers(
        context: Context,
        extensionRendererMode: Int,
        mediaCodecSelector: MediaCodecSelector,
        enableDecoderFallback: Boolean,
        eventHandler: Handler,
        eventListener: VideoRendererEventListener,
        allowedVideoJoiningTimeMs: Long,
        out: ArrayList<Renderer>,
    ) {
        out +=
            videoRenderer(
                MediaCodecVideoRenderer.Builder(context)
                    .setCodecAdapterFactory(codecAdapterFactory)
                    .setMediaCodecSelector(mediaCodecSelector)
                    .setAllowedJoiningTimeMs(allowedVideoJoiningTimeMs)
                    .setEnableDecoderFallback(enableDecoderFallback)
                    .setEventHandler(eventHandler)
                    .setEventListener(eventListener)
                    .setMaxDroppedFramesToNotify(MAX_DROPPED_VIDEO_FRAME_COUNT_TO_NOTIFY)
            )
    }

    protected open fun videoRenderer(builder: MediaCodecVideoRenderer.Builder): Renderer =
        OwnSurfaceVideoRenderer(builder)
}

@OptIn(UnstableApi::class)
internal open class OwnSurfaceVideoRenderer(builder: Builder) : MediaCodecVideoRenderer(builder) {
    override fun codecNeedsSetOutputSurfaceWorkaround(name: String): Boolean = true
}

@OptIn(UnstableApi::class)
private class ClipSpeedAudioRenderer(
    context: Context,
    codecs: MediaCodecAdapter.Factory,
    selector: MediaCodecSelector,
    decoderFallback: Boolean,
    handler: Handler,
    listener: AudioRendererEventListener,
    private val sink: ClipSpeedSink,
) : MediaCodecAudioRenderer(context, codecs, selector, decoderFallback, handler, listener, sink) {
    private val period = Timeline.Period()
    private val window = Timeline.Window()

    override fun onEnabled(joining: Boolean, mayRenderStartOfStream: Boolean) {
        sink.speeds.clear()
        super.onEnabled(joining, mayRenderStartOfStream)
    }

    override fun onStreamChanged(
        formats: Array<out Format>,
        startPositionUs: Long,
        offsetUs: Long,
        mediaPeriodId: MediaSource.MediaPeriodId,
    ) {
        val index = timeline.getPeriodByUid(mediaPeriodId.periodUid, period).windowIndex
        sink.speeds[startPositionUs] = timeline.getWindow(index, window).mediaItem.clipSpeed
        super.onStreamChanged(formats, startPositionUs, offsetUs, mediaPeriodId)
    }

    override fun onPositionReset(
        positionUs: Long,
        joining: Boolean,
        sampleStreamIsResetToKeyFrame: Boolean,
    ) {
        sink.speeds.headMap(sink.speeds.lastKey()).clear()
        super.onPositionReset(positionUs, joining, sampleStreamIsResetToKeyFrame)
    }
}

@OptIn(UnstableApi::class)
private class ClipSpeedSink(sink: AudioSink) : ForwardingAudioSink(sink) {
    /** The speed of each clip by the renderer time it starts at. */
    val speeds = TreeMap<Long, Float>()

    private var positionUs = 0L

    private fun speedAt(timeUs: Long): Float =
        (speeds.floorEntry(timeUs) ?: speeds.firstEntry())?.value ?: 1f

    override fun setPlaybackParameters(playbackParameters: PlaybackParameters) = Unit

    /** The speed being heard, which is behind the speed of the samples being written. */
    override fun getPlaybackParameters(): PlaybackParameters =
        PlaybackParameters(speedAt(positionUs))

    override fun getCurrentPositionUs(sourceEnded: Boolean): Long =
        super.getCurrentPositionUs(sourceEnded).also {
            if (it != AudioSink.CURRENT_POSITION_NOT_SET) positionUs = it
        }

    override fun handleBuffer(
        buffer: ByteBuffer,
        presentationTimeUs: Long,
        encodedAccessUnitCount: Int,
    ): Boolean {
        val speed = speedAt(presentationTimeUs)
        if (super.getPlaybackParameters().speed != speed)
            super.setPlaybackParameters(PlaybackParameters(speed))
        return super.handleBuffer(buffer, presentationTimeUs, encodedAccessUnitCount)
    }

    override fun flush() {
        positionUs = speeds.lastEntry()?.key ?: 0
        super.flush()
    }
}
