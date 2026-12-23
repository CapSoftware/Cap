package so.cap.mobile

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.net.Uri
import androidx.core.graphics.createBitmap
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.effect.Crop
import androidx.media3.effect.MatrixTransformation
import androidx.media3.transformer.Composition
import androidx.media3.transformer.DefaultEncoderFactory
import androidx.media3.transformer.EditedMediaItem
import androidx.media3.transformer.EditedMediaItemSequence
import androidx.media3.transformer.Effects
import androidx.media3.transformer.ExportException
import androidx.media3.transformer.ExportResult
import androidx.media3.transformer.Transformer
import androidx.media3.transformer.VideoEncoderSettings
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlin.random.Random
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking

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
@UnstableApi
internal fun listVideo(
    context: Context,
    out: File,
    rows: Int,
    seconds: Int,
    scroll: (Double) -> Int,
) {
    val page = createBitmap(LIST_WIDTH, rows * LIST_ROW).also { drawList(it, Random(3)) }
    val image = File(context.cacheDir, "page.png")
    image.outputStream().use { page.compress(Bitmap.CompressFormat.PNG, 100, it) }
    val move = MatrixTransformation { timeUs ->
        Matrix().apply { setTranslate(0f, 2f * scroll(timeUs / 1_000_000.0) / page.height) }
    }
    val item =
        EditedMediaItem.Builder(
                MediaItem.Builder()
                    .setUri(Uri.fromFile(image))
                    .setImageDurationMs(seconds * 1000L)
                    .build()
            )
            .setFrameRate(30)
            .setEffects(
                Effects(
                    emptyList(),
                    listOf(move, Crop(-1f, 1f, 1f - 2f * LIST_HEIGHT / page.height, 1f)),
                )
            )
            .build()
    val done = CompletableDeferred<ExportException?>()
    InstrumentationRegistry.getInstrumentation().runOnMainSync {
        Transformer.Builder(context)
            .setVideoMimeType(MimeTypes.VIDEO_H264)
            .setEncoderFactory(
                DefaultEncoderFactory.Builder(context)
                    .setRequestedVideoEncoderSettings(
                        VideoEncoderSettings.Builder()
                            .setBitrate(8_000_000)
                            .setiFrameIntervalSeconds(1f)
                            .build()
                    )
                    .build()
            )
            .addListener(
                object : Transformer.Listener {
                    override fun onCompleted(composition: Composition, result: ExportResult) {
                        done.complete(null)
                    }

                    override fun onError(
                        composition: Composition,
                        result: ExportResult,
                        exception: ExportException,
                    ) {
                        done.complete(exception)
                    }
                }
            )
            .build()
            .start(
                Composition.Builder(
                        EditedMediaItemSequence.Builder(setOf(C.TRACK_TYPE_VIDEO))
                            .addItem(item)
                            .build()
                    )
                    .build(),
                out.path,
            )
    }
    runBlocking { done.await() }?.let { throw it }
    image.delete()
}
