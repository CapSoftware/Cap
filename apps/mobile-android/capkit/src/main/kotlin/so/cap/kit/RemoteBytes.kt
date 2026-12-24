package so.cap.kit

import java.io.Closeable
import java.io.File
import java.io.IOException
import java.io.InterruptedIOException
import java.io.RandomAccessFile
import java.util.BitSet
import java.util.concurrent.Executor
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock
import okhttp3.Call
import okhttp3.OkHttpClient
import okhttp3.Request

/**
 * One remote file, read by several readers at once and downloaded at most once. Blocks land in an
 * unlinked file, so nothing is left behind when the app is killed.
 *
 * A plain file is used rather than a FileChannel because the player interrupts its loader threads,
 * and an interrupt closes a channel for everybody.
 */
class RemoteBytes(
    private val client: OkHttpClient,
    private val url: String,
    directory: File,
    private val executor: Executor,
    findKept: () -> Kept? = { null },
) : Closeable {
    /** What somebody else already downloaded of this file, which is [length] bytes long. */
    class Kept(val length: Long, val pieces: List<Piece>)

    /** The bytes from [position] on are in [file]. */
    class Piece(val position: Long, val length: Long, val file: File) {
        val end: Long
            get() = position + length
    }

    private class Run(val first: Int, val end: Int) {
        var next = first
        var call: Call? = null
    }

    private val lock = ReentrantLock()
    private val changed = lock.newCondition()
    private val file: RandomAccessFile
    private val stored = BitSet()
    private val runs = mutableListOf<Run>()
    private var failures = 0
    private var failure: IOException? = null
    private var length = -1L
    private var downloaded = 0L
    private var filling = false
    private var closed = false
    private val kept by lazy(findKept)

    init {
        directory.mkdirs()
        val path = File.createTempFile("video", null, directory)
        file = RandomAccessFile(path, "rw")
        path.delete()
    }

    /** Bytes that came over the network, for measuring. */
    val bytesDownloaded: Long
        get() = lock.withLock { downloaded }

    val isComplete: Boolean
        get() = lock.withLock { length >= 0 && stored.cardinality() >= blocks }

    private val blocks: Int
        get() = if (length < 0) Int.MAX_VALUE else ((length + BLOCK - 1) / BLOCK).toInt()

    @Throws(IOException::class)
    fun size(): Long = lock.withLock {
        if (length < 0) kept?.let { length = it.length }
        while (length < 0) await(0, NEARBY)
        length
    }

    /**
     * Copies what is stored from [position], waiting for the first of it. [ahead] is how many
     * blocks to ask for past the one that is needed.
     */
    @Throws(IOException::class)
    fun read(position: Long, into: ByteArray, offset: Int, count: Int, ahead: Int = NEARBY): Int {
        if (count == 0) return 0
        lock.withLock {
            val block = (position / BLOCK).toInt()
            if (length < 0) kept?.let { length = it.length }
            while (!(length in 0..position) && !stored[block]) {
                if (!copyKept(block)) await(block, ahead)
            }
            if (length in 0..position) return -1
            if (ahead > NEARBY) extend(block, ahead)
            var end = stored.nextClearBit(block).toLong() * BLOCK
            if (length >= 0) end = minOf(end, length)
            val available = minOf(count.toLong(), end - position).toInt()
            file.seek(position)
            file.readFully(into, offset, available)
            return available
        }
    }

    /** Fetches the whole file in the background when it is no bigger than [limit]. */
    fun fill(limit: Long) {
        var block = 0
        while (lock.withLock { !closed && block < blocks && length >= 0 }) {
            lock.withLock { if (!closed) copyKept(block++) }
        }
        lock.withLock {
            if (closed || length !in 0..limit) return
            filling = true
            fillNext()
        }
    }

    private fun copyKept(block: Int): Boolean {
        val pieces = kept?.pieces.orEmpty()
        if (stored[block] || pieces.isEmpty() || length < 0) return stored[block]
        val start = block.toLong() * BLOCK
        val end = minOf(start + BLOCK, length)
        val bytes = ByteArray((end - start).toInt())
        var at = start
        try {
            while (at < end) {
                val piece = pieces.firstOrNull { at in it.position until it.end } ?: return false
                val count = (minOf(end, piece.end) - at).toInt()
                RandomAccessFile(piece.file, "r").use {
                    it.seek(at - piece.position)
                    it.readFully(bytes, (at - start).toInt(), count)
                }
                at += count
            }
        } catch (_: IOException) {
            return false
        }
        file.seek(start)
        file.write(bytes)
        stored.set(block)
        return true
    }

    private fun fillNext() {
        val first = stored.nextClearBit(0)
        if (first < blocks && runs.none { first in it.next until it.end }) start(first, blocks)
    }

    private fun extend(block: Int, ahead: Int) {
        val gap = stored.nextClearBit(block)
        if (gap >= blocks || gap - block > ahead / 2) return
        if (runs.any { gap in it.next until it.end }) return
        start(gap, gap + ahead)
    }

    private fun await(block: Int, ahead: Int) {
        if (closed) throw IOException("Closed")
        if (runs.none { block in it.next until it.end && block - it.next <= CATCH_UP }) {
            start(block, block + 1 + ahead)
        }
        val seen = failures
        try {
            changed.await()
        } catch (interrupt: InterruptedException) {
            throw InterruptedIOException().apply { initCause(interrupt) }
        }
        if (closed) throw IOException("Closed")
        val coming = stored[block] || runs.any { block in it.next until it.end }
        if (failures != seen && !coming) throw checkNotNull(failure)
    }

    private fun start(first: Int, end: Int) {
        val stop = stored.nextSetBit(first).takeIf { it >= 0 } ?: Int.MAX_VALUE
        val run = Run(first, minOf(end, stop, blocks))
        runs += run
        executor.execute { download(run) }
    }

    private fun download(run: Run) {
        try {
            val request =
                Request.Builder()
                    .url(url)
                    .header(
                        "Range",
                        "bytes=${run.first.toLong() * BLOCK}-${run.end.toLong() * BLOCK - 1}",
                    )
                    .build()
            val call = client.newCall(request)
            lock.withLock {
                if (closed) return
                run.call = call
            }
            call.execute().use { response ->
                val whole = response.code == 200
                if (!whole && response.code != 206) throw IOException("HTTP ${response.code}")
                val total =
                    if (whole) response.body.contentLength()
                    else response.header("Content-Range")?.substringAfterLast('/')?.toLongOrNull()
                if (total == null || total < 0) throw IOException("Unknown length")
                lock.withLock {
                    length = total
                    if (whole) run.next = 0
                    changed.signalAll()
                }
                val source = response.body.source()
                val buffer = ByteArray(BLOCK)
                while (run.next < minOf(run.end, blocks)) {
                    val start = run.next.toLong() * BLOCK
                    val size = minOf(BLOCK.toLong(), total - start).toInt()
                    source.readFully(buffer, size)
                    lock.withLock {
                        if (closed) return
                        downloaded += size
                        if (!stored[run.next]) {
                            file.seek(start)
                            file.write(buffer, 0, size)
                            stored.set(run.next)
                        }
                        run.next++
                        changed.signalAll()
                        if (!whole && stored[run.next]) return
                    }
                }
            }
        } catch (error: IOException) {
            lock.withLock {
                failures++
                failure = error
            }
        } finally {
            lock.withLock {
                runs -= run
                changed.signalAll()
                if (filling && !closed && failure == null) fillNext()
            }
        }
    }

    private fun okio.BufferedSource.readFully(into: ByteArray, count: Int) {
        var read = 0
        while (read < count) {
            val got = read(into, read, count - read)
            if (got < 0) throw IOException("The video ended early")
            read += got
        }
    }

    override fun close() {
        val calls = lock.withLock {
            if (closed) return
            closed = true
            file.close()
            changed.signalAll()
            runs.mapNotNull { it.call }
        }
        calls.forEach(Call::cancel)
    }

    companion object {
        const val BLOCK = 128 * 1024
        const val NEARBY = 1

        /** Enough for playback to keep one request open instead of paying for a trip per block. */
        const val STREAMING = 24

        /** Waiting for a run this far behind is quicker than asking again. */
        private const val CATCH_UP = 4
    }
}
