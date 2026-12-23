package so.cap.mobile.features.studio

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import java.util.Locale
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTextAction
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

data class ExportProgress(
    val files: List<so.cap.kit.SocialAspect?>,
    val index: Int,
    val fraction: Float,
    /** Seconds left, once that can be told. */
    val remaining: Long? = null,
)

enum class ExportQuality(val label: Int, val choice: Int, val longEdge: Int, val shortEdge: Int) {
    HD(R.string.export_quality_720, R.string.export_quality_choice_720, 1280, 720),
    FULL_HD(R.string.export_quality_1080, R.string.export_quality_choice_1080, 1920, 1080),
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun StudioExportContent(
    exports: StudioExportModel,
    duration: String,
    onExport: () -> Unit,
    onUpload: () -> Unit,
    onShare: () -> Unit,
    onSave: () -> Unit,
    modifier: Modifier = Modifier,
    failure: String? = null,
) {
    val rendering = exports.stage == StudioExportModel.Stage.EXPORTING
    var confirm by remember(rendering) { mutableStateOf(false) }
    BackHandler(enabled = rendering) { confirm = true }
    if (confirm) {
        ModalBottomSheet(
            onDismissRequest = { confirm = false },
            containerColor = CapTheme.colors.tray,
            contentColor = Color.White,
        ) {
            Column(
                Modifier.fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 20.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    stringResource(R.string.export_cancel_question),
                    color = Color.White,
                    style = CapType.panelHeading,
                )
                Text(
                    stringResource(R.string.export_cancel_detail),
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.bodyText,
                )
                EditorAction(
                    stringResource(R.string.export_continue),
                    { confirm = false },
                    Modifier.fillMaxWidth().testTag("export-continue"),
                    background = CapTheme.colors.action,
                )
                EditorAction(
                    stringResource(R.string.export_cancel_confirm),
                    {
                        confirm = false
                        exports.cancel()
                    },
                    Modifier.fillMaxWidth().testTag("export-confirm-cancel"),
                    foreground = Color(0xFFFFCDD7),
                )
            }
        }
    }
    Column(modifier.fillMaxWidth()) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 48.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                stringResource(
                    when (exports.stage) {
                        StudioExportModel.Stage.CHOOSING ->
                            if (failure == null) R.string.export_title else R.string.export_stopped
                        StudioExportModel.Stage.EXPORTING -> R.string.export_title_exporting
                        StudioExportModel.Stage.DONE -> R.string.export_title_done
                    }
                ),
                Modifier.weight(1f),
                style = CapType.panelHeading,
                color = Color.White,
            )
            if (!rendering) {
                CapTextAction(
                    stringResource(R.string.cap_done),
                    exports::dismiss,
                    Modifier.testTag("export-done"),
                )
            }
        }
        when (exports.stage) {
            StudioExportModel.Stage.CHOOSING ->
                PinnedAction(
                    action = {
                        EditorAction(
                            if (failure == null) stringResource(R.string.export_action, duration)
                            else stringResource(R.string.editor_retry),
                            onExport,
                            Modifier.fillMaxWidth().testTag("export-start"),
                            icon = CapIcons.Download,
                            background = CapTheme.colors.action,
                        )
                    }
                ) {
                    if (failure != null)
                        Text(
                            failure,
                            color = Color(0xFFFFCDD7),
                            style = CapType.bodyText,
                            modifier = Modifier.padding(vertical = 8.dp),
                        )
                    ExportFormatChoices(
                        selected = exports.format,
                        tag = "export-aspect",
                        onSelect = exports::choose,
                    )
                    PanelTextChoices(
                        options = ExportQuality.entries.map { it to stringResource(it.choice) },
                        selected = exports.quality,
                        onSelect = exports::choose,
                        tag = "export-quality",
                        id = { it.name.lowercase(Locale.ROOT) },
                    )
                    if (exports.offersMotionBlur)
                        PanelSwitchRow(
                            stringResource(R.string.export_motion_blur),
                            exports.motionBlur,
                            exports::blur,
                        )
                    Text(
                        stringResource(R.string.export_summary),
                        Modifier.padding(vertical = 10.dp),
                        color = CapTheme.colors.onCanvasSecondary,
                        style = CapType.secondary,
                    )
                }
            StudioExportModel.Stage.EXPORTING -> {
                val progress = exports.progress ?: return@Column
                val shown =
                    ((progress.index + progress.fraction) / progress.files.size).coerceIn(0f, 1f)
                PinnedAction(
                    action = {
                        EditorAction(
                            stringResource(R.string.export_cancel),
                            { confirm = true },
                            Modifier.fillMaxWidth().testTag("export-cancel"),
                            foreground = CapTheme.colors.link,
                        )
                    }
                ) {
                    if (progress.files.size > 1) {
                        progress.files.forEachIndexed { index, aspect ->
                            ExportFileRow(
                                stringResource(ExportFormat.of(aspect).label),
                                when {
                                    index < progress.index ->
                                        stringResource(R.string.export_file_done)
                                    index == progress.index ->
                                        stringResource(
                                            R.string.export_percent,
                                            (progress.fraction.coerceIn(0f, 1f) * 100).toInt(),
                                        )
                                    else -> stringResource(R.string.export_file_waiting)
                                },
                                current = index == progress.index,
                                modifier = Modifier.testTag("export-file-$index"),
                            )
                        }
                        EditorProgress(shown, Modifier.testTag("export-progress"))
                        ExportTimeLeft(progress.remaining)
                        return@PinnedAction
                    }
                    Text(
                        stringResource(R.string.export_percent, (shown * 100).toInt()),
                        modifier = Modifier.fillMaxWidth().testTag("export-percent"),
                        textAlign = TextAlign.Center,
                        style = CapType.mediaTime,
                        color = Color.White,
                    )
                    Text(
                        stringResource(
                            R.string.export_rendering,
                            duration,
                            stringResource(exports.quality.label),
                        ),
                        modifier = Modifier.fillMaxWidth(),
                        textAlign = TextAlign.Center,
                        style = CapType.secondary,
                        color = CapTheme.colors.onCanvasSecondary,
                    )
                    EditorProgress(shown, Modifier.testTag("export-progress"))
                    ExportTimeLeft(progress.remaining)
                }
            }
            StudioExportModel.Stage.DONE ->
                Column(
                    Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(
                        Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Text(
                            duration,
                            Modifier.testTag("export-duration"),
                            style = CapType.control.monospacedDigit(),
                            color = Color.White,
                        )
                        Text(
                            stringResource(R.string.export_done_copy),
                            Modifier.weight(1f),
                            color = CapTheme.colors.onCanvasSecondary,
                            style = CapType.secondary,
                        )
                    }
                    if (!exports.canUpload) {
                        exports.format.aspects.forEachIndexed { index, aspect ->
                            ExportFileRow(
                                stringResource(ExportFormat.of(aspect).label),
                                stringResource(R.string.export_file_done),
                                false,
                                Modifier.testTag("export-file-$index"),
                            )
                        }
                    }
                    if (exports.canUpload) {
                        EditorAction(
                            stringResource(R.string.export_upload),
                            onUpload,
                            Modifier.fillMaxWidth().testTag("export-upload"),
                            icon = CapIcons.ArrowUp,
                            background = CapTheme.colors.action,
                        )
                    }
                    EditorAction(
                        stringResource(R.string.export_share),
                        onShare,
                        Modifier.fillMaxWidth().testTag("export-share"),
                        icon = CapIcons.Share,
                        background = CapTheme.colors.selectedTray,
                    )
                    EditorAction(
                        stringResource(
                            if (exports.unsaved.isEmpty()) R.string.export_save
                            else R.string.export_retry_save
                        ),
                        onSave,
                        Modifier.fillMaxWidth().testTag("export-save"),
                        icon = CapIcons.Download,
                        foreground = CapTheme.colors.link,
                    )
                }
        }
    }
}

@Composable
private fun ExportTimeLeft(seconds: Long?) {
    Text(
        exportTimeLeft(LocalResources.current, seconds),
        modifier = Modifier.fillMaxWidth().padding(top = 8.dp).testTag("export-time-left"),
        textAlign = TextAlign.Center,
        style = CapType.secondary,
        color = CapTheme.colors.onCanvasSecondary,
    )
}

@Composable
private fun ExportFileRow(
    label: String,
    status: String,
    current: Boolean,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier =
            modifier.fillMaxWidth().defaultMinSize(minHeight = 48.dp).semantics(
                mergeDescendants = true
            ) {},
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = label,
            modifier = Modifier.weight(1f),
            color = MaterialTheme.colorScheme.onSurface,
            style = CapType.bodyText,
        )
        Text(
            text = status,
            color = if (current) CapTheme.colors.link else CapTheme.colors.onCanvasSecondary,
            style = CapType.control.monospacedDigit(),
        )
    }
}

@Composable
private fun PinnedAction(
    action: @Composable ColumnScope.() -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(Modifier.fillMaxWidth()) {
        Column(
            Modifier.fillMaxWidth().weight(1f, fill = false).verticalScroll(rememberScrollState()),
            content = content,
        )
        action()
    }
}
