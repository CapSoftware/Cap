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
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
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
import androidx.work.WorkManager
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import so.cap.kit.CaptionTrack
import so.cap.kit.CutList
import so.cap.kit.SpeechCatalogue
import so.cap.kit.StudioProject
import so.cap.kit.ZoomSegment
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.SpeechModels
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
    suggestZooms: Boolean,
    projects: StudioProjects,
    client: OkHttpClient,
    uploads: UploadCenter,
    toasts: ToastCenter,
    speechModels: SpeechModels,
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
    StudioSession(loaded, suggestZooms, projects, client, uploads, toasts, speechModels, onClose)
}

@OptIn(UnstableApi::class)
@kotlin.OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun StudioSession(
    initial: StudioProject,
    suggestZooms: Boolean,
    projects: StudioProjects,
    client: OkHttpClient,
    uploads: UploadCenter,
    toasts: ToastCenter,
    speechModels: SpeechModels,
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
    val speech = remember {
        StudioSpeech(initial.id, projects, WorkManager.getInstance(context.applicationContext))
    }
    LaunchedEffect(speech) { speech.follow() }
    val modelStatus by speechModels.status.collectAsState(SpeechModelStatus.Absent)
    val words = speech.analysis?.transcript?.words
    val captionTrack =
        remember(words, model.project.timeline) {
            words?.takeIf { it.isNotEmpty() }?.let { CaptionTrack(it, model.project.timeline) }
        }
    var reviewing by remember { mutableStateOf(false) }
    var tidyAfterAnalysis by remember { mutableStateOf(false) }
    LaunchedEffect(speech.state, speech.analysis) {
        if (tidyAfterAnalysis && !speech.working) {
            tidyAfterAnalysis = false
            reviewing = speech.analysis != null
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
            initial.recording.cameraDuration,
        )
    }
    DisposableEffect(preview) {
        model.playback = preview
        onDispose {
            model.playback = null
            preview.release()
        }
    }
    val find: suspend (report: (Float) -> Unit) -> List<ZoomSegment> = { report ->
        findZooms(projects.screen(initial.id), initial.recording.duration, report)
    }
    val suggest = { model.suggestZooms(find) }
    LaunchedEffect(Unit) { if (suggestZooms) model.suggestZoomsOnOpen(find) }
    val exports = remember { StudioExportModel(model) { saveToMovies(context, it) } }
    val save: (List<File>) -> Unit = { files ->
        scope.launch {
            val saved = exports.save(files) ?: return@launch
            when {
                saved.count == saved.total ->
                    toasts.show(resources.getString(R.string.export_saved))
                saved.total == 1 ->
                    toasts.show(
                        resources.getString(R.string.export_save_failed),
                        R.drawable.ic_warning,
                        Toast.Style.Error,
                    )
                else ->
                    toasts.show(
                        resources.getQuantityString(
                            R.plurals.export_saved_some,
                            saved.total,
                            saved.count,
                            saved.total,
                        ),
                        R.drawable.ic_warning,
                        Toast.Style.Error,
                    )
            }
        }
    }
    val export: (ExportAction) -> Unit = { action ->
        exports.start { aspects ->
            val project = model.project
            startStudioBatch(
                context,
                project,
                projects.screen(initial.id),
                camera,
                exports.quality,
                exports.motionBlur,
                captionTrack?.takeIf { model.project.captions.enabled },
                aspects.map { StudioBatchItem(it, projects.export(project, it)) },
                scope,
                onProgress = exports::progressed,
                onFinished = { result ->
                    exports.finished(
                        closing = result is StudioBatchResult.Done && action != ExportAction.SAVE
                    )
                    when (result) {
                        is StudioBatchResult.Failed ->
                            toasts.show(
                                resources.getString(result.message),
                                R.drawable.ic_warning,
                                Toast.Style.Error,
                            )
                        is StudioBatchResult.Done ->
                            when (action) {
                                ExportAction.UPLOAD -> {
                                    result.files.forEach {
                                        uploads.enqueue(Uri.fromFile(it), UploadSource.Files, null)
                                    }
                                    toasts.show(
                                        resources.getString(R.string.export_uploading),
                                        R.drawable.ic_arrow_upward,
                                    )
                                }
                                ExportAction.SHARE -> share(context, result.files)
                                ExportAction.SAVE -> save(result.files)
                            }
                    }
                },
            )
        }
    }
    StudioEditorScreen(
        model = model,
        filmstrip = preview.filmstrip,
        onClose = onClose,
        onSuggestZooms = suggest,
        onExport = exports::open,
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
        overlay =
            captionTrack
                ?.takeIf { model.project.captions.enabled && !model.isTrimming }
                ?.let { track ->
                    { modifier ->
                        CaptionPreview(
                            track,
                            model.project.captions.style,
                            model.outputTime,
                            modifier,
                        )
                    }
                },
        captions = { modifier ->
            CaptionsPanel(
                model = model,
                transcript = speech.analysis?.transcript,
                state = speech.state,
                modelStatus = modelStatus,
                modelBytes = speechModels.model.bytes,
                findsFillers =
                    speech.analysis?.transcript?.let { SpeechCatalogue.findsFillers(it.model) }
                        ?: speechModels.findsFillers,
                onTranscribe = speech::analyse,
                onCancel = speech::cancel,
                onDownloadModel = { scope.launch { speechModels.download() } },
                onUseMobileData = { speechModels.allowMobileData(true) },
                onTidy = {
                    if (speech.analysis == null) {
                        tidyAfterAnalysis = true
                        speech.analyse()
                    } else {
                        reviewing = true
                    }
                },
                modifier = modifier,
            )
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
    val analysis = speech.analysis
    if (reviewing && analysis != null) {
        val cuts =
            remember(analysis, model.timeline) {
                CutList.build(
                    model.timeline,
                    analysis.silences,
                    analysis.transcript
                        ?.takeIf { SpeechCatalogue.findsFillers(it.model) }
                        ?.words
                        .orEmpty(),
                    removeFillers = false,
                )
            }
        ModalBottomSheet(
            onDismissRequest = { reviewing = false },
            sheetState =
                rememberBottomSheetState(
                    SheetValue.Hidden,
                    setOf(SheetValue.Hidden, SheetValue.Expanded),
                ),
            containerColor = Color(0xFF1C1C1E),
        ) {
            CutReview(
                cuts = cuts,
                fillersUnavailable =
                    analysis.transcript?.let { !SpeechCatalogue.findsFillers(it.model) }
                        ?: !speechModels.findsFillers,
                onSeek = { model.seekSource(it) },
                onApply = {
                    model.applyCuts(it)
                    reviewing = false
                },
                modifier =
                    Modifier.windowInsetsPadding(WindowInsets.navigationBars)
                        .padding(bottom = 16.dp),
            )
        }
    }
    if (exports.isOpen) {
        ModalBottomSheet(
            onDismissRequest = exports::dismiss,
            sheetState =
                rememberBottomSheetState(
                    SheetValue.Hidden,
                    setOf(SheetValue.Hidden, SheetValue.Expanded),
                ),
            containerColor = Color(0xFF1C1C1E),
        ) {
            StudioExportContent(
                exports = exports,
                duration = formatDuration(model.timeline.outputDuration),
                onUpload = { export(ExportAction.UPLOAD) },
                onShare = { export(ExportAction.SHARE) },
                onSave = {
                    if (exports.unsaved.isEmpty()) export(ExportAction.SAVE)
                    else save(exports.unsaved)
                },
                modifier =
                    Modifier.windowInsetsPadding(WindowInsets.navigationBars)
                        .padding(bottom = 16.dp),
            )
        }
    }
}

private fun share(context: Context, files: List<File>) {
    val uris = files.map { FileProvider.getUriForFile(context, context.packageName + ".files", it) }
    context.startActivity(
        Intent.createChooser(shareIntent(uris), null).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    )
}

fun shareIntent(uris: List<Uri>): Intent =
    (if (uris.size == 1) Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uris[0])
        else
            Intent(Intent.ACTION_SEND_MULTIPLE)
                .putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(uris)))
        .setType("video/mp4")
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)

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
