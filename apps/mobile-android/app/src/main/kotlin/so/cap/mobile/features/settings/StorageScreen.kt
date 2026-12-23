package so.cap.mobile.features.settings

import androidx.compose.animation.Crossfade
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.PhoneStorage
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.StorageUse
import so.cap.mobile.app.StoredProject
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.pictureEdge

@Composable
fun StorageScreen(
    storage: PhoneStorage,
    speech: SpeechModels,
    toasts: ToastCenter,
    onOpenProject: (String) -> Unit,
    onOpenScreenshot: (String) -> Unit,
    onOpenCaptions: () -> Unit,
    onBack: (() -> Unit)?,
) {
    val scope = rememberCoroutineScope()
    val use by storage.latest.collectAsState()
    val model by speech.status.collectAsState(initial = null)
    val installed = model == SpeechModelStatus.Ready
    LaunchedEffect(installed) { storage.measure() }
    LifecycleResumeEffect(storage) {
        val measuring = scope.launch { storage.measure() }
        onPauseOrDispose { measuring.cancel() }
    }
    var clearing by remember { mutableStateOf(false) }
    val cleared = stringResource(R.string.storage_cleared)
    val freed = stringResource(R.string.storage_project_deleted)
    val failed = stringResource(R.string.storage_project_failed)
    val size = rememberFileSize()
    StorageContent(
        use = use,
        clearing = clearing,
        onClear = {
            clearing = true
            scope.launch {
                try {
                    val before = storage.measure().temporaryBytes
                    storage.clearTemporary()
                    val after = storage.measure().temporaryBytes
                    toasts.show(cleared.format(size((before - after).coerceAtLeast(0))))
                } finally {
                    clearing = false
                }
            }
        },
        onOpenProject = onOpenProject,
        onOpenScreenshot = onOpenScreenshot,
        onDeleteProject = { project ->
            scope.launch {
                val gone = storage.deleteProject(project.id)
                storage.measure()
                if (gone) toasts.show(freed.format(size(project.bytes)))
                else toasts.show(failed, style = Toast.Style.Error)
            }
        },
        onOpenCaptions = onOpenCaptions,
        onBack = onBack,
    )
}

@Composable
internal fun StorageContent(
    use: StorageUse?,
    clearing: Boolean,
    onClear: () -> Unit,
    onOpenProject: (String) -> Unit,
    onOpenScreenshot: (String) -> Unit,
    onDeleteProject: (StoredProject) -> Unit,
    onOpenCaptions: () -> Unit,
    onBack: (() -> Unit)?,
) {
    var deleting by remember { mutableStateOf<StoredProject?>(null) }
    SettingsPage(stringResource(R.string.storage_title), onBack) {
        if (use == null) return@SettingsPage
        ContentMark("settings-storage")
        SettingsLead(
            fileSize(use.totalBytes),
            stringResource(R.string.storage_free, fileSize(use.freeBytes)),
            CapType.metric,
        )
        SettingsGroup(note = stringResource(R.string.storage_temporary_note)) {
            if (use.studioBytes > UNFINISHED_NOISE)
                SettingsRow(
                    stringResource(R.string.storage_studio),
                    value = fileSize(use.studioBytes),
                )
            if (use.unsentCount > 0 || use.unsentBytes > UNFINISHED_NOISE)
                SettingsRow(
                    stringResource(R.string.storage_unsent),
                    detail = stringResource(R.string.storage_unsent_note),
                    value = fileSize(use.unsentBytes),
                )
            if (use.speechBytes > 0)
                SettingsRow(
                    stringResource(R.string.storage_speech),
                    value = fileSize(use.speechBytes),
                    onClick = onOpenCaptions,
                )
            if (use.screenshotBytes > 0)
                SettingsRow(
                    stringResource(R.string.storage_screenshots),
                    value = fileSize(use.screenshotBytes),
                    onClick = use.lastScreenshotId?.let { { onOpenScreenshot(it) } },
                )
            SettingsRow(
                stringResource(R.string.storage_temporary),
                value = fileSize(use.temporaryBytes),
            )
            SettingsAction(
                stringResource(R.string.storage_clear),
                enabled = !clearing && use.temporaryBytes > 0,
                onClick = onClear,
            )
        }
        Projects(use, onOpenProject) { deleting = it }
    }
    deleting?.let { project ->
        SettingsSheet(
            stringResource(R.string.storage_project_delete_title),
            { deleting = null },
        ) {
            SettingsNote(
                stringResource(R.string.storage_project_delete_detail, projectTitle(project))
            )
            SettingsSheetActions(
                keep = stringResource(R.string.storage_project_keep),
                act = stringResource(R.string.storage_project_delete),
                onAct = { onDeleteProject(project) },
            )
        }
    }
}

@Composable
private fun projectTitle(project: StoredProject): String =
    project.title.ifBlank { stringResource(R.string.storage_project_untitled) }

@Composable
private fun Projects(
    use: StorageUse,
    onOpen: (String) -> Unit,
    onDelete: (StoredProject) -> Unit,
) {
    if (use.projects.isEmpty() && use.unfinishedBytes <= UNFINISHED_NOISE) return
    var all by rememberSaveable { mutableStateOf(false) }
    val shown = if (all) use.projects else use.projects.take(FIRST_PROJECTS)
    SettingsGroup(
        title = stringResource(R.string.storage_studio),
        note = stringResource(R.string.storage_projects_note),
    ) {
        shown.forEach { project ->
            key(project.id) {
                SettingsActionsRow(
                    title = projectTitle(project),
                    detail =
                        stringResource(
                            R.string.storage_project_detail,
                            fileSize(project.bytes),
                            CapFormat.duration(project.seconds).orEmpty(),
                        ),
                    leading = { ProjectPicture(project) },
                    leadingWidth = ProjectPictureSize,
                ) { close ->
                    CapMenuItem(
                        stringResource(R.string.storage_project_open),
                        {
                            close()
                            onOpen(project.id)
                        },
                    )
                    CapMenuItem(
                        stringResource(R.string.storage_project_delete),
                        {
                            close()
                            onDelete(project)
                        },
                    )
                }
            }
        }
        if (use.unfinishedBytes > UNFINISHED_NOISE)
            SettingsRow(
                stringResource(R.string.storage_unfinished),
                value = fileSize(use.unfinishedBytes),
            )
        if (shown.size < use.projects.size)
            SettingsAction(stringResource(R.string.storage_show_all, use.projects.size)) {
                all = true
            }
    }
}

@Composable
private fun ProjectPicture(project: StoredProject) {
    val picture by rememberPhonePicture(project.screen, THUMBNAIL_PIXELS)
    val shape = RoundedCornerShape(10.dp)
    Box(Modifier.size(ProjectPictureSize).clip(shape).background(CapTheme.colors.quietFill)) {
        Crossfade(picture, animationSpec = CapMotion.fade(), label = "project-picture") {
            if (it != null)
                Image(
                    it,
                    null,
                    Modifier.fillMaxSize().pictureEdge(shape),
                    contentScale = ContentScale.Crop,
                )
        }
    }
}

private val ProjectPictureSize = 48.dp
private const val THUMBNAIL_PIXELS = 320
private const val FIRST_PROJECTS = 5
private const val UNFINISHED_NOISE = 4_096L
