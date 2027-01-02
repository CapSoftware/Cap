package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import androidx.core.graphics.createBitmap
import java.io.File
import kotlin.random.Random
import so.cap.kit.StudioRect
import so.cap.mobile.features.studio.Picture
import so.cap.mobile.features.studio.PictureFormat

internal const val LIST_WIDTH = 540
internal const val LIST_HEIGHT = 1080
internal const val LIST_ROW = 90

/** Rows of a contacts screen: a face, a name and a phone number. */
internal fun drawList(into: Bitmap, random: Random) {
    val canvas = Canvas(into)
    canvas.drawColor(Color.WHITE)
    val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    for (top in 0 until into.height step LIST_ROW) {
        paint.color = Color.rgb(random.nextInt(200), random.nextInt(200), random.nextInt(200))
        canvas.drawCircle(60f, top + LIST_ROW / 2f, 28f, paint)
        paint.color = Color.BLACK
        paint.textSize = 30f
        canvas.drawText("Person ${random.nextInt(100, 999)}", 120f, top + 40f, paint)
        paint.color = Color.DKGRAY
        paint.textSize = 24f
        canvas.drawText("0${random.nextLong(7_000_000_000, 7_999_999_999)}", 120f, top + 74f, paint)
    }
}

/** A recording of a list [rows] long, [scroll] pixels up at each second of it. */
internal fun listVideo(out: File, rows: Int, seconds: Int, scroll: (Double) -> Int) {
    val page = createBitmap(LIST_WIDTH, rows * LIST_ROW).also { drawList(it, Random(3)) }
    val times = List(seconds * 30) { it * 1_000_000L / 30 }
    var picture: Picture? = null
    drawnVideo(
        out,
        PictureFormat(LIST_WIDTH, LIST_HEIGHT, 8_000_000, 30),
        times,
        seconds * 1_000_000L,
    ) { canvas, frame ->
        val shown = picture ?: canvas.upload(page).also { picture = it }
        val top = -scroll(times[frame] / 1_000_000.0).toDouble()
        val at = StudioRect(0.0, top, page.width.toDouble(), page.height.toDouble())
        canvas.draw(shown, at, opaque = true)
    }
}
