package so.cap.mobile.features.studio

import android.content.Context
import android.media.metrics.LogSessionId
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.Clock
import androidx.media3.common.util.ExperimentalApi
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.exoplayer.source.FilteringMediaSource
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.MergingMediaSource
import androidx.media3.transformer.AssetLoader
import androidx.media3.transformer.Codec
import androidx.media3.transformer.DefaultAssetLoaderFactory
import androidx.media3.transformer.ExoPlayerAssetLoader
import androidx.media3.transformer.ExportException
import androidx.media3.transformer.SampleConsumer
import java.io.File
import kotlin.math.roundToLong
import so.cap.kit.EditRange

private const val RATE = 48_000L
private const val AAC_FRAMES = 1024L
private const val US = 1_000_000L
private const val CONTEXT_US = (2 * AAC_FRAMES * US + RATE - 1) / RATE

internal fun studioAudioFrames(
    clips: List<EditRange>,
    duration: Double,
    composited: Boolean,
): Long? {
    val single = clips.singleOrNull()
    if (single != null) {
        val start = (single.start * 1000).roundToLong()
        val end = (single.end * 1000).roundToLong()
        if (start == 0L && (single.end == duration || (!composited && end * 48 % AAC_FRAMES == 0L)))
            return null
    }
    return clips
        .sumOf { ((it.end * 1000).roundToLong() - (it.start * 1000).roundToLong()) * 48 }
        .takeIf { it > 0 }
}

internal class StudioNaturalEnd
private constructor(
    val sourceEnd: Long,
    val packetEnd: Long,
    val timelineEnd: Long,
) {
    companion object {
        fun of(end: Double, duration: Double): StudioNaturalEnd? {
            if (end != duration || !duration.isFinite() || duration <= 0) return null
            val sourceEnd = (duration * RATE).roundToLong()
            val packetEnd = (sourceEnd + AAC_FRAMES - 1) / AAC_FRAMES * AAC_FRAMES
            val timelineEnd = (duration * 1000).roundToLong() * 48
            if (packetEnd >= timelineEnd || timelineEnd - sourceEnd !in 1L..RATE / 2000) return null
            return StudioNaturalEnd(sourceEnd, packetEnd, timelineEnd)
        }
    }
}

@OptIn(UnstableApi::class)
internal fun Format.isStudioAac(): Boolean {
    val config = initializationData.firstOrNull() ?: return false
    return sampleMimeType == MimeTypes.AUDIO_AAC &&
        sampleRate == 48000 &&
        channelCount == 1 &&
        config.size >= 2 &&
        config[0].toInt() == 0x11 &&
        (config[1].toInt() and 0xfc) == 0x88
}

@OptIn(UnstableApi::class, ExperimentalApi::class)
internal fun studioAssetLoaders(
    context: Context,
    decoders: Codec.DecoderFactory,
    screen: File,
    audioEnd: StudioAudioEnd?,
): AssetLoader.Factory {
    val stock = DefaultAssetLoaderFactory(context, decoders, Clock.DEFAULT, null)
    if (audioEnd == null) return stock
    val screenUri = screen.toURI().toString()
    val whole = WholePackets(decoders)
    val cut = DefaultAssetLoaderFactory(context, whole, Clock.DEFAULT, null)
    return AssetLoader.Factory { item, looper, listener, settings ->
        val media = item.mediaItem
        val clip = media.clippingConfiguration
        if (
            item.removeAudio ||
                media.localConfiguration?.uri?.toString() != screenUri ||
                clip.endPositionUs == C.TIME_END_OF_SOURCE
        ) {
            return@Factory stock.createAssetLoader(item, looper, listener, settings)
        }
        val fromUs = (clip.startPositionUs - CONTEXT_US).coerceAtLeast(0)
        val loader =
            if (fromUs == clip.startPositionUs) cut
            else {
                val files = DefaultMediaSourceFactory(context).setEnableClippingInMediaPeriod(true)
                val sources =
                    object : MediaSource.Factory by files {
                        override fun createMediaSource(mediaItem: MediaItem): MediaSource {
                            val audio =
                                mediaItem
                                    .buildUpon()
                                    .setClippingConfiguration(
                                        clip.buildUpon().setStartPositionUs(fromUs).build()
                                    )
                                    .build()
                            return MergingMediaSource(
                                true,
                                false,
                                FilteringMediaSource(
                                    files.createMediaSource(mediaItem),
                                    C.TRACK_TYPE_VIDEO,
                                ),
                                FilteringMediaSource(
                                    files.createMediaSource(audio),
                                    C.TRACK_TYPE_AUDIO,
                                ),
                            )
                        }
                    }
                ExoPlayerAssetLoader.Factory(context, whole, Clock.DEFAULT, sources)
            }
        val bounds =
            object : AssetLoader.Listener by listener {
                override fun onTrackAdded(inputFormat: Format, supportedOutputTypes: Int): Boolean {
                    if (!MimeTypes.isAudio(inputFormat.sampleMimeType))
                        return listener.onTrackAdded(inputFormat, supportedOutputTypes)
                    requireAudio(inputFormat.isStudioAac(), "Unsupported Studio audio track")
                    audioEnd.hasSource = true
                    requireAudio(
                        listener.onTrackAdded(inputFormat, supportedOutputTypes),
                        "Expected a decoded audio track",
                    )
                    return true
                }

                override fun onOutputFormat(format: Format): SampleConsumer? {
                    val consumer = listener.onOutputFormat(format) ?: return null
                    if (!MimeTypes.isAudio(format.sampleMimeType)) return consumer
                    requireAudio(
                        format.sampleMimeType == MimeTypes.AUDIO_RAW &&
                            format.sampleRate.toLong() == RATE &&
                            format.channelCount == 1 &&
                            format.pcmEncoding == C.ENCODING_PCM_16BIT,
                        "Unexpected decoded Studio audio format",
                    )
                    return StudioPcmWindow(
                        consumer,
                        fromUs,
                        clip.startPositionUs,
                        clip.endPositionUs,
                        media.localConfiguration?.tag as? StudioNaturalEnd,
                    )
                }
            }
        loader.createAssetLoader(item, looper, bounds, settings)
    }
}

