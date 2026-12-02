package so.cap.mobile.features.studio

import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import androidx.annotation.OptIn
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface
import androidx.media3.ui.compose.SURFACE_TYPE_TEXTURE_VIEW
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import so.cap.kit.StudioProject
import so.cap.mobile.R
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadSource
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.edit.EditorPreview

enum class ExportAction {
    UPLOAD,
    SHARE,
    SAVE,
}

@Composable
fun StudioRoute(
    projectId: String,
    projects: StudioProjects,
    client: OkHttpClient,
    uploads: UploadCenter,
    toasts: ToastCenter,
    onClose: () -> Unit,
) {
    val project by
        produceState<StudioProject?>(null, projectId) {
            val found = withContext(Dispatchers.IO) { projects.load(projectId) }
            if (found == null) onClose() else value = found
        }
    val loaded = project
    if (loaded == null) {
        CapTheme(darkTheme = true) {
            Box(
                Modifier.fillMaxSize().background(Color.Black),
                contentAlignment = Alignment.Center,
            ) {
                CircularProgressIndicator(color = Color.White)
            }
        }
        return
    }
    StudioSession(loaded, projects, client, uploads, toasts, onClose)
}

@OptIn(UnstableApi::class)
@kotlin.OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun StudioSession(
    initial: StudioProject,
    projects: StudioProjects,
    client: OkHttpClient,
    uploads: UploadCenter,
    toasts: ToastCenter,
    onClose: () -> Unit,
) {
    val context = LocalContext.current
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    val model = remember {
        StudioEditorModel(initial, scope) { next ->
            projects.saveLater(next) {
                toasts.show(
                    resources.getString(R.string.studio_save_failed),
                    R.drawable.ic_warning,
                    Toast.Style.Error,
                )
            }
        }
    }
    val camera = projects.camera(initial.id).takeIf { initial.recording.camera != null }
    val preview = remember {
        EditorPreview(
            context,
            client,
            Uri.fromFile(projects.screen(initial.id)).toString(),
            model,
            initial.recording.duration,
            camera?.let { Uri.fromFile(it).toString() },
            initial.recording.cameraOffset,
        )
    }
    DisposableEffect(preview) {
        model.playback = preview
        onDispose {
            model.playback = null
            preview.release()
        }
    }
    var exportOpen by remember { mutableStateOf(false) }
    var quality by remember { mutableStateOf(ExportQuality.FULL_HD) }
    var format by remember { mutableStateOf(ExportFormat.ORIGINAL) }
    var progress by remember { mutableStateOf<ExportProgress?>(null) }
    var running by remember { mutableStateOf<StudioBatch?>(null) }
    val export: (ExportAction) -> Unit = { action ->
        model.pause()
        val project = model.project
        val aspects = format.aspects
        progress = ExportProgress(aspects, 0, 0f)
        running =
            startStudioBatch(
                context,
                project,
                projects.screen(initial.id),
                camera,
                quality,
                aspects.map { StudioBatchItem(it, projects.export(project, it)) },
                scope,
                onProgress = { index, fraction ->
                    progress = ExportProgress(aspects, index, fraction)
                },
                onFinished = { result ->
                    running = null
                    progress = null
                    when (result) {
                        is StudioBatchResult.Failed ->
                            toasts.show(
                                resources.getString(result.message),
                                R.drawable.ic_warning,
                                Toast.Style.Error,
                            )
                        is StudioBatchResult.Done -> {
                            exportOpen = false
                            deliver(context, action, result.files, uploads, toasts, scope)
                        }
                    }
                },
            )
    }
    StudioEditorScreen(
        model = model,
        filmstrip = preview.filmstrip,
        onClose = onClose,
        onExport = {
            model.pause()
            format = ExportFormat.of(model.reframe)
            exportOpen = true
        },
        camera =
            preview.cameraPlayer
                ?.takeIf { preview.cameraShown }
                ?.let { player ->
                    { modifier ->
                        PlayerSurface(
                            player = player,
                            modifier = modifier,
                            surfaceType = SURFACE_TYPE_TEXTURE_VIEW,
                        )
                    }
                },
        screen = { modifier ->
            Box(modifier) {
                PlayerSurface(player = preview.player, modifier = Modifier.fillMaxSize())
                if (model.isTrimming) {
                    PlayerSurface(
                        player = preview.sourcePlayer,
                        modifier = Modifier.fillMaxSize(),
                        surfaceType = SURFACE_TYPE_TEXTURE_VIEW,
                    )
                }
            }
        },
    )
    if (exportOpen) {
        ModalBottomSheet(
            onDismissRequest = {
                running?.cancel()
                running = null
                progress = null
                exportOpen = false
            },
            sheetState =
                rememberBottomSheetState(
                    SheetValue.Hidden,
                    setOf(SheetValue.Hidden, SheetValue.Expanded),
                ),
            containerColor = Color(0xFF1C1C1E),
        ) {
            StudioExportContent(
                quality = quality,
                format = format,
                progress = progress,
                duration = formatDuration(model.timeline.outputDuration),
                onQuality = { quality = it },
                onFormat = {
                    format = it
                    if (it != ExportFormat.ALL) model.showReframe(it.aspects.single())
                },
                onUpload = { export(ExportAction.UPLOAD) }.takeIf { format != ExportFormat.ALL },
                onShare = { export(ExportAction.SHARE) },
                onSave = { export(ExportAction.SAVE) },
                onCancel = {
                    running?.cancel()
                    running = null
                    progress = null
                },
                modifier =
                    Modifier.windowInsetsPadding(WindowInsets.navigationBars)
                        .padding(bottom = 16.dp),
            )
        }
    }
}

