package so.cap.mobile.features.studio

import android.media.MediaExtractor
import android.media.MediaFormat
import java.io.Closeable
import java.io.File
import java.io.IOException
import java.nio.ByteBuffer
import so.cap.kit.SampleTimes

/** The samples of a track, one after another. */
internal interface Packets {
    val timeUs: Long

    val ended: Boolean

    fun read(into: ByteBuffer): Int

    fun advance()

    /** Moves to the last sync sample shown by [timeUs]. */
    fun seek(timeUs: Long)
}

/** One track of a recording, read in the order it is stored. */
internal class TrackReader
private constructor(
    private val extractor: MediaExtractor,
    val format: MediaFormat,
) : Packets, Closeable {
    override val timeUs: Long
        get() = extractor.sampleTime

    val isSync: Boolean
        get() = extractor.sampleFlags and MediaExtractor.SAMPLE_FLAG_SYNC != 0

    /** Sound can start before zero, so its time doesn't say this. */
    override val ended: Boolean
        get() = extractor.sampleTrackIndex < 0

    val size: Int
        get() = extractor.sampleSize.toInt()

    override fun read(into: ByteBuffer): Int = extractor.readSampleData(into, 0)

    override fun advance() {
        extractor.advance()
    }

    override fun seek(timeUs: Long) = extractor.seekTo(timeUs, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)

    override fun close() = extractor.release()

    companion object {
        fun open(file: File, kind: String): TrackReader? {
            val extractor = MediaExtractor()
            try {
                extractor.setDataSource(file.path)
                for (track in 0 until extractor.trackCount) {
                    val format = extractor.getTrackFormat(track)
                    if (format.getString(MediaFormat.KEY_MIME)?.startsWith(kind) != true) continue
                    extractor.selectTrack(track)
                    return TrackReader(extractor, format)
                }
            } catch (error: IOException) {
                extractor.release()
                throw error
            }
            extractor.release()
            return null
        }
    }
}

/** A video track with every sample's time known, which is what an [so.cap.kit.ExportPlan] needs. */
internal class VideoTrack
private constructor(
    val file: File,
    val format: MediaFormat,
    val samples: SampleTimes,
    /** Whether samples are stored in the order they are shown. */
    val inOrder: Boolean,
) {
    val turned: Int =
        if (format.containsKey(MediaFormat.KEY_ROTATION))
            format.getInteger(MediaFormat.KEY_ROTATION)
        else 0

    private val across = format.getInteger(MediaFormat.KEY_WIDTH)
    private val down = format.getInteger(MediaFormat.KEY_HEIGHT)

    /** The size it is shown at, which is also how a decoder hands its pictures over. */
    val width: Int = if (turned % 180 == 0) across else down
    val height: Int = if (turned % 180 == 0) down else across

    val largestSample: Int =
        if (format.containsKey(MediaFormat.KEY_MAX_INPUT_SIZE))
            format.getInteger(MediaFormat.KEY_MAX_INPUT_SIZE)
        else 0

    fun reader(): TrackReader =
        TrackReader.open(file, VIDEO) ?: throw IOException("No video in ${file.name}")

    companion object {
        const val VIDEO = "video/"

        fun of(file: File): VideoTrack {
            val reader =
                TrackReader.open(file, VIDEO) ?: throw IOException("No video in ${file.name}")
            return reader.use {
                val times = ArrayList<Long>()
                val syncs = HashSet<Long>()
                val sizes = HashMap<Long, Int>()
                while (!reader.ended) {
                    times += reader.timeUs
                    sizes[reader.timeUs] = reader.size
                    if (reader.isSync) syncs += reader.timeUs
                    reader.advance()
                }
                if (times.isEmpty()) throw IOException("No pictures in ${file.name}")
                val shown = times.sorted()
                VideoTrack(
                    file,
                    reader.format,
                    SampleTimes(
                        shown.toLongArray(),
                        BooleanArray(shown.size) { shown[it] in syncs },
                        IntArray(shown.size) { sizes.getValue(shown[it]) },
                    ),
                    inOrder = shown == times,
                )
            }
        }
    }
}
