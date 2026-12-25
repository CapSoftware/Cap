package so.cap.mobile.features.studio

import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.net.Uri
import androidx.activity.compose.LocalActivity
import androidx.annotation.OptIn
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.retain.RetainObserver
import androidx.compose.runtime.retain.retain
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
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
import java.io.FileOutputStream
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import so.cap.kit.CaptionTrack
import so.cap.kit.ExportSize
import so.cap.kit.SafeUrl
import so.cap.kit.SocialAspect
import so.cap.kit.SpokenWord
import so.cap.kit.StudioLayout
import so.cap.kit.StudioProject
import so.cap.kit.ZoomSegment
import so.cap.kit.fixedWith
import so.cap.kit.reframed
import so.cap.mobile.CapApplication
import so.cap.mobile.LocalFirstFrame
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
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.capGrown
import so.cap.mobile.designsystem.isArriving
import so.cap.mobile.features.edit.EditorPreview
import so.cap.mobile.features.home.copyLink
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.saveInMovies

/** An edit lasts until its page is closed. A Cap or a recording can cover the page meanwhile. */
private class StudioEdit(
    val opened: StudioProject,
    val opening: OpeningPicture?,
    val justMade: Boolean,
    private val projects: StudioProjects,
    app: Context,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var latest = opened

    var saveFailed by mutableStateOf(false)
        private set

    val model = StudioEditorModel(opened, scope, ::save)

    /** The words to show, once they are known and wanted. */
    var captions: CaptionTrack? = null

    val exports =
        StudioExportModel(model, ::sizeOf) {
            saveToMovies(app, it) != null
        }

    private suspend fun sizeOf(aspect: SocialAspect?, quality: ExportQuality): ExportSize? {
        val work =
            ExportWork(
                model.project.reframed(aspect),
                quality,
                captions,
                projects.screen(opened.id),
                projects.camera(opened.id),
            )
        return withContext(Dispatchers.IO) { work.size() }
    }

    fun saveExports() {
        scope.launch { exports.save(exports.unsaved.ifEmpty { exports.files }) }
    }

    private fun save(next: StudioProject) {
        latest = next
        saveFailed = false
        projects.saveLater(next) {
            scope.launch {
                if (latest == next) saveFailed = true
            }
        }
    }

    fun retry() = save(latest)

    fun close() {
        scope.cancel()
        OpeningPicture.keepSoon(projects, model.history.current)
    }
}

private class StudioOpening(ahead: StudioEdit?) : RetainObserver {
    var edit: EditorLoad<StudioEdit> by
        mutableStateOf(ahead?.let { EditorLoad.Ready(it) } ?: EditorLoad.Loading)

    override fun onRetained() = Unit

    override fun onEnteredComposition() = Unit

    override fun onExitedComposition() = Unit

    override fun onRetired() {
        (edit as? EditorLoad.Ready)?.item?.close()
    }

    override fun onUnused() = Unit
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
    offersHide: Boolean = OFFERS_HIDE,
) {
    val app = LocalContext.current.applicationContext
    val opening = retain {
        StudioOpening(
            StudioRecordingService.ahead.value
                ?.takeIf { it.project.id == projectId }
                ?.let { StudioEdit(it.project, it.picture, true, projects, app) }
        )
    }
    LaunchedEffect(opening) {
        StudioRecordingService.forgetAhead()
        if (opening.edit is EditorLoad.Ready) return@LaunchedEffect
        val found =
            withContext(Dispatchers.IO) {
                projects.load(projectId)?.let { it to OpeningPicture.read(projects, it) }
            }
        opening.edit =
            if (found == null) EditorLoad.Missing
            else EditorLoad.Ready(StudioEdit(found.first, found.second, false, projects, app))
    }
    val state = opening.edit
    if (state == EditorLoad.Loading) {
        CapMediaTheme { Box(Modifier.fillMaxSize().background(CapTheme.colors.canvas)) }
        return
    }
    LocalFirstFrame.current.Shows(projectId)
    if (state !is EditorLoad.Ready) {
        EditorOpening(
            stringResource(R.string.recorder_mode_studio_short),
            stringResource(R.string.studio_missing),
            true,
            onClose,
        )
        return
    }
    val loaded = state.item

    StudioSession(loaded, projects, client, uploads, toasts, speechModels, onClose, offersHide)
}

