package so.cap.mobile.features.settings

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.app.PhoneStorage
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.StorageUse
import so.cap.mobile.app.StoredProject
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun StorageScreen(
    storage: PhoneStorage,
    speech: SpeechModels,
    toasts: ToastCenter,
    onOpenProject: (String) -> Unit,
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
    onDeleteProject: (StoredProject) -> Unit,
    onOpenCaptions: () -> Unit,
    onBack: (() -> Unit)?,
) {
    var deleting by remember { mutableStateOf<StoredProject?>(null) }
    SettingsPage(stringResource(R.string.storage_title), onBack) {
        if (use == null) return@SettingsPage
        SettingsLead(
            fileSize(use.totalBytes),
            stringResource(R.string.storage_free, fileSize(use.freeBytes)),
            CapType.metric,
        )
        val parts = storageParts(use)
        if (parts.size > 1) StorageBar(parts, use.totalBytes)
        val key: (Color) -> (@Composable () -> Unit)? = { color ->
            if (parts.size > 1) ({ StorageKey(color) }) else null
        }
        SettingsGroup(note = stringResource(R.string.storage_temporary_note)) {
            if (use.studioBytes > UNFINISHED_NOISE)
                SettingsRow(
                    stringResource(R.string.storage_studio),
                    value = fileSize(use.studioBytes),
                    leading = key(CapTheme.colors.link),
                )
            if (use.unsentBytes > 0 || use.unsentCount > 0)
                SettingsRow(
                    stringResource(R.string.storage_unsent),
                    detail = stringResource(R.string.storage_unsent_note),
                    value = fileSize(use.unsentBytes),
                    leading = key(CapTheme.colors.onCanvas),
                )
            if (use.speechBytes > 0)
                SettingsRow(
                    stringResource(R.string.storage_speech),
                    value = fileSize(use.speechBytes),
                    leading = key(CapTheme.colors.focus),
                    onClick = onOpenCaptions,
                )
            if (use.screenshotBytes > 0)
                SettingsRow(
                    stringResource(R.string.storage_screenshots),
                    value = fileSize(use.screenshotBytes),
                    leading = key(CapTheme.colors.onCanvasSecondary),
                )
            SettingsRow(
                stringResource(R.string.storage_temporary),
                value = fileSize(use.temporaryBytes),
                leading = key(CapTheme.colors.onCanvasSecondary.copy(alpha = 0.45f)),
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
        stringResource(R.string.storage_studio),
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
private fun StorageKey(color: Color) {
    Box(Modifier.padding(end = 2.dp).height(10.dp).clip(CircleShape)) {
        Box(Modifier.background(color).padding(5.dp))
    }
}

private class StoragePart(val bytes: Long, val color: Color)

@Composable
private fun storageParts(use: StorageUse): List<StoragePart> {
    val colors = CapTheme.colors
    return listOf(
            StoragePart(use.studioBytes, colors.link),
            StoragePart(use.unsentBytes, colors.onCanvas),
            StoragePart(use.speechBytes, colors.focus),
            StoragePart(use.screenshotBytes, colors.onCanvasSecondary),
            StoragePart(use.temporaryBytes, colors.onCanvasSecondary.copy(alpha = 0.45f)),
        )
        .filter { it.bytes > UNFINISHED_NOISE }
}

@Composable
private fun StorageBar(parts: List<StoragePart>, total: Long) {
    Row(Modifier.fillMaxWidth().height(14.dp).clip(CircleShape).clearAndSetSemantics {}) {
        parts.forEach { part ->
            Box(
                Modifier.weight((part.bytes.toFloat() / total).coerceAtLeast(SMALLEST_SHARE))
                    .fillMaxHeight()
                    .padding(end = 1.5.dp)
                    .background(part.color)
            )
        }
    }
}

private const val FIRST_PROJECTS = 5
private const val SMALLEST_SHARE = 0.015f
private const val UNFINISHED_NOISE = 4_096L
