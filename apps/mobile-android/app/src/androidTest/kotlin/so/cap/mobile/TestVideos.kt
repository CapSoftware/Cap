package so.cap.mobile

import android.content.Context
import android.graphics.Bitmap
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMuxer
import androidx.core.graphics.createBitmap
import java.io.File
import java.io.FileOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import kotlin.math.PI
import kotlin.math.sin
import so.cap.kit.StudioRect
import so.cap.media.SegmentWriter
import so.cap.media.TrackFile
import so.cap.media.TrackFileSink
import so.cap.media.VideoFormat
import so.cap.mobile.features.studio.EncodedPictures
import so.cap.mobile.features.studio.ExportCanvas
import so.cap.mobile.features.studio.Mp4Output
import so.cap.mobile.features.studio.Picture
import so.cap.mobile.features.studio.PictureEncoder
import so.cap.mobile.features.studio.PictureFormat
import so.cap.mobile.features.studio.isSync

/** A video at 30 pictures a second that shows each colour for its number of milliseconds. */
fun solidVideo(
    context: Context,
    name: String,
    width: Int,
    height: Int,
    stretches: List<Pair<Int, Long>>,
): File =
    pictureVideo(
        context,
        name,
        width,
        height,
        stretches.map { (colour, millis) ->
            createBitmap(width, height).apply { eraseColor(colour) } to millis
        },
    )

/**
 * The same with a picture for each stretch, compressed as an export or, [asRecorded], as Cap's
 * first recordings.
 */
fun pictureVideo(
    context: Context,
    name: String,
    width: Int,
    height: Int,
    stretches: List<Pair<Bitmap, Long>>,
    asRecorded: Boolean = false,
): File {
    val file = File(context.cacheDir, "$name.mp4").apply { delete() }
    val whole = StudioRect(0.0, 0.0, width.toDouble(), height.toDouble())
    val starts = stretches.runningFold(0L) { start, (_, millis) -> start + millis }
    val frames = stretches.flatMapIndexed { index, (_, millis) ->
        (0 until millis * 30 / 1_000).map { index to starts[index] * 1_000 + it * 1_000_000 / 30 }
    }
    val uploaded = arrayOfNulls<Picture>(stretches.size)
    drawnVideo(
        file,
        PictureFormat(
            width,
            height,
            VideoFormat.screenBitrate(width, height),
            30,
            PictureFormat.Recorder.OLDER.takeIf { asRecorded },
        ),
        frames.map { it.second },
        starts.last() * 1_000,
    ) { canvas, frame ->
        val index = frames[frame].first
        val picture =
            uploaded[index] ?: canvas.upload(stretches[index].first).also { uploaded[index] = it }
        canvas.draw(picture, whole, opaque = true)
    }
    return file
}

/** A Studio recording of [stretches] with a steady 440 Hz tone, made by the recorder itself. */
fun recordedVideo(
    context: Context,
    name: String,
    width: Int,
    height: Int,
    stretches: List<Pair<Bitmap, Long>>,
): File {
    val file = File(context.cacheDir, "$name.mp4").apply { delete() }
    val writer =
        SegmentWriter(
            TrackFileSink(file),
            VideoFormat(width, height, 30, VideoFormat.studioBitrate(width, height)),
            audio = true,
            onSegment = {},
            onFailure = { throw it },
        )
    val whole = StudioRect(0.0, 0.0, width.toDouble(), height.toDouble())
    val base = 900_000_000L
    var frame = 0
    var start = 0L
    ExportCanvas().use { canvas ->
        canvas.attach(writer.inputSurface, width, height)
        for ((bitmap, millis) in stretches) {
            val picture = canvas.upload(bitmap)
            repeat((millis * 30 / 1_000).toInt()) {
                canvas.begin()
                canvas.draw(picture, whole, opaque = true)
                canvas.show(base + frame * 1_000_000L / 30)
                frame += 1
            }
            start += millis
        }
        canvas.detach()
    }
    val tone = ByteBuffer.allocate(TONE_CHUNK * 2).order(ByteOrder.LITTLE_ENDIAN)
    for (chunk in 0 until start * 48 / TONE_CHUNK) {
        tone.clear()
        repeat(TONE_CHUNK) {
            val at = (chunk * TONE_CHUNK + it) / 48_000.0
            tone.putShort((8_000 * sin(2 * PI * 440 * at)).toInt().toShort())
        }
        writer.appendAudio(tone.array().copyOf(), base + chunk * TONE_CHUNK * 1_000 / 48)
    }
    val finished = CompletableFuture<Result<Double>>()
    writer.finish(base + start * 1_000, finished::complete)
    finished.get(60, TimeUnit.SECONDS).getOrThrow()
    TrackFile.finish(file)
    return file
}

private const val TONE_CHUNK = 960

/** A video with a picture at each of [timesUs], drawn by [draw], that ends at [endUs]. */
internal fun drawnVideo(
    file: File,
    format: PictureFormat,
    timesUs: List<Long>,
    endUs: Long,
    draw: (canvas: ExportCanvas, frame: Int) -> Unit,
) {
    val out = Mp4Output(FileOutputStream(file))
    val sink =
        object : EncodedPictures {
            override fun started(format: MediaFormat) = out.startPictures(format)

            override fun encoded(data: ByteBuffer, info: MediaCodec.BufferInfo) =
                out.picture(data, info.presentationTimeUs, info.isSync)
        }
    ExportCanvas().use { canvas ->
        PictureEncoder(format, softwareOnly = false, sink).use { encoder ->
            canvas.attach(encoder.input, format.width, format.height)
            timesUs.forEachIndexed { frame, timeUs ->
                encoder.check()
                canvas.begin()
                draw(canvas, frame)
                canvas.show(timeUs)
            }
            encoder.finish()
            canvas.detach()
        }
    }
    out.endPictures(endUs)
    out.close()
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