@OptIn(UnstableApi::class)
@Composable
private fun StudioSession(
    edit: StudioEdit,
    projects: StudioProjects,
    client: OkHttpClient,
    uploads: UploadCenter,
    toasts: ToastCenter,
    speechModels: SpeechModels,
    onClose: () -> Unit,
    offersHide: Boolean,
) {
    ContentMark("studio")
    val context = LocalContext.current
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    val initial = edit.opened
    val model =
        rememberSaveable(
            saver =
                Saver<StudioEditorModel, Double>(
                    save = { it.outputTime },
                    restore = { place -> edit.model.apply { seek(place) } },
                )
        ) {
            edit.model
        }
    var exportFailure by remember { mutableStateOf<String?>(null) }

    val speech = remember {
        StudioSpeech(initial.id, projects, WorkManager.getInstance(context.applicationContext))
    }
    LaunchedEffect(speech) { speech.follow() }
    LaunchedEffect(speech.analysis) { model.quietParts = speech.analysis?.silences.orEmpty() }
    val modelStatus by speechModels.status.collectAsState(SpeechModelStatus.Absent)
    val listening = remember {
        SpeechStart(speech::analyse) { scope.launch { speechModels.download() } }
    }
    LaunchedEffect(modelStatus) { listening.follow(modelStatus) }
    val spoken = speech.analysis?.transcript?.words
    val fixes = model.project.wordFixes
    val captionWords = remember(spoken, fixes) { spoken?.fixedWith(fixes) }
    val captionTimeline = model.project.timeline
    val captionTrack =
        remember(captionWords, captionTimeline.sourceDuration, captionTimeline.clips) {
            captionWords?.takeIf { it.isNotEmpty() }?.let { CaptionTrack(it, captionTimeline) }
        }
    val camera = projects.camera(initial.id).takeIf { initial.recording.camera != null }
    val preview = remember {
        EditorPreview(
                context,
                client,
                Uri.fromFile(projects.screen(initial.id)).toString(),
                model,
                camera?.let { Uri.fromFile(it).toString() },
                initial.recording.cameraOffset,
                initial.recording.cameraDuration,
            )
            .apply { hidden = model.project.hidden }
    }
    val frames = remember {
        PausedFrames(
            projects.screen(initial.id),
            camera,
            initial.recording,
            STILL_LONG_EDGE,
            scope,
            edit.opening.takeIf { model.outputTime == 0.0 },
        )
    }
    val density = LocalDensity.current.density
    val media = remember {
        val height = (TimelineView.REFERENCE_FILM * density).roundToInt().coerceAtMost(FILM_HEIGHT)
        val shape =
            tileWidth(initial.recording.screen, density) / (TimelineView.REFERENCE_FILM * density)
        TimelineMedia(
            FilmFrames(
                projects.screen(initial.id),
                projects.film(initial.id),
                initial.recording.duration,
                (height * shape).roundToInt(),
                height,
                scope,
            ),
            FilmSound(projects.screen(initial.id), projects.sound(initial.id), scope),
        )
    }
    DisposableEffect(preview) {
        model.playback = PausedPreview(preview, frames)
        onDispose {
            model.pause()
            model.playback = null
            preview.release()
        }
    }
    val screenFile = remember { projects.screen(initial.id) }
    val hide = remember { HideModel(model, FollowedFrames(screenFile, scope), scope) }
    val covered = remember { HideStills(scope, frames.screenStill, model.project.hidden) }
    LaunchedEffect(frames) {
        snapshotFlow { frames.screenStill }.first { it != null && it !== edit.opening?.screen }
        withContext(Dispatchers.IO) { OpeningPicture.keep(projects, initial) }
    }
    val hidden = model.project.hidden
    LaunchedEffect(model.history.current.hidden) { hide.follow() }
    LaunchedEffect(hidden) {
        preview.hidden = withContext(Dispatchers.IO) { hidden.onWholeFrames(screenFile) }
    }
    val hides = remember { offersHide || initial.hidden.isNotEmpty() }
    LaunchedEffect(frames.screenStill) { if (hides) hide.look(frames.screenStill) }
    LaunchedEffect(frames.screenStill, hidden) { covered.show(frames.screenStill, hidden) }
    val find: suspend (report: (Float) -> Unit) -> List<ZoomSegment> = { report ->
        val recording = initial.recording
        findZooms(projects.screen(initial.id), recording.duration, recording.cap, report)
    }
    val suggest = { model.suggestZooms(find) }
    LaunchedEffect(Unit) { model.suggestZoomsOnOpen(find) }
    val captions = captionTrack?.takeIf { model.project.captions.enabled }
    SideEffect { edit.captions = captions }
    val exports = edit.exports
    val studioExports = remember {
        (context.applicationContext as CapApplication).services.studioExports
    }
    TurnsWithThePhone()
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
                        }
                        is StudioBatchResult.Done -> {
                            exports.finished(result.files)
                            state.delivery?.let(exports::delivered)
                        }
                    }
                }
            }
        }
    }
    val beginExport: (ExportDestination) -> Unit = { destination ->
        exportFailure = null
        exports.start(destination) { aspects ->
            studioExports.start(
                StudioExportRequest(
                    model.project,
                    aspects,
                    exports.quality,
                    exports.motionBlur,
                    destination,
                ),
                captions,
                scope.async {
                    hide.followed()
                    model.project
                },
            )
        }
    }
    val sendLink = {
        val stopped = exports.upload?.takeIf { it.canRetry }
        if (stopped != null) uploads.retry(stopped.id)
        else
            exports.files.singleOrNull()?.let { file ->
                exports.uploading(
                    uploads.enqueue(
                        Uri.fromFile(file),
                        UploadSource.Files,
                        null,
                        copyShareLink = true,
                        title = model.project.title,
                    )
                )
                if (exports.upload == null)
                    toasts.show(
                        resources.getString(R.string.export_link_unavailable),
                        CapIcons.Warning,
                        Toast.Style.Error,
                    )
            }
        Unit
    }
    val saveExports = edit::saveExports
    LaunchedEffect(exports.stage) {
        if (exports.stage != StudioExportModel.Stage.DONE) return@LaunchedEffect
        when (exports.takeDestination()) {
            ExportDestination.LINK -> sendLink()
            ExportDestination.PHONE -> saveExports()
            null -> Unit
        }
    }
    val stills by
        produceState(StudioStills.NONE, frames) {
            snapshotFlow { (covered.shown to frames.cameraFrame).takeUnless { model.isScrubbing } }
                .filterNotNull()
                .filter { it.first != null }
                .collectLatest { (screen, camera) -> value = StudioStills.of(screen, camera) }
        }
    val arriving = edit.justMade && isArriving()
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
                        if (covered.shown == null && !frames.surfaceIsReady)
                            Box(Modifier.fillMaxSize().background(CapTheme.colors.panel))
                        PausedStill(
                            covered.shown,
                            if (arriving) Modifier.fromDial(initial) else Modifier,
                        )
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
                                PausedStill(frames.cameraFrame)
                            }
                        }
                    },
                captions =
                    captionTrack
                        ?.takeIf { model.project.captions.enabled && !model.isTrimming }
                        ?.let { StageCaptions(it, model.project.captions) { model.outputTime } },
                stills = stills,
                arriving = arriving,
                frameAt = thumbnails::at,
            ),
        slots =
            StudioSlots(
                timeline = { modifier ->
                    StudioTimeline(model, modifier, media, captionTrack, !exports.isOpen)
                },
                words = { modifier ->
                    WordsTray(model, speech, speechModels, modelStatus, scope, modifier)
                },
                captions = { modifier ->
                    CaptionsRow(
                        model,
                        CaptionsState(
                            speech.analysis?.let {
                                it.transcript?.words
                                    ?: emptyList<SpokenWord>().takeIf { _ ->
                                        it.speech.isEmpty()
                                    }
                            },
                            speech.state,
                            modelStatus,
                            speechModels.model.bytes,
                            listening.isFetching,
                            rememberConnection(),
                        ),
                        CaptionsActions(
                            onBegin = { listening.begin(modelStatus) },
                            onStop = {
                                if (listening.isFetching) speechModels.cancel()
                                listening.stop()
                                speech.cancel()
                            },
                            onUseMobileData = {
                                scope.launch { speechModels.download(onMobileData = true) }
                            },
                        ),
                        modifier,
                    )
                },
                export = { modifier ->
                    StudioExportSheet(
                        model,
                        exports,
                        stills,
                        ExportActions(
                            onExport = beginExport,
                            onLink = sendLink,
                            onSave = saveExports,
                            onCopyLink = {
                                exports.upload?.shareUrl?.let { copyLink(context, it, toasts) }
                            },
                            onShare = {
                                val link = exports.upload?.shareUrl
                                if (link != null) shareText(context, link)
                                else shareFiles(context, exports.files)
                            },
                        ),
                        modifier,
                        exportFailure,
                    )
                },
                hide = if (hides) ({ modifier -> HideRow(model, hide, modifier) }) else null,
                stage = { frame, _ -> HideStage(model, hide, covered, frame) },
            ),
        onClose = {
            val first = (context.applicationContext as CapApplication).services.firstRun
            if (exports.stage == StudioExportModel.Stage.EXPORTING)
                toasts.show(resources.getString(R.string.export_goes_on), CapIcons.Film)
            else if (model.canUndo && first.first(EDITS_KEPT))
                toasts.show(resources.getString(R.string.studio_edits_kept), CapIcons.Check)
            onClose()
        },
        onSuggestZooms = suggest,
        onExport = {
            exportFailure = null
            exports.open()
        },
        onRetrySave =
            if (edit.saveFailed) {
                edit::retry
            } else null,
    )
}

