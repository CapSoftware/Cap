package so.cap.mobile

import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import androidx.annotation.OptIn
import androidx.core.graphics.createBitmap
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.transformer.Composition
import androidx.media3.transformer.DefaultEncoderFactory
import androidx.media3.transformer.EditedMediaItem
import androidx.media3.transformer.EditedMediaItemSequence
import androidx.media3.transformer.ExportException
import androidx.media3.transformer.ExportResult
import androidx.media3.transformer.Transformer
import androidx.media3.transformer.VideoEncoderSettings
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import so.cap.mobile.features.studio.StudioEncoderFactory

@OptIn(UnstableApi::class)
fun solidVideo(
    context: Context,
    name: String,
    width: Int,
    height: Int,
    stretches: List<Pair<Int, Long>>,
): File {
    val items = stretches.mapIndexed { index, (colour, millis) ->
        val file = File(context.cacheDir, "$name-$index.png")
        val image = createBitmap(width, height)
        image.eraseColor(colour)
        file.outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        EditedMediaItem.Builder(
                MediaItem.Builder().setUri(Uri.fromFile(file)).setImageDurationMs(millis).build()
            )
            .setFrameRate(30)
            .build()
    }
    val out = File(context.cacheDir, "$name.mp4").apply { delete() }
    val done = CompletableDeferred<ExportException?>()
    InstrumentationRegistry.getInstrumentation().runOnMainSync {
        Transformer.Builder(context)
            .setVideoMimeType(MimeTypes.VIDEO_H264)
            .setEncoderFactory(
                StudioEncoderFactory(
                    DefaultEncoderFactory.Builder(context)
                        .setRequestedVideoEncoderSettings(
                            VideoEncoderSettings.Builder().setiFrameIntervalSeconds(1f).build()
                        )
                        .build()
                )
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
                            .addItems(items)
                            .build()
                    )
                    .build(),
                out.path,
            )
    }
    runBlocking { done.await() }?.let { throw it }
    return out
}
