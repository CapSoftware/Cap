package so.cap.mobile.features.studio

import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import androidx.annotation.OptIn
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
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
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface
import androidx.media3.ui.compose.SURFACE_TYPE_TEXTURE_VIEW
import androidx.work.WorkManager
import java.io.File
import java.io.IOException
import kotlin.math.max
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import so.cap.kit.CaptionTrack
import so.cap.kit.StudioProject
import so.cap.kit.UndoHistory
import so.cap.kit.ZoomSegment
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadSource
import so.cap.mobile.designsystem.CapIcons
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
    speechModels: SpeechModels,
    onClose: () -> Unit,
) {
    val project by
        produceState<EditorLoad<StudioProject>>(EditorLoad.Loading, projectId) {
            val found = withContext(Dispatchers.IO) { projects.load(projectId) }
            value = if (found == null) EditorLoad.Missing else EditorLoad.Ready(found)
        }
    val state = project
    if (state !is EditorLoad.Ready) {
        val missing = state == EditorLoad.Missing
        EditorOpening(
            stringResource(R.string.recorder_mode_studio_short),
            stringResource(if (missing) R.string.studio_missing else R.string.studio_opening),
            missing,
            onClose,
        )
        return
    }
    val loaded = state.item

    StudioSession(loaded, projects, client, uploads, toasts, speechModels, onClose)
}

@OptIn(UnstableApi::class)
@Composable
private fun StudioSession(
    initial: StudioProject,
    projects: StudioProjects,
    client: OkHttpClient,
    uploads: UploadCenter,
    toasts: ToastCenter,
    speechModels: SpeechModels,
    onClose: () -> Unit,
) {
    ContentMark("studio")
    val context = LocalContext.current
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    var saveFailed by remember { mutableStateOf(false) }
    var latest by remember { mutableStateOf(initial) }
    fun save(next: StudioProject) {
        latest = next
        saveFailed = false
        projects.saveLater(next) {
            scope.launch {
                if (latest == next) saveFailed = true
            }
        }
    }
    val model = remember { StudioEditorModel(initial, scope, ::save) }
    var exportFailure by remember { mutableStateOf<String?>(null) }

    val speech = remember {
        StudioSpeech(initial.id, projects, WorkManager.getInstance(context.applicationContext))
    }
    LaunchedEffect(speech) { speech.follow() }
    LaunchedEffect(speech.analysis) { model.quietParts = speech.analysis?.silences.orEmpty() }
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
            .apply { hidden = initial.hidden }
    }
    val frames = remember {
        PausedFrames(
            projects.screen(initial.id),
            camera,
            initial.recording.cameraOffset,
            initial.recording.cameraDuration,
            STILL_LONG_EDGE,
            scope,
        )
    }
    DisposableEffect(preview) {
        model.playback = PausedPreview(preview, frames)
        onDispose {
            model.playback = null
            preview.release()
        }
    }
    val screenFile = remember { projects.screen(initial.id) }
    val hide = remember { HideModel(model, recordedFrames(screenFile), scope) }
    val covered = remember { HideStills(scope) }
    val hidden = model.project.hidden
    LaunchedEffect(hidden) {
        hide.follow()
        preview.hidden = withContext(Dispatchers.IO) { hidden.onWholeFrames(screenFile) }
    }
    LaunchedEffect(frames.screenStill) { hide.look(frames.screenStill) }
    LaunchedEffect(frames.screenStill, hidden) { covered.show(frames.screenStill, hidden) }
    val find: suspend (report: (Float) -> Unit) -> List<ZoomSegment> = { report ->
        findZooms(projects.screen(initial.id), initial.recording.duration, report)
    }
    val suggest = { model.suggestZooms(find) }
    LaunchedEffect(Unit) { model.suggestZoomsOnOpen(find) }
    val exports = remember { StudioExportModel(model) { saveToMovies(context, it) } }
    val studioExports = remember {
        (context.applicationContext as CapApplication).services.studioExports
    }
    LifecycleStartEffect(studioExports) {
        studioExports.watch(initial.id)
        onStopOrDispose { studioExports.unwatch(initial.id) }
    }
    LaunchedEffect(studioExports) {
        studioExports.state.collect { state ->
            if (state?.request?.project?.id != initial.id) return@collect
            when (state) {
                is StudioExportState.Running -> {
                    exports.follow(state.request, studioExports::cancel)
                    exports.progressed(state.index, state.fraction, state.remaining)
                }
                is StudioExportState.Finished -> {
                    exports.follow(state.request, studioExports::cancel)
                    studioExports.seen()
                    when (val result = state.result) {
                        is StudioBatchResult.Failed -> {
                            exportFailure = resources.getString(result.message)
                            exports.failed()
                            toasts.show(
                                resources.getString(result.message),
                                CapIcons.Warning,
                                Toast.Style.Error,
                            )
                        }
                        is StudioBatchResult.Done -> exports.finished(result.files)
                    }
                }
            }
        }
    }
    val beginExport = {
        exportFailure = null
        exports.start { aspects ->
            var begun: StudioExportHandle? = null
            val beginning = scope.launch {
                hide.followed()
                begun =
                    studioExports.start(
                        StudioExportRequest(
                            model.project,
                            aspects,
                            exports.quality,
                            exports.motionBlur,
                        ),
                        captionTrack?.takeIf { model.project.captions.enabled },
                    )
            }
            StudioExportHandle {
                beginning.cancel()
                begun?.cancel()
            }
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
                        CapIcons.Warning,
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
                        CapIcons.Warning,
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
    val stills by
        produceState(StudioStills.NONE, frames) {
            snapshotFlow { covered.shown to frames.cameraFrame }
                .filter { it.first != null }
                .collectLatest { (screen, camera) -> value = StudioStills.of(screen, camera) }
        }
    val thumbnails = remember { StudioThumbnails(projects.screen(initial.id), scope) }
    val cameraPlayer = preview.cameraPlayer?.takeIf { preview.cameraShown }
    StudioEditorScreen(
        model = model,
        export = exports,
        picture =
            StudioPicture(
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
                        PausedStill(covered.shown.takeUnless { model.isPlaying })
                    }
                },
                camera =
                    cameraPlayer?.let { player ->
                        { modifier ->
                            BoxWithConstraints(modifier, contentAlignment = Alignment.Center) {
                                val track = initial.recording.camera
                                val aspect = track?.let { it.width.toFloat() / it.height } ?: 1f
                                val width = max(maxWidth.value, maxHeight.value * aspect)
                                PlayerSurface(
                                    player = player,
                                    modifier = Modifier.requiredSize(width.dp, (width / aspect).dp),
                                    surfaceType = SURFACE_TYPE_TEXTURE_VIEW,
                                )
                                PausedStill(frames.cameraFrame.takeUnless { model.isPlaying })
                            }
                        }
                    },
                captions =
                    captionTrack
                        ?.takeIf { model.project.captions.enabled && !model.isTrimming }
                        ?.let { StageCaptions(it, model.project.captions) { model.outputTime } },
                stills = stills,
                frameAt = thumbnails::at,
            ),
        slots =
            StudioSlots(
                timeline = { modifier ->
                    StudioTimeline(
                        model = model,
                        big = true,
                        modifier = modifier.padding(horizontal = 20.dp),
                    )
                },
                words = { modifier ->
                    WordsTray(model, speech, speechModels, modelStatus, scope, modifier)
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
                        modifier =
                            modifier
                                .verticalScroll(rememberScrollState())
                                .padding(horizontal = 20.dp),
                    )
                },
                export = { modifier ->
                    StudioExportContent(
                        exports = exports,
                        duration = formatDuration(model.timeline.outputDuration),
                        onExport = beginExport,
                        failure = exportFailure,
                        onUpload = { deliverExport(ExportAction.UPLOAD) },
                        onShare = { deliverExport(ExportAction.SHARE) },
                        onSave = { deliverExport(ExportAction.SAVE) },
                        modifier = modifier,
                    )
                },
                hide = { modifier -> HideRow(model, hide, modifier) },
                stage = { frame, _ -> HideStage(model, hide, frame) },
            ),
        onClose = onClose,
        onSuggestZooms = suggest,
        onExport = {
            exportFailure = null
            exports.open()
        },
        onRetrySave =
            if (saveFailed) {
                { save(latest) }
            } else null,
    )
}

