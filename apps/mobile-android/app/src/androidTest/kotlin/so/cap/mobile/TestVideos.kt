package so.cap.mobile

import android.content.Context
import android.graphics.Bitmap
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMuxer
import android.net.Uri
import androidx.annotation.OptIn
import androidx.core.graphics.createBitmap
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.transformer.Composition
import androidx.media3.transformer.DefaultEncoderFactory
import androidx.media3.transformer.EditedMediaItem
import androidx.media3.transformer.EditedMediaItemSequence
import androidx.media3.transformer.ExportException
import androidx.media3.transformer.ExportResult
import androidx.media3.transformer.Transformer
import androidx.media3.transformer.VideoEncoderSettings
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.nio.ByteBuffer
import kotlin.math.PI
import kotlin.math.sin
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import so.cap.mobile.features.studio.StudioEncoderFactory

@OptIn(UnstableApi::class)
fun solidVideo(
    context: Context,
    name: String,
    width: Int,
    height: Int,
    stretches: List<Pair<Int, Long>>,
): File {
    val items = stretches.mapIndexed { index, (colour, millis) ->
        val file = File(context.cacheDir, "$name-$index.png")
        val image = createBitmap(width, height)
        image.eraseColor(colour)
        file.outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        EditedMediaItem.Builder(
                MediaItem.Builder().setUri(Uri.fromFile(file)).setImageDurationMs(millis).build()
            )
            .setFrameRate(30)
            .build()
    }
    val out = File(context.cacheDir, "$name.mp4").apply { delete() }
    val done = CompletableDeferred<ExportException?>()
    InstrumentationRegistry.getInstrumentation().runOnMainSync {
        Transformer.Builder(context)
            .setVideoMimeType(MimeTypes.VIDEO_H264)
            .setEncoderFactory(
                StudioEncoderFactory(
                    DefaultEncoderFactory.Builder(context)
                        .setRequestedVideoEncoderSettings(
                            VideoEncoderSettings.Builder().setiFrameIntervalSeconds(1f).build()
                        )
                        .build()
                )
            )
            .addListener(
                object : Transformer.Listener {
                    override fun onCompleted(composition: Composition, result: ExportResult) {
                        done.complete(null)
                    }

                    override fun onError(
                        composition: Composition,
                        result: ExportResult,
                        exception: ExportException,
                    ) {
                        done.complete(exception)
                    }
                }
            )
            .build()
            .start(
                Composition.Builder(
                        EditedMediaItemSequence.Builder(setOf(C.TRACK_TYPE_VIDEO))
                            .addItems(items)
                            .build()
                    )
                    .build(),
                out.path,
            )
    }
    runBlocking { done.await() }?.let { throw it }
    return out
}

/** The same [video] with a steady 440 Hz tone, in the format the app records sound in. */
fun withTone(context: Context, video: File, seconds: Double): File {
    val out = File(context.cacheDir, "tone-${video.name}").apply { delete() }
    val muxer = MediaMuxer(out.path, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
    val extractor = MediaExtractor().apply { setDataSource(video.path) }
    extractor.selectTrack(0)
    val picture = muxer.addTrack(extractor.getTrackFormat(0))
    val rate = 48_000
    val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
    codec.configure(
        MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, rate, 1).apply {
            setInteger(MediaFormat.KEY_BIT_RATE, 96_000)
            setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC)
        },
        null,
        null,
        MediaCodec.CONFIGURE_FLAG_ENCODE,
    )
    codec.start()
    val total = (seconds * rate).toInt()
    var fed = 0
    var sound = -1
    val info = MediaCodec.BufferInfo()
    while (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM == 0) {
        val input = if (fed <= total) codec.dequeueInputBuffer(0) else -1
        if (input >= 0) {
            val buffer = checkNotNull(codec.getInputBuffer(input))
            val count = minOf(buffer.remaining() / 2, total - fed)
            for (frame in fed until fed + count) buffer.putShort(
                (sin(2 * PI * 440 * frame / rate) * 8_000).toInt().toShort()
            )
            codec.queueInputBuffer(
                input,
                0,
                count * 2,
                fed * 1_000_000L / rate,
                if (count == 0) MediaCodec.BUFFER_FLAG_END_OF_STREAM else 0,
            )
            fed += if (count == 0) total + 1 else count
        }
        val output = codec.dequeueOutputBuffer(info, 10_000)
        if (output == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
            sound = muxer.addTrack(codec.outputFormat)
            muxer.start()
        } else if (output >= 0) {
            if (info.size > 0 && info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0)
                muxer.writeSampleData(sound, checkNotNull(codec.getOutputBuffer(output)), info)
            codec.releaseOutputBuffer(output, false)
        }
    }
    codec.release()
    val sample = ByteBuffer.allocateDirect(1 shl 20)
    val times = MediaCodec.BufferInfo()
    while (true) {
        val size = extractor.readSampleData(sample, 0)
        if (size < 0) break
        times.set(0, size, extractor.sampleTime, extractor.sampleFlags and 1)
        muxer.writeSampleData(picture, sample, times)
        extractor.advance()
    }
    extractor.release()
    muxer.stop()
    muxer.release()
    return out
}
