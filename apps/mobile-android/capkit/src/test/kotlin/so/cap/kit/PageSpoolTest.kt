package so.cap.kit

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import javax.imageio.ImageIO
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class PageSpoolTest {
    @get:Rule val folder = TemporaryFolder()

    /** A frame whose pixels hold their row and column, on rows a little longer than the picture. */
    private fun frame(width: Int, rows: Int, first: Int = 0): ByteBuffer {
        val padded = width + PADDING
        val frame = ByteBuffer.allocateDirect(rows * padded * 4).order(ByteOrder.LITTLE_ENDIAN)
        for (row in 0 until rows) {
            for (x in 0 until padded) frame.putInt((first + row) shl 8 or x)
        }
        return frame
    }

    private fun rows(spool: PageSpool, top: Int, end: Int): List<Int> {
        val pixels = spool.rgb(top, end - top)
        fun at(index: Int) = pixels[index].toInt() and 0xFF
        return (0 until end - top).map { row ->
            for (x in 0 until spool.width) assertEquals(x, at((row * spool.width + x) * 3))
            at(row * spool.width * 3 + 1) or (at(row * spool.width * 3 + 2) shl 8)
        }
    }

    @Test
    fun rowsComeBackInPageOrderWithTheLatestOnTop() {
        val file = folder.newFile("page")
        val frame = frame(8, 10)
        val spool = PageSpool(file, 8)

        spool.write(PageCopy(0, 4, 0), frame, 0, ROW)
        spool.write(PageCopy(5, 3, -3), frame, 0, ROW)
        spool.write(PageCopy(9, 1, 1), frame, 0, ROW)

        assertEquals(listOf(5, 6, 7, 0, 9, 2, 3), rows(spool, -3, 4))
        assertThrows(IOException::class.java) { spool.rgb(-4, 4) }
        spool.close()
        assertFalse(file.exists())
    }

    @Test
    fun clearingStartsAnotherPage() {
        val spool = PageSpool(folder.newFile("page"), 8)
        spool.write(PageCopy(0, 10, 0), frame(8, 10), 0, ROW)

        spool.clear()
        spool.write(PageCopy(0, 2, 0), frame(8, 10, first = 40), 0, ROW)

        assertEquals(listOf(40, 41), rows(spool, 0, 2))
        assertThrows(IOException::class.java) { spool.rgb(2, 1) }
        spool.close()
    }

    @Test
    fun aPageOfTensOfThousandsOfRowsBecomesOnePicture() = runTest {
        val spool = PageSpool(folder.newFile("page"), 8)
        for (part in 0 until 60) {
            val copy = PageCopy(0, 500, part * 500 - 6_000)
            spool.write(copy, frame(8, 500, first = part * 500), 0, ROW)
        }

        val out = ByteArrayOutputStream()
        spool.save(-6_000, 24_000, out)

        val image = ImageIO.read(ByteArrayInputStream(out.toByteArray()))
        assertEquals(8 to 30_000, image.width to image.height)
        val wrong =
            (0 until 30_000).filter { row ->
                image.getRGB(7, row) and 0xFFFFFF !=
                    (7 shl 16 or (row and 0xFF shl 8) or (row shr 8))
            }
        assertEquals(emptyList<Int>(), wrong)
        spool.close()
    }

    private companion object {
        const val PADDING = 4
        const val ROW = 48
    }
}