/**
 * MediaCodec swallows a file's encoder delay from whatever it decodes first, even after a seek, and
 * hands back an empty buffer. The window counts whole packets, so it does the cutting itself.
 */
@OptIn(UnstableApi::class)
private class WholePackets(private val decoders: Codec.DecoderFactory) :
    Codec.DecoderFactory by decoders {
    override fun createForAudioDecoding(format: Format, logSessionId: LogSessionId?): Codec =
        decoders.createForAudioDecoding(
            format.buildUpon().setEncoderDelay(0).setEncoderPadding(0).build(),
            logSessionId,
        )
}

@OptIn(UnstableApi::class)
internal class StudioPcmWindow(
    private val output: SampleConsumer,
    private val fromUs: Long,
    startUs: Long,
    endUs: Long,
    natural: StudioNaturalEnd? = null,
) : SampleConsumer {
    private val first = frames(startUs)
    private val end = frames(endUs)
    private val tail = natural?.takeIf { it.timelineEnd == end }
    private val sourceEnd = tail?.sourceEnd ?: end
    private var next = first
    private var decodedEnd: Long? = null
    private var pending = false

    override fun getInputBuffer() = output.inputBuffer

    override fun queueInputBuffer(): Boolean {
        val input = getInputBuffer() ?: return false
        if (!pending) {
            if (input.isEndOfStream) {
                requireAudio(next == end, "Audio ended inside the requested edit")
            } else {
                val data = checkNotNull(input.data)
                requireAudio(data.hasRemaining() && data.remaining() % 2 == 0, "Invalid PCM buffer")
                val lo = frames(fromUs + input.timeUs)
                val hi = lo + data.remaining() / 2
                val previous = decodedEnd
                if (previous == null)
                    requireAudio(
                        lo <= (first / AAC_FRAMES - 1).coerceAtLeast(0) * AAC_FRAMES,
                        "Missing AAC history",
                    )
                else requireAudio(lo == previous, "Discontinuous decoded audio")
                decodedEnd = hi
                val padding =
                    if (tail != null && hi >= tail.packetEnd) (end - sourceEnd).toInt() else 0
                if (hi <= first || next == end || (lo >= sourceEnd && padding == 0)) {
                    input.clear()
                    return true
                }
                requireAudio(minOf(maxOf(lo, first), sourceEnd) == next, "Missing requested audio")
                val stop = minOf(hi, sourceEnd)
                val offset = data.position() + (next - lo).coerceAtLeast(0).toInt() * 2
                data.position(offset + (stop - next).toInt() * 2)
                if (padding > 0) {
                    input.ensureSpaceForWrite(padding * 2)
                    val extended = checkNotNull(input.data)
                    extended.limit(extended.capacity())
                    repeat(padding) { extended.putShort(0) }
                }
                val selected = checkNotNull(input.data)
                selected.limit(selected.position())
                selected.position(offset)
                input.timeUs = (next - first) * US / RATE
                next = stop + padding
            }
            pending = true
        }
        if (!output.queueInputBuffer()) return false
        pending = false
        return true
    }

    private fun frames(us: Long) = (us * RATE + US / 2) / US
}

@OptIn(UnstableApi::class)
private fun requireAudio(condition: Boolean, reason: String) {
    if (!condition)
        throw ExportException.createForAssetLoader(
            IllegalStateException(reason),
            ExportException.ERROR_CODE_AUDIO_PROCESSING_FAILED,
        )
}