/** Phones stay upright in Cap, but a video being edited can be turned to fill the screen. */
@Composable
private fun TurnsWithThePhone() {
    val activity = LocalActivity.current ?: return
    DisposableEffect(activity) {
        val before = activity.requestedOrientation
        activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
        onDispose { activity.requestedOrientation = before }
    }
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
    val connection = rememberConnection()
    val firstRun = (LocalContext.current.applicationContext as CapApplication).services.firstRun
    var isNew by remember { mutableStateOf(!firstRun.hasSaid(WORDS_CUT)) }
    val analysis = speech.analysis
    val unread =
        speech.isLoaded &&
            analysis?.finished != true &&
            (analysis == null || modelStatus == SpeechModelStatus.Ready)
    LaunchedEffect(unread) {
        if (unread && speech.state == StudioSpeech.State.Idle) speech.analyse()
    }
    WordsPanel(
        words = remember(model) { WordsModel(model) },
        editor = model,
        analysis = analysis,
        state = speech.state,
        modelStatus = modelStatus,
        modelBytes = speechModels.model.bytes,
        connection = connection,
        onShowWords = {
            scope.launch { speechModels.download(connection == Connection.METERED) }
        },
        onUseMobileData = { scope.launch { speechModels.download(onMobileData = true) } },
        onTryAgain = speech::analyse,
        onDone = model::closePanel,
        modifier = modifier,
        isNew = isNew,
        onCut = {
            firstRun.first(WORDS_CUT)
            isNew = false
        },
    )
}