@Composable
private fun WordsTray(
    model: StudioEditorModel,
    speech: StudioSpeech,
    speechModels: SpeechModels,
    modelStatus: SpeechModelStatus,
    scope: CoroutineScope,
    modifier: Modifier,
) {
    val analysis = speech.analysis
    val timeline = model.timeline
    val cuts =
        remember(analysis, timeline.sourceDuration, timeline.clips) {
            analysis?.let { cleanupCuts(it, timeline) }
        }
    var applied by remember { mutableStateOf<Pair<UndoHistory<StudioProject>, Double>?>(null) }
    val result = applied?.takeIf { it.first === model.history }
    val inset = modifier.verticalScroll(rememberScrollState()).padding(horizontal = 20.dp)
    if (result != null) {
        Column(inset) {
            EditorMessage(
                stringResource(R.string.cuts_applied),
                stringResource(R.string.cuts_applied_detail, formatDuration(result.second)),
            )
            EditorAction(
                stringResource(R.string.studio_undo),
                model::undo,
                Modifier.fillMaxWidth(),
                foreground = CapTheme.colors.link,
            )
        }
        return
    }
    CleanupPanel(
        cuts = cuts,
        fillersUnavailable = false,
        state = speech.state,
        modelStatus = modelStatus,
        modelBytes = speechModels.model.bytes,
        onTranscribe = speech::analyse,
        onCancel = speech::cancel,
        onDownloadModel = { scope.launch { speechModels.download() } },
        onUseMobileData = { speechModels.allowMobileData(true) },
        onPlay = { model.playSource(it.start, it.end) },
        onApply = { selected ->
            val before = model.timeline.outputDuration
            model.applyCuts(selected)
            val removed = before - model.timeline.outputDuration
            if (removed > 0) applied = model.history to removed
        },
        previewing = model.isPlaying,
        onStopPreview = model::pause,
        onClose = {
            model.pause()
            model.closePanel()
        },
        modifier = inset,
    )
}

private const val STILL_LONG_EDGE = 1280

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
            uploads.enqueue(Uri.fromFile(file), UploadSource.Files, null, copyShareLink = true)
            toasts.show(context.getString(R.string.export_uploading), CapIcons.ArrowUp)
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
                        CapIcons.Warning,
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
