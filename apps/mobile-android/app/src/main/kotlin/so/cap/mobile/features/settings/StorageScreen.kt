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
import androidx.compose.runtime.mutableIntStateOf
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
import java.io.File
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.PhoneStorage
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.StorageUse
import so.cap.mobile.app.StoredProject
import so.cap.mobile.app.StoredScreenshot
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapConfirm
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
    val failed = stringResource(R.string.storage_delete_failed)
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
        onDelete = { kept ->
            scope.launch {
                val gone =
                    when (kept) {
                        is Kept.Project -> storage.deleteProject(kept.id)
                        is Kept.Screenshot -> storage.deleteScreenshot(kept.id)
                    }
                storage.measure()
                if (gone) toasts.show(freed.format(size(kept.bytes)))
                else toasts.show(failed, style = Toast.Style.Error)
            }
        },
        onOpenCaptions = onOpenCaptions,
        onBack = onBack,
    )
}

/** Something a person made that is still on this phone, so only they can delete it. */
internal sealed interface Kept {
    val id: String
    val bytes: Long
    val picture: File

    class Project(val stored: StoredProject) : Kept {
        override val id = stored.id
        override val bytes = stored.bytes
        override val picture = stored.screen
    }

    class Screenshot(val stored: StoredScreenshot) : Kept {
        override val id = stored.id
        override val bytes = stored.bytes
        override val picture = stored.picture
    }
}

@Composable
internal fun StorageContent(
    use: StorageUse?,
    clearing: Boolean,
    onClear: () -> Unit,
    onOpenProject: (String) -> Unit,
    onOpenScreenshot: (String) -> Unit,
    onDelete: (Kept) -> Unit,
    onOpenCaptions: () -> Unit,
    onBack: (() -> Unit)?,
) {
    var deleting by remember { mutableStateOf<Kept?>(null) }
    SettingsPage(stringResource(R.string.storage_title), onBack) {
        if (use == null) return@SettingsPage
        ContentMark("settings-storage")
        SettingsLead(
            fileSize(use.totalBytes),
            stringResource(R.string.storage_free, fileSize(use.freeBytes)),
            CapType.metric,
        )
        SettingsGroup(note = stringResource(R.string.storage_temporary_note)) {
            if (use.studioBytes > LEFT_BEHIND)
                SettingsRow(
                    stringResource(R.string.storage_studio),
                    value = fileSize(use.studioBytes),
                )
            if (use.unsentCount > 0 || use.unsentBytes > LEFT_BEHIND)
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
                )
            SettingsRow(
                stringResource(R.string.storage_temporary),
                value = fileSize(use.temporaryBytes.takeIf { it > LEFT_BEHIND } ?: 0),
            )
            if (clearing || use.temporaryBytes >= WORTH_CLEARING)
                SettingsAction(
                    stringResource(R.string.storage_clear),
                    enabled = !clearing,
                    onClick = onClear,
                )
        }
        Projects(use, onOpenProject) { deleting = it }
        Screenshots(use, onOpenScreenshot) { deleting = it }
    }
    deleting?.let { kept ->
        CapConfirm(
            title =
                stringResource(
                    when (kept) {
                        is Kept.Project -> R.string.storage_project_delete_title
                        is Kept.Screenshot -> R.string.storage_screenshot_delete_title
                    }
                ),
            body =
                when (kept) {
                    is Kept.Project ->
                        stringResource(R.string.storage_project_delete_detail, title(kept))
                    is Kept.Screenshot ->
                        stringResource(
                            if (kept.stored.uploaded) R.string.storage_screenshot_delete_uploaded
                            else R.string.storage_screenshot_delete_detail
                        )
                },
            act =
                stringResource(
                    when (kept) {
                        is Kept.Project -> R.string.storage_project_delete
                        is Kept.Screenshot -> R.string.storage_screenshot_delete
                    }
                ),
            onAct = { onDelete(kept) },
            onDismiss = { deleting = null },
        )
    }
}

@Composable
private fun title(kept: Kept): String =
    when (kept) {
        is Kept.Project ->
            kept.stored.title.ifBlank { stringResource(R.string.storage_project_untitled) }
        is Kept.Screenshot ->
            takenAtFormat.withZone(ZoneId.systemDefault()).format(kept.stored.takenAt)
    }

@Composable
private fun Projects(use: StorageUse, onOpen: (String) -> Unit, onDelete: (Kept) -> Unit) {
    if (use.projects.isEmpty() && use.unfinishedBytes <= LEFT_BEHIND) return
    SettingsGroup(
        title = stringResource(R.string.storage_studio),
        note = stringResource(R.string.storage_projects_note),
    ) {
        KeptRows(use.projects.map { Kept.Project(it) }, onOpen, onDelete) {
            if (use.unfinishedBytes > LEFT_BEHIND)
                SettingsRow(
                    stringResource(R.string.storage_unfinished),
                    value = fileSize(use.unfinishedBytes),
                )
        }
    }
}

@Composable
private fun Screenshots(use: StorageUse, onOpen: (String) -> Unit, onDelete: (Kept) -> Unit) {
    if (use.screenshots.isEmpty()) return
    SettingsGroup(
        title = stringResource(R.string.storage_screenshots),
        note = stringResource(R.string.storage_screenshots_note),
    ) {
        KeptRows(use.screenshots.map { Kept.Screenshot(it) }, onOpen, onDelete)
    }
}

@Composable
private fun KeptRows(
    kept: List<Kept>,
    onOpen: (String) -> Unit,
    onDelete: (Kept) -> Unit,
    others: @Composable () -> Unit = {},
) {
    var count by rememberSaveable { mutableIntStateOf(FIRST_KEPT) }
    val shown = if (kept.size <= count + 1) kept else kept.take(count)
    shown.forEach { item ->
        key(item.id) {
            SettingsActionsRow(
                title = title(item),
                detail =
                    when (item) {
                        is Kept.Project ->
                            stringResource(
                                R.string.storage_project_detail,
                                fileSize(item.bytes),
                                CapFormat.duration(item.stored.seconds).orEmpty(),
                            )
                        is Kept.Screenshot -> fileSize(item.bytes)
                    },
                leading = { KeptPicture(item.picture) },
                leadingWidth = KeptPictureSize,
            ) { close ->
                CapMenuItem(
                    stringResource(R.string.storage_open),
                    {
                        close()
                        onOpen(item.id)
                    },
                )
                CapMenuItem(
                    stringResource(
                        when (item) {
                            is Kept.Project -> R.string.storage_project_delete
                            is Kept.Screenshot -> R.string.storage_screenshot_delete
                        }
                    ),
                    {
                        close()
                        onDelete(item)
                    },
                )
            }
        }
    }
    others()
    if (shown.size < kept.size)
        SettingsAction(stringResource(R.string.storage_show_more)) { count += MORE_KEPT }
}

@Composable
private fun KeptPicture(file: File) {
    val picture by rememberPhonePicture(file, THUMBNAIL_PIXELS)
    val shape = RoundedCornerShape(10.dp)
    Box(Modifier.size(KeptPictureSize).clip(shape).background(CapTheme.colors.quietFill)) {
        Crossfade(picture, animationSpec = CapMotion.fade(), label = "kept-picture") {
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

private val KeptPictureSize = 48.dp
private val takenAtFormat =
    DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT)
private const val THUMBNAIL_PIXELS = 160
private const val FIRST_KEPT = 5
private const val MORE_KEPT = 20

// An empty folder still holds a journal or an index. That isn't anything a person kept.
private const val LEFT_BEHIND = 4_096L
private const val WORTH_CLEARING = 1_000_000L
