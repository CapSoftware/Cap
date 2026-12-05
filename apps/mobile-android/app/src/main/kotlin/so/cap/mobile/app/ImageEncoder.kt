package so.cap.mobile.app

import android.graphics.Bitmap
import android.graphics.ImageDecoder
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.nio.ByteBuffer
import kotlin.math.max
import kotlin.math.roundToInt
import so.cap.kit.EncodedImage

class ImageEncodingException(val description: String) : Exception(description)

object ImageEncoder {
    const val UPLOAD_BYTE_LIMIT = 1024 * 1024
    const val UNREADABLE = "That image couldn't be read. Choose another one."
    const val TOO_LARGE = "That image is too large. Choose a smaller one."
    val QUALITIES = listOf(86, 78, 68, 56, 45)

    fun encodeForUpload(
        data: ByteArray,
        maxPixelSize: Int = 1024,
        byteLimit: Int = UPLOAD_BYTE_LIMIT,
        fileName: String = "image.jpg",
    ): EncodedImage {
        val image = downsample(data, maxPixelSize) ?: throw ImageEncodingException(UNREADABLE)
        try {
            for (quality in QUALITIES) {
                val jpeg = jpeg(image, quality)
                if (jpeg.size <= byteLimit) return EncodedImage(jpeg, "image/jpeg", fileName)
            }
        } finally {
            image.recycle()
        }
        if (maxPixelSize > 512) {
            return encodeForUpload(data, maxPixelSize / 2, byteLimit, fileName)
        }
        throw ImageEncodingException(TOO_LARGE)
    }

    fun downsample(data: ByteArray, maxPixelSize: Int): Bitmap? =
        try {
            ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(data))) {
                decoder,
                info,
                _ ->
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                val width = info.size.width
                val height = info.size.height
                val longest = max(width, height)
                if (longest > maxPixelSize) {
                    val scale = maxPixelSize.toDouble() / longest
                    decoder.setTargetSize(
                        max(1, (width * scale).roundToInt()),
                        max(1, (height * scale).roundToInt()),
                    )
                }
            }
        } catch (_: IOException) {
            null
        }

    fun jpeg(image: Bitmap, quality: Int): ByteArray =
        ByteArrayOutputStream().use { output ->
            image.compress(Bitmap.CompressFormat.JPEG, quality, output)
            output.toByteArray()
        }
}
