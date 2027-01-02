package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Process
import android.os.SystemClock
import android.util.Log
import androidx.collection.MutableIntObjectMap
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.EOFException
import java.io.File
import java.io.IOException
import java.io.RandomAccessFile
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.EditRange
import so.cap.kit.FilmstripPlan

/**
 * The pictures on the film. One background thread with its own software decoder fetches what the
 * timeline is looking at first, and asks again after every few frames, so scrolling away is all it
 * takes to cancel. Frames are kept in [store] and are there at once the next time.
 */
class FilmFrames(
    private val source: VideoSource,
    private val store: File,
    private val duration: Double,
    private val width: Int,
    private val height: Int,
    private val scope: CoroutineScope,
) {
    constructor(
        source: File,
        store: File,
        duration: Double,
        width: Int,
        height: Int,
        scope: CoroutineScope,
    ) : this(source.asVideoSource(), store, duration, width, height, scope)

    class Frame(val image: ImageBitmap, val arrived: Long)

    data class View(
        val visible: List<EditRange>,
        val step: Int,
        val clips: List<EditRange>,
        /** Playing or being moved: the rest of the film can wait. */
        val busy: Boolean,
        /** Being moved, when only quick pictures are worth fetching. */
        val moving: Boolean = false,
    )

    /** Goes up whenever a frame arrives; reading it while drawing redraws the film. */
    var revision by mutableIntStateOf(0)
        private set

    private val most = MEMORY_BYTES / (width * height * 4)
    private val frames = MutableIntObjectMap<Frame>()
    private val held = ConcurrentHashMap.newKeySet<Int>()
    private val failed = ConcurrentHashMap.newKeySet<Int>()
    private val view = MutableStateFlow<View?>(null)

    init {
        scope.launch { load() }
    }

    fun look(view: View) {
        this.view.value = view
    }

    /** The picture for [slot] itself, if it is there yet. */
    fun exact(slot: Int): Frame? = frames[slot]

    /** The nearest picture from a coarser level, to stand in for [slot] until its own arrives. */
    fun coarser(slot: Int, step: Int): Frame? {
        var level = step * 2
        while (level <= FilmstripPlan.COARSEST) {
            frames[(slot + level / 2) / level * level]?.let {
                return it
            }
            frames[slot / level * level]?.let {
                return it
            }
            level *= 2
        }
        return frames[0]
    }

    private suspend fun load() {
        val executor = Executors.newSingleThreadExecutor { work ->
            Thread(work, "film-frames")
        }
        try {
            withContext(executor.asCoroutineDispatcher()) {
                val started = SystemClock.elapsedRealtime()
                val disk = FrameStore(store, width, height)
                val sampler = FrameSampler(width, height)
                var decoder: FrameDecoder? = null
                var reported = false
                // The first pictures come at full speed: until then the film is a blank strip.
                var settled = false
                try {
                    while (true) {
                        ensureActive()
                        val now = view.first { it != null } ?: continue
                        val keys =
                            disk.keys
                                ?: (decoder
                                        ?: FrameDecoder.open(source, spare = true)?.also {
                                            decoder = it
                                        }
                                        ?: return@withContext)
                                    .keySpacing
                                    .also { disk.keys = it }
                        val slots = missing(now, disk, keys)
                        if (slots.isEmpty()) {
                            if (!now.busy && !reported) {
                                reported = true
                                log("film", started)
                            }
                            view.first { it != now }
                            continue
                        }
                        val (stored, unread) = slots.partition { it in disk }
                        for (slot in stored) {
                            val image = disk.read(slot)
                            if (image == null) failed += slot else show(slot, image, started)
                        }
                        if (unread.isNotEmpty()) {
                            val reader =
                                decoder
                                    ?: FrameDecoder.open(source, spare = true)?.also {
                                        decoder = it
                                    }
                                    ?: return@withContext
                            decode(reader, unread.sorted(), now, sampler, disk, started)
                        }
                        if (!settled) {
                            settled = true
                            log("first pictures", started)
                            Process.setThreadPriority(Process.THREAD_PRIORITY_BACKGROUND)
                        }
                    }
                } finally {
                    decoder?.close()
                }
            }
        } catch (_: IllegalStateException) {
            Log.w(TAG, "The film strip decoder stopped")
        } catch (_: IOException) {
            Log.w(TAG, "The film strip can't be read")
        } finally {
            executor.shutdown()
        }
    }

    private fun missing(now: View, disk: FrameStore, keys: Double): List<Int> =
        FilmstripPlan.missing(
            duration,
            now.visible,
            now.step,
            if (now.busy) emptyList() else now.clips,
            BATCH,
            keys,
            exact = !now.moving,
            has = { it in held || it in failed },
            stored = { it in disk || it in failed },
        )

    private fun decode(
        reader: FrameDecoder,
        slots: List<Int>,
        now: View,
        sampler: FrameSampler,
        disk: FrameStore,
        started: Long,
    ) {
        val times = LongArray(slots.size) { micros(FilmstripPlan.time(slots[it])) }
        val fetched = arrayOfNulls<Bitmap>(slots.size)
        val tolerance = micros(FilmstripPlan.time(FilmstripPlan.level(slots, now.step))) / 2
        reader.read(
            times,
            tolerance,
            sampler,
            { scope.isActive && view.value?.moved(now) != true },
        ) { index, frame ->
            fetched[index] = frame
            show(slots[index], frame, started)
        }
        val current = scope.isActive && view.value?.moved(now) != true
        slots.forEachIndexed { index, slot ->
            val image = fetched[index]
            if (image != null) {
                disk.write(slot, image)
            } else if (current) {
                failed += slot
            }
        }
    }

    private fun View.moved(from: View): Boolean =
        step != from.step || visible.none { now -> from.visible.any { it.near(now) } }

    private fun EditRange.near(other: EditRange) =
        start - duration < other.end && end + duration > other.start

    private fun show(slot: Int, image: Bitmap, started: Long) {
        image.prepareToDraw()
        if (held.isEmpty()) log("first frame", started)
        held += slot
        val frame = Frame(image.asImageBitmap(), SystemClock.uptimeMillis())
        scope.launch(Dispatchers.Main) {
            frames[slot] = frame
            if (frames.size > most) forget()
            revision++
        }
    }

    private fun forget() {
        val centre = view.value?.visible?.firstOrNull() ?: return
        val middle = FilmstripPlan.slot((centre.start + centre.end) / 2, 1)
        val overview = FilmstripPlan.overview(duration)
        val far = ArrayList<Int>(frames.size)
        frames.forEachKey { if (it % overview != 0) far += it }
        far.sortByDescending { abs(it - middle) }
        for (slot in far.take(frames.size - most * 7 / 8)) {
            frames.remove(slot)
            held -= slot
        }
    }

    private fun log(what: String, since: Long) {
        Log.d(TAG, "$what after ${SystemClock.elapsedRealtime() - since} ms")
    }

    private fun micros(seconds: Double) = (seconds * 1_000_000).toLong()

    private companion object {
        const val TAG = "FilmFrames"
        const val BATCH = 6
        const val MEMORY_BYTES = 40_000_000
    }
}

