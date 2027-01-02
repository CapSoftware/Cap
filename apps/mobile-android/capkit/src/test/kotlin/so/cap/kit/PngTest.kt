package so.cap.kit

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import javax.imageio.ImageIO
import kotlin.random.Random
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PngTest {
    private val random = Random(7)

    private fun picture(width: Int, height: Int, alpha: Boolean): IntArray =
        IntArray(width * height) {
            val x = it % width
            val y = it / width
            val colour = if ((x / 9 + y / 7) % 3 == 0) random.nextInt() else x * y
            if (alpha) colour else colour or (0xFF shl 24)
        }

    private fun written(pixels: IntArray, width: Int, rows: Int, alpha: Boolean): ByteArray {
        val height = pixels.size / width
        val output = ByteArrayOutputStream()
        val writer = PngWriter(output, width, height, alpha)
        val depth = if (alpha) 4 else 3
        for (top in 0 until height step rows) {
            val count = minOf(rows, height - top)
            val bytes = ByteArray(count * width * depth)
            for (index in 0 until count * width) {
                val pixel = pixels[top * width + index]
                bytes[index * depth] = (pixel shr 16).toByte()
                bytes[index * depth + 1] = (pixel shr 8).toByte()
                bytes[index * depth + 2] = pixel.toByte()
                if (alpha) bytes[index * depth + 3] = (pixel ushr 24).toByte()
            }
            val last = top + count == height
            writer.write(PngWriter.pack(bytes, width, count, alpha, last, 3), last)
        }
        return output.toByteArray()
    }

    @Test
    fun stripsPackedApartMakeOnePictureOtherReadersAccept() {
        for (alpha in listOf(false, true)) {
            val pixels = picture(61, 130, alpha)
            val file = written(pixels, 61, 32, alpha)

            val image = checkNotNull(ImageIO.read(ByteArrayInputStream(file)))
            assertEquals(61 to 130, image.width to image.height)
            assertArrayEquals(pixels, image.getRGB(0, 0, 61, 130, null, 0, 61))
        }
    }

    @Test
    fun aPictureIsReadBackRowByRowWhoeverWroteIt() {
        val pixels = picture(61, 130, false)
        val image = java.awt.image.BufferedImage(61, 130, java.awt.image.BufferedImage.TYPE_INT_RGB)
        image.setRGB(0, 0, 61, 130, pixels, 0, 61)
        val theirs = ByteArrayOutputStream().also { ImageIO.write(image, "png", it) }.toByteArray()

        for (file in listOf(theirs, written(pixels, 61, 50, false))) {
            val reader = checkNotNull(PngReader.open(ByteArrayInputStream(file)))
            val read = IntArray(61 * 130)
            val piece = IntArray(61 * 40)
            var top = 0
            reader.use {
                while (true) {
                    val rows = it.read(piece, 40)
                    if (rows == 0) break
                    piece.copyInto(read, top * 61, 0, rows * 61)
                    top += rows
                }
            }
            assertEquals(130, top)
            assertArrayEquals(pixels, read)
        }
        assertNull(PngReader.open(ByteArrayInputStream("not a picture".toByteArray())))
    }

    @Test
    fun checksumsOfPiecesAddUpToTheChecksumOfTheWhole() {
        val bytes = random.nextBytes(200_000)
        fun adler(from: Int, to: Int) =
            java.util.zip.Adler32().apply { update(bytes, from, to - from) }.value

        assertEquals(
            adler(0, 200_000),
            PngWriter.combined(adler(0, 131_000), adler(131_000, 200_000), 69_000),
        )
    }
}
