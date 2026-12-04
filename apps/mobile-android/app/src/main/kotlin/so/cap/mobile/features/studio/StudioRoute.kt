package so.cap.mobile.features.studio

import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import androidx.annotation.OptIn
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.core.content.FileProvider
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface
import androidx.media3.ui.compose.SURFACE_TYPE_TEXTURE_VIEW
import androidx.work.WorkManager
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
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
import so.cap.mobile.app.UploadJob
import so.cap.mobile.app.UploadPhase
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
    val captionTimeline = model.project.timeline
    val captionTrack =
        remember(words, captionTimeline.sourceDuration, captionTimeline.clips) {
            words?.takeIf { it.isNotEmpty() }?.let { CaptionTrack(it, captionTimeline) }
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
    DisposableEffect(exports) {
        onDispose { exports.cancel() }
    }
    val beginExport = {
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
                    when (result) {
                        is StudioBatchResult.Failed -> {
                            exports.failed()
                            toasts.show(
                                resources.getString(result.message),
                                R.drawable.ic_warning,
                                Toast.Style.Error,
                            )
                        }
                        is StudioBatchResult.Done -> exports.finished(result.files)
                    }
                },
            )
        }
    }
    val saveExports: (List<File>) -> Unit = { toSave ->
        scope.launch {
            val saved = exports.save(toSave) ?: return@launch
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
    val deliverExport: (ExportAction) -> Unit = { action ->
        val files = exports.files
        when (action) {
            ExportAction.UPLOAD ->
                files.singleOrNull()?.let {
                    deliver(context, action, it, uploads, toasts, scope)
                }
            ExportAction.SHARE -> if (files.isNotEmpty()) share(context, files)
            ExportAction.SAVE ->
                saveExports(if (exports.unsaved.isEmpty()) files else exports.unsaved)
        }
    }
    StudioEditorScreen(
        model = model,
        filmstrip = preview.filmstrip,
        onClose = onClose,
        onSuggestZooms = suggest,
        onExport = exports::open,
        export = exports,
        exportContent = { modifier ->
            StudioExportContent(
                exports = exports,
                duration = formatDuration(model.timeline.outputDuration),
                onExport = beginExport,
                onUpload = { deliverExport(ExportAction.UPLOAD) },
                onShare = { deliverExport(ExportAction.SHARE) },
                onSave = { deliverExport(ExportAction.SAVE) },
                modifier = modifier,
            )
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
                onTranscribe = speech::analyse,
                onCancel = speech::cancel,
                onDownloadModel = { scope.launch { speechModels.download() } },
                onUseMobileData = { speechModels.allowMobileData(true) },
                modifier = modifier,
            )
        },
        cleanup = { modifier ->
            val analysis = speech.analysis
            val cutTimeline = model.timeline
            val cuts =
                remember(analysis, cutTimeline.sourceDuration, cutTimeline.clips) {
                    analysis?.let {
                        CutList.build(
                            cutTimeline,
                            it.silences,
                            it.transcript
                                ?.takeIf { transcript ->
                                    SpeechCatalogue.findsFillers(transcript.model)
                                }
                                ?.words
                                .orEmpty(),
                            removeFillers = true,
                        )
                    }
                }
            CleanupPanel(
                cuts = cuts,
                fillersUnavailable =
                    analysis?.transcript?.let { !SpeechCatalogue.findsFillers(it.model) }
                        ?: !speechModels.findsFillers,
                state = speech.state,
                modelStatus = modelStatus,
                modelBytes = speechModels.model.bytes,
                onTranscribe = speech::analyse,
                onCancel = speech::cancel,
                onDownloadModel = { scope.launch { speechModels.download() } },
                onUseMobileData = { speechModels.allowMobileData(true) },
                onSeek = { model.seekSource(it) },
                onApply = model::applyCuts,
                onClose = model::closePanel,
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
}

private fun deliver(
    context: Context,
    action: ExportAction,
    file: File,
    uploads: UploadCenter,
    toasts: ToastCenter,
    scope: CoroutineScope,
) {
    when (action) {
        ExportAction.UPLOAD -> {
            val existing = uploads.jobs.toSet()
            uploads.enqueue(Uri.fromFile(file), UploadSource.Files, null)
            copyUploadLinkWhenReady(context, uploads, existing, toasts, scope)
            toasts.show(context.getString(R.string.export_uploading), R.drawable.ic_arrow_upward)
        }
        ExportAction.SHARE -> {
            val uri = FileProvider.getUriForFile(context, context.packageName + ".files", file)
            context.startActivity(
                Intent.createChooser(
                        Intent(Intent.ACTION_SEND)
                            .setType("video/mp4")
                            .putExtra(Intent.EXTRA_STREAM, uri)
                            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION),
                        null,
                    )
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        }
        ExportAction.SAVE ->
            scope.launch {
                val saved = withContext(Dispatchers.IO) { saveToMovies(context, file) }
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

private fun copyUploadLinkWhenReady(
    context: Context,
    uploads: UploadCenter,
    existing: Set<UploadJob>,
    toasts: ToastCenter,
    scope: CoroutineScope,
) {
    val job = uploads.jobs.firstOrNull { it !in existing } ?: return
    scope.launch {
        val created = snapshotFlow {
            job.shareUrl to job.phase
        }
            .first { (url, phase) -> url != null || phase is UploadPhase.Failed }
        val url = created.first ?: return@launch
        val clipboard = context.getSystemService(ClipboardManager::class.java) ?: return@launch
        clipboard.setPrimaryClip(
            ClipData.newPlainText(context.getString(R.string.cap_link_clip_label), url)
        )
        toasts.show(context.getString(R.string.cap_link_copied), R.drawable.ic_link)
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