private const val WORDS_CUT = "words-cut"
private const val EDITS_KEPT = "studio-edits-kept"
internal const val STILL_LONG_EDGE = 1280
private const val FILM_HEIGHT = 200

private fun shareText(context: Context, link: String) {
    val url = SafeUrl.web(link) ?: return
    val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, url)
    context.startActivity(Intent.createChooser(send, null).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
}

private fun shareFiles(context: Context, files: List<File>) {
    if (files.isEmpty()) return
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

internal fun saveToMovies(context: Context, file: File): Uri? =
    saveInMovies(context, file.name) { saved ->
        FileOutputStream(saved.fileDescriptor).use { output ->
            file.inputStream().use { it.copyTo(output) }
        }
    }

private fun formatDuration(seconds: Double): String {
    val total = seconds.toInt()
    return "%d:%02d".format(total / 60, total % 60)
}

/** A recording that was just made comes out of the dial it was made with. */
@Composable
private fun Modifier.fromDial(project: StudioProject): Modifier {
    val frame = remember(project) { StudioLayout.frame(project, StudioLayout.baseSize(project)) }
    val display = frame.display
    return capGrown(
        studioPictureKey(project.id),
        (display.width / display.height).toFloat(),
        (frame.displayRadius / min(display.width, display.height)).toFloat(),
    )
}
