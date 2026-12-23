package so.cap.mobile.features.studio

import android.content.Context
import android.os.Handler
import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.Renderer
import androidx.media3.exoplayer.mediacodec.MediaCodecAdapter
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.video.MediaCodecVideoRenderer
import androidx.media3.exoplayer.video.VideoRendererEventListener
import kotlin.math.abs
import so.cap.kit.HiddenArea
import so.cap.kit.Hiding

/**
 * Renderers for one player whose picture has its private areas covered. A player times the frames
 * it hands to effects from wherever it last started, which says nothing about the recording, so the
 * video renderer here notes which recorded moment each frame came from.
 */
@OptIn(UnstableApi::class)
internal class HidePreview(context: Context) : DefaultRenderersFactory(context) {
    private val shown = LongArray(REMEMBERED)
    private val recorded = LongArray(REMEMBERED)
    private var next = 0
    private var count = 0

    @Volatile var areas: List<HiddenArea> = emptyList()

    val effect = HideEffect { shownUs ->
        val time = recordedAt(shownUs)?.let { it / 1_000_000.0 }
        // An unknown frame gets every place an area is ever in, rather than none.
        Hiding.covers(
            areas,
            time ?: Double.NEGATIVE_INFINITY,
            time ?: Double.POSITIVE_INFINITY,
        )
    }

    @Synchronized
    private fun remember(shownUs: Long, recordedUs: Long) {
        shown[next] = shownUs
        recorded[next] = recordedUs
        next = (next + 1) % REMEMBERED
        if (count < REMEMBERED) count++
    }

    @Synchronized
    private fun recordedAt(shownUs: Long): Long? {
        for (back in 1..count) {
            val index = (next - back + REMEMBERED) % REMEMBERED
            if (abs(shown[index] - shownUs) <= ROUNDING_MICROS) return recorded[index]
        }
        return null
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
        val builder =
            MediaCodecVideoRenderer.Builder(context)
                .setCodecAdapterFactory(codecAdapterFactory)
                .setMediaCodecSelector(mediaCodecSelector)
                .setAllowedJoiningTimeMs(allowedVideoJoiningTimeMs)
                .setEnableDecoderFallback(enableDecoderFallback)
                .setEventHandler(eventHandler)
                .setEventListener(eventListener)
                .setMaxDroppedFramesToNotify(MAX_DROPPED_VIDEO_FRAME_COUNT_TO_NOTIFY)
        out += TimedVideoRenderer(builder)
    }

    private inner class TimedVideoRenderer(builder: Builder) : MediaCodecVideoRenderer(builder) {
        override fun renderOutputBufferV21(
            codec: MediaCodecAdapter,
            index: Int,
            presentationTimeUs: Long,
            releaseTimeNs: Long,
        ) {
            remember(releaseTimeNs / 1000, presentationTimeUs)
            super.renderOutputBufferV21(codec, index, presentationTimeUs, releaseTimeNs)
        }
    }

    private companion object {
        const val REMEMBERED = 64
        const val ROUNDING_MICROS = 2L
    }
}
