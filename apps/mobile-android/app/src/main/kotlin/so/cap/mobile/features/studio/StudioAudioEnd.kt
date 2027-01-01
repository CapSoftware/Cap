package so.cap.mobile.features.studio

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.decoder.DecoderInputBuffer
import androidx.media3.muxer.BufferInfo
import androidx.media3.muxer.Muxer
import androidx.media3.transformer.Codec
import androidx.media3.transformer.EncoderUtil
import androidx.media3.transformer.ExportException
import java.nio.ByteBuffer

private const val MODULE = "com.google.android.media.swcodec"
private const val ENCODER = "c2.android.aac.encoder"
private const val BIT_RATE = 131072
private const val FRAME = 1024

internal fun matchesLegacyModule(name: String?, version: Long, apex: Boolean) =
    apex && name == MODULE && version == 350820300L

internal fun hasLegacyModule(context: Context): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return false
    return try {
        val info =
            context.packageManager.getPackageInfo(
                MODULE,
                PackageManager.PackageInfoFlags.of(PackageManager.MATCH_APEX.toLong()),
            )
        matchesLegacyModule(info.packageName, info.longVersionCode, info.isApex)
    } catch (_: PackageManager.NameNotFoundException) {
        false
    } catch (_: SecurityException) {
        false
    }
}

internal data class LegacyAacTail(val priming: Int, val padding: Int)

internal fun legacyAacTail(frames: Long, reported: Int, padding: Int): LegacyAacTail? {
    if (frames <= 0 || reported != 1600 || padding != 0) return null
    val aligned = ((reported + FRAME - 1) / FRAME) * FRAME
    return LegacyAacTail(aligned, ((FRAME - frames % FRAME) % FRAME).toInt())
}

@OptIn(UnstableApi::class)
internal class StudioAudioEnd(private val context: Context, private val frames: Long) {
    @Volatile var hasSource = false
    @Volatile private var tail: LegacyAacTail? = null
    @Volatile private var sentEos = false
    private var written = 0L

    fun encoder(selected: Codec, requested: Format): Codec {
        val supported =
            try {
                val config = selected.configurationFormat
                hasSource &&
                    requested.pcmEncoding == C.ENCODING_PCM_16BIT &&
                    config.sampleMimeType == MimeTypes.AUDIO_AAC &&
                    config.channelCount == 1 &&
                    config.sampleRate == 48000 &&
                    config.averageBitrate == BIT_RATE &&
                    selected.name == ENCODER &&
                    hasLegacyModule(context) &&
                    EncoderUtil.getSupportedEncoders(MimeTypes.AUDIO_AAC).firstOrNull()?.let {
                        it.isEncoder &&
                            !it.isAlias &&
                            it.isSoftwareOnly &&
                            it.name == ENCODER &&
                            it.canonicalName == ENCODER
                    } == true
            } catch (_: RuntimeException) {
                false
            }
        return if (supported) FinishingCodec(selected) else selected
    }

