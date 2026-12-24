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
    private val file: File,
    private val track: Int,
    private var extractor: MediaExtractor,
) : Packets, Closeable {
    /**
     * Samples have times that already say where their sound starts. A decoder that is also told how
     * much of it to skip would do so again after every move.
     */
    val format: MediaFormat =
        extractor.getTrackFormat(track).apply {
            removeKey(ENCODER_DELAY)
            removeKey(ENCODER_PADDING)
        }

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

    /** An extractor doesn't move to a time before zero, but it starts with the first sample. */
    override fun seek(timeUs: Long) {
        if (timeUs >= 0) {
            extractor.seekTo(timeUs, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
        } else {
            extractor.release()
            extractor = MediaExtractor()
            extractor.setDataSource(file.path)
            extractor.selectTrack(track)
        }
    }

    override fun close() = extractor.release()

    companion object {
        /** Android 10 has these too, but only named them for apps in 11. */
        private const val ENCODER_DELAY = "encoder-delay"
        private const val ENCODER_PADDING = "encoder-padding"

        fun open(file: File, kind: String): TrackReader? {
            val extractor = MediaExtractor()
            try {
                extractor.setDataSource(file.path)
                for (track in 0 until extractor.trackCount) {
                    val format = extractor.getTrackFormat(track)
                    if (format.getString(MediaFormat.KEY_MIME)?.startsWith(kind) != true) continue
                    extractor.selectTrack(track)
                    return TrackReader(file, track, extractor)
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
