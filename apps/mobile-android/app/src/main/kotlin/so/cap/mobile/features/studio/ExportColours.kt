package so.cap.mobile.features.studio

import android.content.Context
import android.graphics.Rect
import android.media.MediaCodec
import android.media.MediaFormat
import android.util.Log
import java.io.File
import java.io.FileOutputStream
import java.nio.ByteBuffer
import so.cap.kit.ColourChart
import so.cap.kit.Rgb
import so.cap.kit.StudioRect
import so.cap.kit.YuvMatrix
import so.cap.media.H264

/** How to read a track so that drawing and compressing it again gives its colours back. */
internal class Reading(
    /** Null when the phone's own decoded texture has the right colours, which is quicker. */
    val conversion: YuvMatrix?
)

/**
 * Finds out what this phone does to colours, by compressing a chart as a recording was and drawing
 * what comes back. Some phones turn a decoded texture into colours without asking the video how,
 * and Android 10 compresses in another way than the video says. Either moves every colour of a
 * drawn picture away from the copied ones beside it.
 */
internal class ColourTrial(
    private val context: Context,
    private val canvas: ExportCanvas,
    private val softwareOnly: Boolean,
) {
    /**
     * For pictures that go between the ones copied from [track], compressed as [format] says. Null
     * when that doesn't continue the recording, or gives colours that can't be explained.
     */
    fun besideCopied(track: VideoTrack, format: PictureFormat): Reading? = chart { file ->
        compress(format, file) { checkContinues(track.format, it) }
        val chart = VideoTrack.of(file)
        encoder(chart)?.let { reading(chart, it) }
    }

    /** For a video of nothing but drawn pictures, which says [standard] of its colours. */
    fun allDrawn(track: VideoTrack, standard: Int): Reading {
        val said = track.format.yuvMatrix()
        return try {
            chart { file ->
                val tag = track.format.integer(MediaFormat.KEY_COLOR_STANDARD)
                val recorder =
                    if (tag == null) PictureFormat.Recorder.OLDER
                    else PictureFormat.Recorder.CURRENT
                compress(recordedFormats(track).first { it.recorder == recorder }, file) {}
                val chart = VideoTrack.of(file)
                val alike = TAGS.all { track.format.integer(it) == chart.format.integer(it) }
                if (!alike) null
                else reading(chart, encoder(chart).takeIf { tag == standard } ?: said)
            }
        } catch (error: EncoderFailed) {
            Log.i(TAG, "Can't try this phone's colours: ${error.cause?.message}")
            null
        } catch (error: DecoderFailed) {
            Log.i(TAG, "Can't read a video's own numbers here: ${error.cause?.message}")
            return Reading(null)
        } ?: Reading(said)
    }

    private fun <T> chart(use: (File) -> T): T {
        val file = File.createTempFile("colours", ".mp4", context.cacheDir)
        return try {
            use(file)
        } finally {
            file.delete()
        }
    }

    private fun compress(format: PictureFormat, file: File, started: (MediaFormat) -> Unit) {
        Mp4Output(FileOutputStream(file)).use { out ->
            val pictures =
                object : EncodedPictures {
                    override fun started(format: MediaFormat) {
                        started(format)
                        out.startPictures(format)
                    }

                    override fun encoded(data: ByteBuffer, info: MediaCodec.BufferInfo) =
                        out.picture(data, info.presentationTimeUs, info.isSync)
                }
            PictureEncoder(format, softwareOnly = false, pictures).use { encoder ->
                canvas.attach(encoder.input, format.width, format.height)
                canvas.begin()
                ColourChart.colours.forEachIndexed { index, colour ->
                    canvas.fill(patch(index, format.width, format.height), colour)
                }
                canvas.show(0)
                encoder.finish()
                canvas.detach()
            }
            out.endPictures(FRAME_US)
        }
    }

    private fun patch(index: Int, width: Int, height: Int): Rect {
        val column = index % ColourChart.COLUMNS
        val row = index / ColourChart.COLUMNS
        return Rect(
            width * column / ColourChart.COLUMNS,
            height * row / ColourChart.ROWS,
            width * (column + 1) / ColourChart.COLUMNS,
            height * (row + 1) / ColourChart.ROWS,
        )
    }

    private fun encoder(chart: VideoTrack): YuvMatrix? =
        ColourChart.encoder { drawn(chart, it) }
            .also { if (it == null) Log.w(TAG, "Can't explain this phone's colours") }

    private fun reading(chart: VideoTrack, right: YuvMatrix): Reading {
        val quick = ColourChart.same(drawn(chart, null), drawn(chart, right))
        Log.i(TAG, "Colours are read as $right${if (quick) ", by the phone itself" else ""}")
        return Reading(right.takeIf { !quick })
    }

    /** The middle of every patch of [chart], read with [conversion]. */
    private fun drawn(chart: VideoTrack, conversion: YuvMatrix?): List<Rgb> {
        val across = ColourChart.COLUMNS * MIDDLE
        val down = ColourChart.ROWS * MIDDLE
        val buffer = Buffer(across, down)
        PictureDecoder(context, chart, listOf(0), canvas, conversion, softwareOnly).use {
            canvas.begin(buffer)
            val all = StudioRect(0.0, 0.0, across.toDouble(), down.toDouble())
            canvas.draw(it.picture(0), all, across, down, opaque = true)
        }
        val pixels = canvas.read(buffer)
        return ColourChart.colours.indices.map { index ->
            val column = index % ColourChart.COLUMNS * MIDDLE + MIDDLE / 2
            val row = index / ColourChart.COLUMNS * MIDDLE + MIDDLE / 2
            pixels[row * across + column]
        }
    }

    private companion object {
        const val TAG = "ExportColours"
        const val FRAME_US = 33_333L

        /** Pixels across a patch when it is read back. */
        const val MIDDLE = 3

        val TAGS =
            listOf(
                MediaFormat.KEY_COLOR_STANDARD,
                MediaFormat.KEY_COLOR_RANGE,
                MediaFormat.KEY_COLOR_TRANSFER,
            )
    }
}

/** Pictures from an encoder that says [made] only follow a recording's own if it says the same. */
internal fun checkContinues(recorded: MediaFormat, made: MediaFormat) {
    val ours = parameters(made)
    val theirs = parameters(recorded)
    check(ours.size == theirs.size && ours.indices.all { ours[it].contentEquals(theirs[it]) }) {
        "The encoder's parameters differ from the recording's"
    }
}

private fun parameters(format: MediaFormat): List<ByteArray> =
    listOf("csd-0", "csd-1").flatMap { key ->
        format.getByteBuffer(key)?.let { H264.units(it.duplicate().apply { rewind() }) }.orEmpty()
    }
