package so.cap.mobile.features.screenshot

import android.content.ContentResolver
import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.fadeIn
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
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.retain.retain
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleStartEffect
import java.io.File
import java.io.IOException
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.ScreenshotLooks
import so.cap.kit.ScreenshotProject
import so.cap.mobile.R
import so.cap.mobile.app.MediaProbe
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadSource
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.studio.exportTextMeasurer

private sealed interface Opening {
    data object Reading : Opening

    data object Missing : Opening

    class Ready(val model: ScreenshotEditorModel, val images: ScreenshotImages) : Opening
}

@Composable
fun ScreenshotRoute(
    id: String,
    projects: ScreenshotProjects,
    uploads: UploadCenter,
    toasts: ToastCenter,
    onClose: () -> Unit,
) {
    val app = LocalContext.current.applicationContext
    // Kept while a Cap or a recording covers the page, so the edit is still there on the way back.
    var opening by retain { mutableStateOf<Opening>(Opening.Reading) }
    LaunchedEffect(id) {
        val project = withContext(Dispatchers.IO) { projects.load(id) }
        if (project == null) opening = Opening.Missing
        else if (opening !is Opening.Ready) {
            opening =
                withContext(Dispatchers.IO) {
                    val images =
                        ScreenshotImages.open(projects.source(id))
                            ?: return@withContext Opening.Missing
                    project.annotations.firstNotNullOfOrNull { it.maskType }?.let(images::cover)
                    Opening.Ready(screenshotModel(app, project, images, projects, toasts), images)
                }
        }
    }
    CapMediaTheme {
        Box(Modifier.fillMaxSize().background(CapTheme.colors.viewer)) {
            val found = opening
            AnimatedVisibility(
                found != Opening.Reading,
                enter = fadeIn(CapMotion.smooth()),
                exit = ExitTransition.None,
            ) {
                if (found is Opening.Ready)
                    ScreenshotSession(
                        found.model,
                        found.images,
                        projects,
                        uploads,
                        toasts,
                        onClose,
                    )
                else MissingScreenshot(onClose)
            }
        }
    }
}

private fun screenshotModel(
    app: Context,
    project: ScreenshotProject,
    images: ScreenshotImages,
    projects: ScreenshotProjects,
    toasts: ToastCenter,
): ScreenshotEditorModel {
    val preferences = ScreenshotPreferences(app)
    val text = exportTextMeasurer(app)
    return ScreenshotEditorModel(
        project,
        images.map,
        preferences.taste,
        onChange = {
            projects.saveLater(it) { toasts.failed(app.getString(R.string.studio_save_failed)) }
        },
        onTaste = { preferences.taste = it },
        measureText = { mark, edited -> wordsSize(text, mark, edited) },
    )
}

private fun ToastCenter.failed(message: String) = show(message, CapIcons.Warning, Toast.Style.Error)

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

// The same picture is written once, however many times it is copied, shared and saved. It is
// written as soon as the hand rests, so by the time Share is tapped there is only a sheet to open.
private class ScreenshotFiles(
    private val context: Context,
    private val projects: ScreenshotProjects,
    private val images: ScreenshotImages,
) {
    private class Made(
        val project: ScreenshotProject,
        val format: ImageFormat,
        val file: Deferred<File>,
    ) {
        var sent = false
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var made: Made? = null

    suspend fun send(project: ScreenshotProject, format: ImageFormat): File =
        make(project, format).also { it.sent = true }.file.await()

    fun prepare(project: ScreenshotProject, format: ImageFormat) {
        val visible = project.visible
        if (visible.width * visible.height <= PREPARED_PIXELS) make(project, format)
    }

    private var covered: ScreenshotProject? = null

    /** Leaves a small picture of it as it is now, for the places that offer to carry on. */
    fun cover(project: ScreenshotProject) {
        if (project == covered) return
        covered = project
        scope.launch {
            try {
                projects.saveCover(project.id, screenshotCover(context, project, images))
            } catch (_: IOException) {}
        }
    }

    fun forget() {
        val old = made ?: return
        made = null
        if (old.sent) return
        old.file.cancel()
        scope.launch {
            old.file.join()
            if (!old.file.isCancelled) old.file.await().parentFile?.deleteRecursively()
        }
    }

    private fun make(project: ScreenshotProject, format: ImageFormat): Made {
        made?.let {
            if (it.project == project && it.format == format && !it.file.isCancelled) return it
        }
        forget()
        val file = scope.async {
            val export = ScreenshotExport(context, project, images, projects.source(project.id))
            val kind = if (export.fitsJpeg) format else ImageFormat.PNG
            val file = projects.export(project.id, kind.file)
            try {
                export.write(file, kind)
            } catch (stopped: CancellationException) {
                file.parentFile?.deleteRecursively()
                throw stopped
            }
            file
        }
        return Made(project, format, file).also { made = it }
    }
}

@Composable
private fun ScreenshotSession(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    projects: ScreenshotProjects,
    uploads: UploadCenter,
    toasts: ToastCenter,
    onClose: () -> Unit,
) {
    val context = LocalContext.current
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    fun failed(message: Int) = toasts.failed(resources.getString(message))
    val files = remember { ScreenshotFiles(context, projects, images) }
    LifecycleStartEffect(files) { onStopOrDispose { files.cover(model.finished) } }
    DisposableEffect(files) { onDispose { files.forget() } }
    LaunchedEffect(files) {
        snapshotFlow {
            if (model.busy || model.editingText != null) null
            else model.finished to model.taste.format
        }
            .collectLatest { rested ->
                if (rested == null) return@collectLatest
                delay(REST_MILLIS)
                files.prepare(rested.first, rested.second)
            }
    }
    // Read ahead, so the first look at the frames has nothing to wait for.
    LaunchedEffect(images) {
        val project = model.project
        withContext(Dispatchers.Default) {
            images.small
            ScreenshotLooks.all(
                    project.visibleTrack,
                    images.map.palette,
                    project.background.device,
                )
                .forEach { project.copy(background = it.background).wallpaper(context) }
        }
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
                    files.send(model.project, model.taste.format)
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
        images,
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
                        val sent = model.finished
                        uploads.enqueue(
                            it.shared(context),
                            UploadSource.Files,
                            null,
                            copyShareLink = true,
                            title = resources.takenTitle(projects.takenAt(model.project.id)),
                        )
                        withContext(Dispatchers.IO) {
                            try {
                                projects.markUploaded(sent)
                            } catch (_: IOException) {}
                        }
                        toasts.show(
                            resources.getString(R.string.screenshot_uploading),
                            CapIcons.Upload,
                        )
                    }
                },
                fitsJpeg = {
                    ScreenshotExport(context, model.project, images, null).fitsJpeg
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
                val scale = MediaProbe.imageScale(info.size.width, info.size.height)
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

private const val PATIENCE_MILLIS = 250L
private const val REST_MILLIS = 80L
private const val PREPARED_PIXELS = 12_000_000.0
