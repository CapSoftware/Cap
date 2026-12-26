package so.cap.kit

import com.sun.net.httpserver.HttpServer
import java.io.File
import java.io.IOException
import java.net.InetSocketAddress
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread
import okhttp3.OkHttpClient
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class RemoteBytesTest {
    @get:Rule val folder = TemporaryFolder()

    private val block = RemoteBytes.BLOCK
    private val video = ByteArray(block * 9 + 1234) { (it * 31 + it / 7).toByte() }
    private val ranges = CopyOnWriteArrayList<String>()
    private val executor = Executors.newCachedThreadPool()
    private val refuses = AtomicBoolean(false)
    private val ignoresRanges = AtomicBoolean(false)

    @Volatile private var hold: CountDownLatch? = null

    private val server =
        HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply {
            executor = this@RemoteBytesTest.executor
            createContext("/") { exchange ->
                val range = exchange.requestHeaders.getFirst("Range")
                ranges += range
                hold?.await()
                if (refuses.get()) {
                    exchange.sendResponseHeaders(503, -1)
                } else if (ignoresRanges.get()) {
                    exchange.sendResponseHeaders(200, video.size.toLong())
                    exchange.responseBody.write(video)
                } else {
                    val (from, to) = range.removePrefix("bytes=").split('-').map(String::toInt)
                    val end = minOf(to, video.size - 1)
                    exchange.responseHeaders.add("Content-Range", "bytes $from-$end/${video.size}")
                    exchange.sendResponseHeaders(206, (end - from + 1).toLong())
                    exchange.responseBody.write(video, from, end - from + 1)
                }
                exchange.close()
            }
            start()
        }

    private fun open(kept: RemoteBytes.Kept? = null) =
        RemoteBytes(
            OkHttpClient(),
            "http://127.0.0.1:${server.address.port}/video.mp4",
            folder.root,
            executor,
        ) {
            kept
        }

    private fun piece(from: Int, to: Int) =
        RemoteBytes.Piece(
            from.toLong(),
            (to - from).toLong(),
            folder.newFile().apply { writeBytes(video.copyOfRange(from, to)) },
        )

    @After
    fun stop() {
        hold?.countDown()
        server.stop(0)
        executor.shutdownNow()
    }

    private fun RemoteBytes.take(position: Int, count: Int, ahead: Int = RemoteBytes.NEARBY) =
        ByteArray(count).also { buffer ->
            var read = 0
            while (read < count) {
                read += read((position + read).toLong(), buffer, read, count - read, ahead)
            }
        }

    @Test
    fun readsAnywhereAndAsksForEachBlockOnce() {
        open().use { bytes ->
            val middle = block * 4 + 100
            assertArrayEquals(
                video.copyOfRange(middle, middle + 5000),
                bytes.take(middle, 5000),
            )
            assertEquals(video.size.toLong(), bytes.size())
            repeat(3) { bytes.take(middle, 5000) }

            assertEquals(listOf("bytes=${block * 4}-${block * 6 - 1}"), ranges)
        }
    }

    @Test
    fun endsWhereTheFileEnds() {
        open().use { bytes ->
            val buffer = ByteArray(5000)
            assertEquals(1234, bytes.read((block * 9).toLong(), buffer, 0, 5000))
            assertEquals(-1, bytes.read(video.size.toLong(), buffer, 0, 1))
        }
    }

    @Test
    fun aStreamingReaderNeverDownloadsTwice() {
        open().use { bytes ->
            assertArrayEquals(video, bytes.take(0, video.size, RemoteBytes.STREAMING))

            assertTrue(bytes.isComplete)
            assertEquals(video.size.toLong(), bytes.bytesDownloaded)
        }
    }

    @Test
    fun fillingFetchesOnlyWhatIsMissing() {
        open().use { bytes ->
            bytes.take(0, 10)
            bytes.fill(limit = 1000)
            assertEquals(1, ranges.size)

            bytes.fill(limit = Long.MAX_VALUE)
            bytes.take(0, video.size)

            assertTrue(bytes.isComplete)
            assertEquals(video.size.toLong(), bytes.bytesDownloaded)
        }
    }

    @Test
    fun whatIsKeptElsewhereIsNotDownloaded() {
        val pieces = listOf(piece(0, block + 10), piece(block + 10, block * 3 + 5))
        val bytes = open(RemoteBytes.Kept(video.size.toLong(), pieces))

        assertEquals(video.size.toLong(), bytes.size())
        assertArrayEquals(video.copyOfRange(100, block * 3), bytes.take(100, block * 3 - 100))
        assertEquals(emptyList<String>(), ranges)

        assertArrayEquals(
            video.copyOfRange(block * 3, block * 3 + 50),
            bytes.take(block * 3, 50),
        )
        assertEquals(1, ranges.size)
        bytes.close()
    }

    @Test
    fun aKeptPieceThatIsGoneIsDownloadedAfterAll() {
        val gone = piece(0, block * 2).also { it.file.delete() }
        val bytes = open(RemoteBytes.Kept(video.size.toLong(), listOf(gone)))

        assertArrayEquals(video.copyOfRange(0, 50), bytes.take(0, 50))
        bytes.close()
    }

    @Test
    fun aServerWithoutRangesStillWorks() {
        ignoresRanges.set(true)
        open().use { bytes ->
            val middle = block * 3
            assertArrayEquals(video.copyOfRange(middle, middle + 10), bytes.take(middle, 10))
        }
    }

    @Test
    fun aFailureIsReportedAndTheNextReadTriesAgain() {
        refuses.set(true)
        open().use { bytes ->
            assertThrows(IOException::class.java) { bytes.take(0, 10) }
            refuses.set(false)
            assertArrayEquals(video.copyOf(10), bytes.take(0, 10))
        }
    }

    @Test
    fun closingWakesAReaderThatIsWaiting() {
        hold = CountDownLatch(1)
        val bytes = open()
        var refused = false
        val reader = thread {
            try {
                bytes.take(0, 10)
            } catch (_: IOException) {
                refused = true
            }
        }
        bytes.close()
        reader.join()
        assertTrue(refused)
    }

    @Test
    fun nothingIsLeftOnDisk() {
        open().use { it.take(0, 10) }
        assertFalse(folder.root.listFiles().orEmpty().any(File::isFile))
    }
}