/** Small JPEGs in one append-only file. A torn last frame is dropped when it is opened again. */
internal class FrameStore(private val file: File, private val width: Int, private val height: Int) {
    private class Entry(val offset: Long, val length: Int)

    private val entries = ConcurrentHashMap<Int, Entry>()
    private val output = ByteArrayOutputStream()
    private var end = 0L

    val slots: Set<Int>
        get() = entries.keys

    /** Bytes on disk. */
    val size: Long
        get() = end

    /** Seconds between the video's key frames, once it has been opened. */
    var keys: Double? = null

    init {
        try {
            open()
        } catch (_: IOException) {
            entries.clear()
            end = 0
        }
    }

    private fun open() {
        if (!file.isFile) return
        DataInputStream(file.inputStream().buffered()).use { input ->
            if (input.readInt() != MAGIC || input.readInt() != width || input.readInt() != height)
                return
            keys = input.readInt() / 1000.0
            end = HEADER
            try {
                while (true) {
                    val slot = input.readInt()
                    val length = input.readInt()
                    if (length <= 0 || end + 8 + length > file.length()) return
                    entries[slot] = Entry(end + 8, length)
                    input.skipBytes(length)
                    end += 8 + length
                }
            } catch (_: EOFException) {
                return
            }
        }
    }

    operator fun contains(slot: Int): Boolean = entries.containsKey(slot)

    /** The picture is written over [into] when it has the same size. */
    fun read(slot: Int, into: Bitmap? = null): Bitmap? {
        val entry = entries[slot] ?: return null
        val bytes = ByteArray(entry.length)
        try {
            RandomAccessFile(file, "r").use {
                it.seek(entry.offset)
                it.readFully(bytes)
            }
        } catch (_: IOException) {
            return null
        }
        val options = BitmapFactory.Options()
        if (into != null) {
            options.inMutable = true
            options.inBitmap = into
        }
        return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
    }

    fun write(slot: Int, image: Bitmap) {
        if (slot in this) return
        output.reset()
        image.compress(Bitmap.CompressFormat.JPEG, QUALITY, output)
        try {
            RandomAccessFile(file, "rw").use {
                if (end == 0L) {
                    it.setLength(0)
                    it.writeInt(MAGIC)
                    it.writeInt(width)
                    it.writeInt(height)
                    it.writeInt(((keys ?: 0.0) * 1000).roundToInt())
                    end = HEADER
                }
                it.seek(end)
                it.writeInt(slot)
                it.writeInt(output.size())
                it.write(output.toByteArray())
            }
            entries[slot] = Entry(end + 8, output.size())
            end += 8 + output.size()
        } catch (_: IOException) {
            return
        }
    }

    private companion object {
        const val MAGIC = 0x43415047
        const val HEADER = 16L
        const val QUALITY = 82
    }
}
