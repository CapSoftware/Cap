package so.cap.mobile.features.studio

import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.io.File
import java.nio.ByteBuffer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class WholeCopyTest {
    @get:Rule val folder = TemporaryFolder()

    private fun box(type: String, vararg parts: ByteArray): ByteArray {
        val out = ByteArrayOutputStream()
        DataOutputStream(out).run {
            writeInt(8 + parts.sumOf { it.size })
            writeBytes(type)
            parts.forEach(::write)
        }
        return out.toByteArray()
    }

    private fun ints(vararg values: Int) =
        ByteBuffer.allocate(values.size * 4).also { values.forEach(it::putInt) }.array()

    private fun index(chunks: ByteArray) =
        box(
            "moov",
            box("mvhd", ints(0)),
            box("trak", box("mdia", box("minf", box("stbl", box("stsz", ints(0)), chunks)))),
        )

    private val first = "first chunk".toByteArray()
    private val second = "and the second".toByteArray()

    private fun copy(file: ByteArray): ByteArray? {
        val from = folder.newFile().apply { writeBytes(file) }
        val to = folder.newFile()
        val copied =
            from.inputStream().channel.use { input ->
                to.outputStream().channel.use { output -> copyIndexFirst(input, output) {} }
            }
        if (!copied) assertEquals(0L, to.length())
        return to.takeIf { copied }?.let(File::readBytes)
    }

    private fun recorded(chunks: (Int, Int) -> ByteArray): ByteArray {
        val head = box("ftyp", "isom".toByteArray()) + box("free", ByteArray(40))
        val at = head.size + 8
        return head + box("mdat", first, second) + index(chunks(at, at + first.size))
    }

    @Test
    fun theIndexMovesToTheFrontAndStillPointsAtItsData() {
        val copied = checkNotNull(copy(recorded { a, b -> box("stco", ints(0, 2, a, b)) }))
        val text = copied.toString(Charsets.ISO_8859_1)

        assertTrue(text.indexOf("moov") < text.indexOf("mdat"))
        assertFalse("free" in text)
        val table = ByteBuffer.wrap(copied, text.indexOf("stco") + 12, 8)
        for (chunk in listOf(first, second)) {
            val at = table.getInt()
            assertArrayEquals(chunk, copied.copyOfRange(at, at + chunk.size))
        }
    }

    @Test
    fun longPlacesAreMovedToo() {
        val copied = checkNotNull(copy(recorded { a, b -> box("co64", ints(0, 2, 0, a, 0, b)) }))
        val table =
            ByteBuffer.wrap(copied, copied.toString(Charsets.ISO_8859_1).indexOf("co64") + 12, 16)
        for (chunk in listOf(first, second)) {
            val at = table.getLong().toInt()
            assertArrayEquals(chunk, copied.copyOfRange(at, at + chunk.size))
        }
    }

    @Test
    fun aFileLaidOutAnotherWayIsLeftAlone() {
        val whole = recorded { a, b -> box("stco", ints(0, 2, a, b)) }
        assertEquals(null, copy(whole.copyOf(whole.size - 3)))
        assertEquals(null, copy(whole + box("moof", ints(0))))
        assertEquals(null, copy(whole.copyOf(60)))
        assertEquals(null, copy(recorded { _, b -> box("stco", ints(0, 2, 4, b)) }))
        assertEquals(null, copy(ByteArray(0)))
    }
}