private fun deliver(
    context: Context,
    action: ExportAction,
    files: List<File>,
    uploads: UploadCenter,
    toasts: ToastCenter,
    scope: CoroutineScope,
) {
    when (action) {
        ExportAction.UPLOAD -> {
            files.forEach { uploads.enqueue(Uri.fromFile(it), UploadSource.Files, null) }
            toasts.show(context.getString(R.string.export_uploading), R.drawable.ic_arrow_upward)
        }
        ExportAction.SHARE -> {
            val uris = files.map {
                FileProvider.getUriForFile(context, context.packageName + ".files", it)
            }
            val send =
                if (uris.size == 1)
                    Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uris[0])
                else
                    Intent(Intent.ACTION_SEND_MULTIPLE)
                        .putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(uris))
            context.startActivity(
                Intent.createChooser(
                        send.setType("video/mp4").addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION),
                        null,
                    )
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        }
        ExportAction.SAVE ->
            scope.launch {
                val saved =
                    withContext(Dispatchers.IO) {
                        files.map { saveToMovies(context, it) }.all { it }
                    }
                if (saved) toasts.show(context.getString(R.string.export_saved))
                else
                    toasts.show(
                        context.getString(R.string.export_save_failed),
                        R.drawable.ic_warning,
                        Toast.Style.Error,
                    )
            }
    }
}

private fun saveToMovies(context: Context, file: File): Boolean {
    val resolver = context.contentResolver
    val values =
        ContentValues().apply {
            put(MediaStore.Video.Media.DISPLAY_NAME, file.name)
            put(MediaStore.Video.Media.MIME_TYPE, "video/mp4")
            put(MediaStore.Video.Media.RELATIVE_PATH, Environment.DIRECTORY_MOVIES + "/Cap")
            put(MediaStore.Video.Media.IS_PENDING, 1)
        }
    val uri =
        resolver.insert(
            MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY),
            values,
        ) ?: return false
    return try {
        resolver.openOutputStream(uri)?.use { output ->
            file.inputStream().use { it.copyTo(output) }
        } ?: throw IOException("No output stream")
        resolver.update(
            uri,
            ContentValues().apply { put(MediaStore.Video.Media.IS_PENDING, 0) },
            null,
            null,
        )
        true
    } catch (_: IOException) {
        resolver.delete(uri, null, null)
        false
    }
}

private fun formatDuration(seconds: Double): String {
    val total = seconds.toInt()
    return "%d:%02d".format(total / 60, total % 60)
}
