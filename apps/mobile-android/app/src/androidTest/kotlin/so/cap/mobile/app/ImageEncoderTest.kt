package so.cap.mobile.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.media.ExifInterface
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import kotlin.random.Random
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.FreshAppState

@RunWith(AndroidJUnit4::class)
class ImageEncoderTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private fun blocks(width: Int, height: Int): Bitmap {
        val image = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(image)
        val paint = Paint()
        for (index in 0 until 64) {
            paint.color = Color.rgb(index % 4 * 85, index % 7 * 42, index % 5 * 63)
            val left = (index * 37 % width).toFloat()
            val top = (index * 53 % height).toFloat()
            canvas.drawRect(left, top, left + width / 3f, top + height / 5f, paint)
        }
        return image
    }

    private fun noise(size: Int): Bitmap {
        val random = Random(42)
        val pixels =
            IntArray(size * size) {
                Color.rgb(random.nextInt(256), random.nextInt(256), random.nextInt(256))
            }
        return Bitmap.createBitmap(pixels, size, size, Bitmap.Config.ARGB_8888)
    }

    private fun Bitmap.encoded(format: Bitmap.CompressFormat, quality: Int = 100): ByteArray =
        ByteArrayOutputStream().use {
            compress(format, quality, it)
            it.toByteArray()
        }

    private fun bounds(data: ByteArray): BitmapFactory.Options =
        BitmapFactory.Options().apply {
            inJustDecodeBounds = true
            BitmapFactory.decodeByteArray(data, 0, data.size, this)
        }

    @Test
    fun theLadderMatchesIos() {
        assertEquals(1_048_576, ImageEncoder.UPLOAD_BYTE_LIMIT)
        assertEquals(listOf(86, 78, 68, 56, 45), ImageEncoder.QUALITIES)
    }

    @Test
    fun encodesUploadsAsSmallJpegsWithoutMetadata() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val file = context.cacheDir.resolve("located.jpg")
        file.writeBytes(blocks(4000, 3000).encoded(Bitmap.CompressFormat.JPEG))
        ExifInterface(file.absolutePath).apply {
            setAttribute(ExifInterface.TAG_GPS_LATITUDE, "51/1,30/1,0/1")
            setAttribute(ExifInterface.TAG_GPS_LATITUDE_REF, "N")
            saveAttributes()
        }
        val source = file.readBytes()
        file.delete()
        assertNotNull(
            ExifInterface(ByteArrayInputStream(source)).getAttribute(ExifInterface.TAG_GPS_LATITUDE)
        )

        val encoded = ImageEncoder.encodeForUpload(source)

        assertEquals("image/jpeg", encoded.contentType)
        assertEquals("image.jpg", encoded.fileName)
        assertTrue(encoded.data.size <= ImageEncoder.UPLOAD_BYTE_LIMIT)
        assertArrayEquals(
            byteArrayOf(0xFF.toByte(), 0xD8.toByte(), 0xFF.toByte()),
            encoded.data.copyOf(3),
        )
        assertNull(
            ExifInterface(ByteArrayInputStream(encoded.data))
                .getAttribute(ExifInterface.TAG_GPS_LATITUDE)
        )
        val decoded = bounds(encoded.data)
        assertEquals(1024, decoded.outWidth)
        assertEquals(768, decoded.outHeight)
    }

    @Test
    fun keepsTheFirstQualityThatFits() {
        val source = noise(1024).encoded(Bitmap.CompressFormat.PNG)
        val image = checkNotNull(ImageEncoder.downsample(source, 1024))
        val ladder = ImageEncoder.QUALITIES.map { ImageEncoder.jpeg(image, it) }
        assertTrue(ladder.zipWithNext().all { (higher, lower) -> higher.size > lower.size })

        val encoded = ImageEncoder.encodeForUpload(source, byteLimit = ladder[2].size)

        assertArrayEquals(ladder[2], encoded.data)
    }

    @Test
    fun halvesThePixelSizeWhenNoQualityFits() {
        val source = noise(1024).encoded(Bitmap.CompressFormat.PNG)
        val full = checkNotNull(ImageEncoder.downsample(source, 1024))
        val smallestFull = ImageEncoder.jpeg(full, ImageEncoder.QUALITIES.last())
        val half = checkNotNull(ImageEncoder.downsample(source, 512))
        val bestHalf = ImageEncoder.jpeg(half, ImageEncoder.QUALITIES.first())
        assertTrue(bestHalf.size < smallestFull.size)

        val encoded = ImageEncoder.encodeForUpload(source, byteLimit = bestHalf.size)

        assertArrayEquals(bestHalf, encoded.data)
        assertEquals(512, bounds(encoded.data).outWidth)
    }

    @Test
    fun givesUpWhenHalfSizeStillDoesNotFit() {
        val source = noise(1024).encoded(Bitmap.CompressFormat.PNG)

        val failure =
            assertThrows(ImageEncodingException::class.java) {
                ImageEncoder.encodeForUpload(source, byteLimit = 1)
            }

        assertEquals("That image is too large. Choose a smaller one.", failure.description)
    }

    @Test
    fun rejectsNonImages() {
        val failure =
            assertThrows(ImageEncodingException::class.java) {
                ImageEncoder.encodeForUpload("not an image".toByteArray())
            }

        assertEquals("That image couldn't be read. Choose another one.", failure.description)
    }
}
