package so.cap.mobile.features.screenshot

import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentResolver
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.CircularProgressIndicator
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
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.core.content.FileProvider
import java.io.File
import java.io.IOException
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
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
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.EditorAction
import so.cap.mobile.features.studio.EditorLoad
import so.cap.mobile.features.studio.EditorMessage
import so.cap.mobile.features.studio.EditorOpening

private class Opened(val project: ScreenshotProject, val images: ScreenshotImages)

private class Rendered(val file: File, val width: Int, val height: Int)

@Composable
fun ScreenshotRoute(
    id: String,
    projects: ScreenshotProjects,
    uploads: UploadCenter,
    toasts: ToastCenter,
    onClose: () -> Unit,
) {
    val opened by
        produceState<EditorLoad<Opened>>(EditorLoad.Loading, id) {
            val found =
                withContext(Dispatchers.IO) {
                    val project = projects.load(id) ?: return@withContext null
                    val source =
                        BitmapFactory.decodeFile(projects.source(id).path)
                            ?: return@withContext null
                    Opened(project, ScreenshotImages.of(source))
                }
            value = if (found == null) EditorLoad.Missing else EditorLoad.Ready(found)
        }
    val state = opened
    if (state !is EditorLoad.Ready) {
        val missing = state == EditorLoad.Missing
        EditorOpening(
            stringResource(R.string.screenshot_title),
            stringResource(
                if (missing) R.string.screenshot_missing else R.string.screenshot_loading
            ),
            missing,
            onClose,
        )
        return
    }
    val loaded = state.item

    ScreenshotSession(loaded, projects, uploads, toasts, onClose)
}

@Composable
private fun ScreenshotSession(
    opened: Opened,
    projects: ScreenshotProjects,
    uploads: UploadCenter,
    toasts: ToastCenter,
    onClose: () -> Unit,
) {
    val context = LocalContext.current
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    val text = rememberTextMeasurer()
    val model = remember {
        ScreenshotEditorModel(
            opened.project,
            { next ->
                projects.saveLater(next) {
                    toasts.show(
                        resources.getString(R.string.studio_save_failed),
                        CapIcons.Warning,
                        Toast.Style.Error,
                    )
                }
            },
            { textSize(text, it) },
        )
    }
    var rendering by remember { mutableStateOf(false) }
    var rendered by remember { mutableStateOf<Rendered?>(null) }
    var showOutput by remember { mutableStateOf(false) }
    val prepare: () -> Unit = {
        if (!rendering) {
            rendering = true
            rendered = null
            showOutput = true
            scope.launch {
                val project = model.project
                val file = projects.export(project.id)
                val result =
                    withContext(Dispatchers.Default) {
                        val bitmap = renderScreenshot(context, project, opened.images)
                        try {
                            file.outputStream().use {
                                bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)
                            }
                            Rendered(file, bitmap.width, bitmap.height)
                        } catch (_: IOException) {
                            null
                        }
                    }
                rendering = false
                if (showOutput) rendered = result
            }
        }
    }
    val current = rendered
    ScreenshotEditorScreen(
        model = model,
        images = opened.images,
        onClose = onClose,
        onDone = prepare,
        sharePanel =
            if (!showOutput) null
            else {
                {
                    when {
                        rendering ->
                            Column(
                                Modifier.fillMaxWidth(),
                                horizontalAlignment = Alignment.CenterHorizontally,
                            ) {
                                CircularProgressIndicator(color = CapTheme.colors.link)
                                EditorMessage(stringResource(R.string.screenshot_preparing))
                            }
                        current == null ->
                            Column(Modifier.fillMaxWidth()) {
                                EditorMessage(stringResource(R.string.screenshot_export_failed))
                                EditorAction(
                                    stringResource(R.string.editor_retry),
                                    prepare,
                                    Modifier.fillMaxWidth(),
                                    background = CapTheme.colors.action,
                                )
                                EditorAction(
                                    stringResource(R.string.screenshot_back_to_editor),
                                    { showOutput = false },
                                    Modifier.fillMaxWidth(),
                                    foreground = CapTheme.colors.link,
                                )
                            }
                        else -> {
                            val uri =
                                FileProvider.getUriForFile(
                                    context,
                                    context.packageName + ".files",
                                    current.file,
                                )
                            ScreenshotShareContent(
                                width = current.width,
                                height = current.height,
                                onCopy = { copy(context, uri, toasts) },
                                onShare = { share(context, uri) },
                                onSave = {
                                    scope.launch {
                                        val saved =
                                            withContext(Dispatchers.IO) {
                                                saveToPictures(context, current.file)
                                            }
                                        if (saved) {
                                            toasts.show(
                                                resources.getString(R.string.screenshot_saved)
                                            )
                                        } else {
                                            toasts.show(
                                                resources.getString(
                                                    R.string.screenshot_save_failed
                                                ),
                                                CapIcons.Warning,
                                                Toast.Style.Error,
                                            )
                                        }
                                    }
                                },
                                onUpload = {
                                    uploads.enqueue(
                                        uri,
                                        UploadSource.Files,
                                        null,
                                        copyShareLink = true,
                                    )
                                    toasts.show(
                                        resources.getString(R.string.screenshot_uploading),
                                        CapIcons.ArrowUp,
                                    )
                                    showOutput = false
                                    rendered = null
                                },
                            )
                        }
                    }
                }
            },
        onKeepEditing = {
            showOutput = false
            rendered = null
        },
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
                val longest = max(info.size.width, info.size.height)
                if (longest > MediaProbe.SCREENSHOT_PIXEL_LIMIT) {
                    val scale = MediaProbe.SCREENSHOT_PIXEL_LIMIT.toDouble() / longest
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

private fun copy(context: Context, uri: Uri, toasts: ToastCenter) {
    context
        .getSystemService(ClipboardManager::class.java)
        .setPrimaryClip(
            ClipData.newUri(
                context.contentResolver,
                context.getString(R.string.screenshot_title),
                uri,
            )
        )
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        toasts.show(context.getString(R.string.screenshot_copied), CapIcons.Copy)
    }
}

private fun share(context: Context, uri: Uri) {
    context.startActivity(
        Intent.createChooser(
                Intent(Intent.ACTION_SEND)
                    .setType(PNG)
                    .putExtra(Intent.EXTRA_STREAM, uri)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    .apply { clipData = ClipData.newRawUri(null, uri) },
                null,
            )
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    )
}

private fun saveToPictures(context: Context, file: File): Boolean {
    val resolver = context.contentResolver
    val values =
        ContentValues().apply {
            put(MediaStore.Images.Media.DISPLAY_NAME, file.name)
            put(MediaStore.Images.Media.MIME_TYPE, PNG)
            put(MediaStore.Images.Media.RELATIVE_PATH, Environment.DIRECTORY_PICTURES + "/Cap")
            put(MediaStore.Images.Media.IS_PENDING, 1)
        }
    val uri =
        resolver.insert(
            MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY),
            values,
        ) ?: return false
    return try {
        resolver.openOutputStream(uri)?.use { output ->
            file.inputStream().use { it.copyTo(output) }
        } ?: throw IOException("No output stream")
        resolver.update(
            uri,
            ContentValues().apply { put(MediaStore.Images.Media.IS_PENDING, 0) },
            null,
            null,
        )
        true
    } catch (_: IOException) {
        resolver.delete(uri, null, null)
        false
    }
}

private const val PNG = "image/png"