    private inner class FinishingCodec(private val codec: Codec) : Codec by codec {
        private var delivered = 0L
        private var finishing = false
        private var decided = false
        private val extra = DecoderInputBuffer(DecoderInputBuffer.BUFFER_REPLACEMENT_MODE_DISABLED)

        override fun getOutputFormat(): Format? {
            val format = codec.outputFormat ?: return null
            if (!decided) {
                decided = true
                if (format.isStudioAac() && format.averageBitrate == BIT_RATE) {
                    tail = legacyAacTail(frames, format.encoderDelay, format.encoderPadding)
                }
            }
            val timing = tail ?: return format
            return format
                .buildUpon()
                .setEncoderDelay(timing.priming)
                .setEncoderPadding(timing.padding)
                .build()
        }

        override fun maybeDequeueInputBuffer(inputBuffer: DecoderInputBuffer): Boolean {
            if (!finishing) return codec.maybeDequeueInputBuffer(inputBuffer)
            advance()
            return false
        }

        override fun queueInputBuffer(inputBuffer: DecoderInputBuffer) {
            val bytes = inputBuffer.data?.remaining() ?: 0
            if (!inputBuffer.isEndOfStream) {
                if (finishing || bytes % 2 != 0 || delivered + bytes / 2 > frames)
                    throw ExportException.createForAssetLoader(
                        IllegalStateException("PCM exceeds the requested edit"),
                        ExportException.ERROR_CODE_AUDIO_PROCESSING_FAILED,
                    )
                delivered += bytes / 2
                codec.queueInputBuffer(inputBuffer)
                return
            }
            decided = true
            if (tail == null) {
                codec.queueInputBuffer(inputBuffer)
                return
            }
            if (finishing || bytes != 0 || delivered != frames)
                throw ExportException.createForAssetLoader(
                    IllegalStateException("Unexpected audio input at EOS"),
                    ExportException.ERROR_CODE_AUDIO_PROCESSING_FAILED,
                )
            finishing = true
            finish(inputBuffer)
        }

        private fun finish(buffer: DecoderInputBuffer) {
            val timing = checkNotNull(tail)
            val data = checkNotNull(buffer.data)
            data.clear()
            val left = frames + timing.priming + timing.padding - delivered
            val count = minOf(left, data.remaining() / 2L).toInt()
            check(count > 0 || left == 0L)
            repeat(count) { data.putShort(0) }
            buffer.timeUs = delivered * 1_000_000L / 48000
            buffer.setFlags(if (left == 0L) C.BUFFER_FLAG_END_OF_STREAM else 0)
            buffer.flip()
            codec.queueInputBuffer(buffer)
            delivered += count
            sentEos = left == 0L
        }

        private fun advance() {
            if (finishing && !sentEos && codec.maybeDequeueInputBuffer(extra)) finish(extra)
        }

        override fun getOutputBuffer(): ByteBuffer? {
            advance()
            return codec.outputBuffer
        }

        override fun isEnded(): Boolean {
            if (!codec.isEnded) return false
            val timing = tail ?: return true
            if (!sentEos || written * FRAME != frames + timing.priming + timing.padding)
                throw ExportException.createForAssetLoader(
                    IllegalStateException("Unexpected AAC packet count"),
                    ExportException.ERROR_CODE_AUDIO_PROCESSING_FAILED,
                )
            return true
        }
    }

    fun muxer(factory: Muxer.Factory): Muxer.Factory =
        object : Muxer.Factory by factory {
            override fun supportsWritingNegativeTimestampsInEditList() =
                factory.supportsWritingNegativeTimestampsInEditList()

            override fun create(path: String): Muxer {
                val writer = factory.create(path)
                return object : Muxer by writer {
                    private var audioId = -1

                    override fun addTrack(format: Format): Int {
                        val id = writer.addTrack(format)
                        if (MimeTypes.isAudio(format.sampleMimeType)) audioId = id
                        return id
                    }

                    override fun writeSampleData(
                        trackId: Int,
                        byteBuffer: ByteBuffer,
                        bufferInfo: BufferInfo,
                    ) {
                        writer.writeSampleData(trackId, byteBuffer, bufferInfo)
                        if (trackId == audioId && bufferInfo.size > 0) written++
                    }

                    override fun close() {
                        try {
                            val timing = tail
                            if (
                                sentEos &&
                                    timing != null &&
                                    audioId >= 0 &&
                                    written * FRAME == frames + timing.priming + timing.padding
                            ) {
                                writer.writeSampleData(
                                    audioId,
                                    ByteBuffer.allocateDirect(0),
                                    BufferInfo(
                                        frames * 1_000_000L / 48000,
                                        0,
                                        C.BUFFER_FLAG_END_OF_STREAM,
                                    ),
                                )
                            }
                        } finally {
                            writer.close()
                        }
                    }
                }
            }
        }
}
