package so.cap.mobile.app

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import androidx.core.graphics.createBitmap
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test

class DecodedFrameTest {
    private val undrawn = plain(Color.rgb(1, 134, 3))
    private val drawn = plain(Color.WHITE)

    @Test
    fun aFrameHandedOverBeforeItIsDrawnIsReadAgain() {
        val frames = ArrayDeque(listOf(undrawn, undrawn, drawn))
        assertSame(drawn, decodedFrame { frames.removeFirst() })
    }

    @Test
    fun aGreenScreenIsStillShownInTheEnd() {
        assertSame(undrawn, decodedFrame { undrawn })
    }

    @Test
    fun aPlainScreenOrAGreenOneWithSomethingOnItIsReadOnce() {
        val green = plain(Color.rgb(1, 134, 3))
        Canvas(green).drawRect(0f, 60f, 48f, 96f, Paint().apply { color = Color.BLACK })
        for (frame in listOf(drawn, plain(Color.BLACK), plain(Color.GREEN), green)) {
            var reads = 0
            decodedFrame {
                reads++
                frame
            }
            assertEquals(1, reads)
        }
    }

    private fun plain(color: Int): Bitmap = createBitmap(48, 96).apply { eraseColor(color) }
}
