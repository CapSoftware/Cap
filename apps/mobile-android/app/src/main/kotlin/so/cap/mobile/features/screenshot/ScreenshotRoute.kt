package so.cap.mobile.features.screenshot

import android.content.ContentResolver
import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import java.io.File
import java.io.IOException
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sqrt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.ScreenshotProject
import so.cap.mobile.R
import so.cap.mobile.app.MediaProbe
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadSource
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.studio.exportTextMeasurer

private sealed interface Opening {
    data object Reading : Opening

    data object Missing : Opening

    class Ready(
        val project: ScreenshotProject,
        val images: ScreenshotImages,
        val taste: ScreenshotTaste,
    ) : Opening
}

@Composable
fun ScreenshotRoute(
    id: String,
    projects: ScreenshotProjects,
    uploads: UploadCenter,
    toasts: ToastCenter,
    onClose: () -> Unit,
) {
    val context = LocalContext.current
    val preferences = remember(context) { ScreenshotPreferences(context) }
    val opening by
        produceState<Opening>(Opening.Reading, id) {
            value =
                withContext(Dispatchers.IO) {
                    val project = projects.load(id) ?: return@withContext Opening.Missing
                    val images =
                        ScreenshotImages.open(projects.source(id))
                            ?: return@withContext Opening.Missing
                    project.annotations.firstNotNullOfOrNull { it.maskType }?.let(images::cover)
                    Opening.Ready(project, images, preferences.taste)
                }
        }
    when (val found = opening) {
        Opening.Reading ->
            CapMediaTheme { Box(Modifier.fillMaxSize().background(CapTheme.colors.viewer)) }
        Opening.Missing -> MissingScreenshot(onClose)
        is Opening.Ready ->
            ScreenshotSession(found, preferences, projects, uploads, toasts, onClose)
    }
}

@Composable
private fun MissingScreenshot(onClose: () -> Unit) = CapMediaTheme {
    Column(
        Modifier.fillMaxSize()
            .background(CapTheme.colors.viewer)
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .padding(24.dp),
        Arrangement.spacedBy(20.dp, Alignment.CenterVertically),
        Alignment.CenterHorizontally,
    ) {
        Text(
            stringResource(R.string.screenshot_missing),
            color = CapTheme.colors.onCanvas,
            style = CapType.reading,
        )
        CapButton(stringResource(R.string.screenshot_close), onClose)
    }
}

// The same picture is written once, however many times it is copied, shared and saved.
private class ScreenshotFiles(
    private val context: Context,
    private val projects: ScreenshotProjects,
    private val images: ScreenshotImages,
    private val scope: CoroutineScope,
) {
    private var made: Triple<ScreenshotProject, ImageFormat, Deferred<File>>? = null

    fun file(project: ScreenshotProject, format: ImageFormat): Deferred<File> {
        made?.let { (madeOf, madeAs, file) ->
            if (madeOf == project && madeAs == format && !file.isCancelled) return file
        }
        val file =
            scope.async(Dispatchers.IO) {
                val export =
                    ScreenshotExport(context, project, images, projects.source(project.id))
                val kind = if (export.fitsJpeg) format else ImageFormat.PNG
                projects.export(project.id, kind.file).also { export.write(it, kind) }
            }
        made = Triple(project, format, file)
        return file
    }
}

@Composable
private fun ScreenshotSession(
    opened: Opening.Ready,
    preferences: ScreenshotPreferences,
    projects: ScreenshotProjects,
    uploads: UploadCenter,
    toasts: ToastCenter,
    onClose: () -> Unit,
) {
    val context = LocalContext.current
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    fun failed(message: Int) =
        toasts.show(resources.getString(message), R.drawable.ic_warning, Toast.Style.Error)
    val model = remember {
        val text = exportTextMeasurer(context)
        ScreenshotEditorModel(
            opened.project,
            opened.images.map,
            opened.taste,
            onChange = { projects.saveLater(it) { failed(R.string.studio_save_failed) } },
            onTaste = { preferences.taste = it },
            measureText = { mark, project -> wordsSize(text, mark, project) },
        )
    }
    val files = remember {
        ScreenshotFiles(
            context,
            projects,
            opened.images,
            CoroutineScope(
                scope.coroutineContext + SupervisorJob(scope.coroutineContext.job)
            ),
        )
    }
    var waiting by remember { mutableStateOf(false) }
    fun send(use: suspend (File) -> Unit) {
        if (waiting) return
        model.finishText()
        scope.launch {
            val slow = launch {
                delay(PATIENCE_MILLIS)
                waiting = true
            }
            val file =
                try {
                    files.file(model.project, model.taste.format).await()
                } catch (_: IOException) {
                    null
                } finally {
                    slow.cancel()
                    waiting = false
                }
            if (file == null) failed(R.string.screenshot_export_failed) else use(file)
        }
    }
    ScreenshotEditorScreen(
        model,
        opened.images,
        onClose = {
            model.finishText()
            onClose()
        },
        output =
            ScreenshotOutput(
                onCopy = { send { copyImage(context, it, toasts) } },
                onShare = { send { shareImage(context, it) } },
                onSave = {
                    send {
                        val saved = withContext(Dispatchers.IO) { saveImage(context, it) }
                        if (saved) toasts.show(resources.getString(R.string.screenshot_saved))
                        else failed(R.string.screenshot_save_failed)
                    }
                },
                onUpload = {
                    send {
                        uploads.enqueue(
                            it.shared(context),
                            UploadSource.Files,
                            null,
                            copyShareLink = true,
                        )
                        toasts.show(
                            resources.getString(R.string.screenshot_uploading),
                            R.drawable.ic_upload,
                        )
                    }
                },
                fitsJpeg =
                    remember(model.project.visible, model.project.background) {
                        ScreenshotExport(context, model.project, opened.images, null).fitsJpeg
                    },
                busy = waiting,
            ),
    )
}

fun importScreenshot(
    resolver: ContentResolver,
    projects: ScreenshotProjects,
    uri: Uri,
    session: Int,
): String? {
    val bitmap =
        try {
            ImageDecoder.decodeBitmap(ImageDecoder.createSource(resolver, uri)) { decoder, info, _
                ->
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                val scale = kept(info.size.width, info.size.height)
                if (scale < 1.0) {
                    decoder.setTargetSize(
                        max(1, (info.size.width * scale).roundToInt()),
                        max(1, (info.size.height * scale).roundToInt()),
                    )
                }
            }
        } catch (_: IOException) {
            return null
        }
    return try {
        projects
            .create(bitmap.width, bitmap.height, session = session) {
                bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)
            }
            .id
    } catch (_: IOException) {
        null
    } finally {
        bitmap.recycle()
    }
}

// A long page keeps its width. Scaled to the usual limit on its longest side it could not be read.
private fun kept(width: Int, height: Int): Double {
    val limit = MediaProbe.SCREENSHOT_PIXEL_LIMIT.toDouble()
    val long = height > limit && height > width * LONG_PAGE
    val side = limit / if (long) width else max(width, height)
    return min(1.0, min(side, sqrt(MOST_PIXELS / width / height)))
}

private const val PATIENCE_MILLIS = 250L
private const val LONG_PAGE = 2.6
private const val MOST_PIXELS = 40_000_000.0
