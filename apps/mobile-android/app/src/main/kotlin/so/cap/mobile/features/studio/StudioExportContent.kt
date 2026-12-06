package so.cap.mobile.features.studio

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import java.util.Locale
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapLargeNumericReadout
import so.cap.mobile.designsystem.CapNumericSize
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapSwitchTrack
import so.cap.mobile.designsystem.CapTextAction
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

data class ExportProgress(
    val files: List<so.cap.kit.SocialAspect?>,
    val index: Int,
    val fraction: Float,
)

enum class ExportQuality(val label: Int, val choice: Int, val longEdge: Int, val shortEdge: Int) {
    HD(R.string.export_quality_720, R.string.export_quality_choice_720, 1280, 720),
    FULL_HD(R.string.export_quality_1080, R.string.export_quality_choice_1080, 1920, 1080),
}

@Composable
fun StudioExportContent(
    exports: StudioExportModel,
    duration: String,
    onExport: () -> Unit,
    onUpload: () -> Unit,
    onShare: () -> Unit,
    onSave: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.fillMaxWidth().height(48.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text =
                    stringResource(
                        when (exports.stage) {
                            StudioExportModel.Stage.CHOOSING -> R.string.export_title
                            StudioExportModel.Stage.EXPORTING -> R.string.export_title_exporting
                            StudioExportModel.Stage.DONE -> R.string.export_title_done
                        }
                    ),
                color = MaterialTheme.colorScheme.onSurface,
                style = CapType.panelTitle,
            )
            if (exports.stage == StudioExportModel.Stage.CHOOSING) {
                CapTextAction(
                    text = stringResource(R.string.cap_done),
                    onClick = exports::dismiss,
                    modifier = Modifier.testTag("export-done"),
                )
            }
        }
        when (exports.stage) {
            StudioExportModel.Stage.CHOOSING ->
                ExportChoices(exports = exports, duration = duration, onExport = onExport)
            StudioExportModel.Stage.EXPORTING ->
                ExportingProgress(
                    progress = exports.progress ?: ExportProgress(listOf(null), 0, 0f),
                    duration = duration,
                    quality = exports.quality,
                    onCancel = exports::cancel,
                )
            StudioExportModel.Stage.DONE ->
                ExportDone(
                    duration = duration,
                    canUpload = exports.canUpload,
                    onUpload = onUpload,
                    onShare = onShare,
                    onSave = onSave,
                )
        }
    }
}

@Composable
private fun ExportChoices(
    exports: StudioExportModel,
    duration: String,
    onExport: () -> Unit,
) {
    PinnedAction(
        action = {
            CapPrimaryButton(
                text = stringResource(R.string.export_action, duration),
                onClick = onExport,
                modifier = Modifier.fillMaxWidth().testTag("export-start"),
            )
        }
    ) {
        ExportFormatChoices(
            selected = exports.format,
            tag = "export-aspect",
            onSelect = exports::choose,
            modifier = Modifier.padding(bottom = 8.dp),
        )
        Row(
            modifier = Modifier.fillMaxWidth().padding(bottom = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(30.dp),
            verticalAlignment = Alignment.Bottom,
        ) {
            ExportQuality.entries.forEach { option ->
                val selected = option == exports.quality
                Text(
                    text = stringResource(option.choice),
                    modifier =
                        Modifier.defaultMinSize(minHeight = CapTheme.touchTarget)
                            .selectable(
                                selected = selected,
                                onClick = { exports.choose(option) },
                                role = Role.RadioButton,
                            )
                            .testTag("export-quality-" + option.name.lowercase(Locale.ROOT)),
                    color =
                        if (selected) MaterialTheme.colorScheme.onSurface
                        else CapTheme.colors.switchOffTrack,
                    style = CapType.bigOption,
                )
            }
        }
        if (exports.offersMotionBlur) {
            Row(
                modifier =
                    Modifier.fillMaxWidth()
                        .padding(bottom = 20.dp)
                        .toggleable(
                            exports.motionBlur,
                            role = Role.Switch,
                            onValueChange = exports::blur,
                        ),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = stringResource(R.string.export_motion_blur),
                    modifier = Modifier.weight(1f),
                    color = MaterialTheme.colorScheme.onSurface,
                    style = CapType.body,
                )
                CapSwitchTrack(checked = exports.motionBlur)
            }
        }
        Text(
            text = stringResource(R.string.export_summary),
            modifier = Modifier.padding(bottom = 20.dp),
            color = CapTheme.colors.textSecondary,
            style = CapType.metadata,
        )
    }
}

@Composable
private fun ExportingProgress(
    progress: ExportProgress,
    duration: String,
    quality: ExportQuality,
    onCancel: () -> Unit,
) {
    val shown = ((progress.index + progress.fraction) / progress.files.size).coerceIn(0f, 1f)
    val percent = (shown * 100).toInt()
    Column(Modifier.fillMaxWidth()) {
        CapLargeNumericReadout(
            value = stringResource(R.string.export_percent, percent),
            size = CapNumericSize.Count,
            color = CapTheme.colors.blue,
            modifier = Modifier.testTag("export-percent"),
        )
        Text(
            text =
                stringResource(
                    R.string.export_rendering,
                    duration,
                    stringResource(quality.label),
                ),
            modifier = Modifier.padding(top = 8.dp, bottom = 18.dp),
            color = CapTheme.colors.textSecondary,
            style = CapType.body,
        )
        ExportTickProgress(
            fraction = shown,
            modifier = Modifier.fillMaxWidth().testTag("export-progress"),
        )
        if (progress.files.size > 1) {
            Column(Modifier.fillMaxWidth().padding(top = 12.dp)) {
                progress.files.forEachIndexed { index, aspect ->
                    ExportFileRow(
                        label = stringResource(ExportFormat.of(aspect).label),
                        status =
                            when {
                                index < progress.index -> stringResource(R.string.export_file_done)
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
            }
        }
        Box(
            modifier =
                Modifier.fillMaxWidth()
                    .padding(top = 8.dp)
                    .defaultMinSize(minHeight = 52.dp)
                    .clickable(onClick = onCancel, role = Role.Button)
                    .testTag("export-cancel"),
            contentAlignment = Alignment.CenterStart,
        ) {
            Text(
                text = stringResource(R.string.export_cancel),
                color = MaterialTheme.colorScheme.onSurface,
                style = CapType.bodyStrong,
            )
        }
    }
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
            modifier.fillMaxWidth().defaultMinSize(minHeight = 36.dp).semantics(
                mergeDescendants = true
            ) {},
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = label,
            modifier = Modifier.weight(1f),
            color = MaterialTheme.colorScheme.onSurface,
            style = CapType.body,
        )
        Text(
            text = status,
            color = if (current) CapTheme.colors.blue else CapTheme.colors.textSecondary,
            style = CapType.bodyStrong.monospacedDigit(),
        )
    }
}

@Composable
private fun ExportTickProgress(fraction: Float, modifier: Modifier = Modifier) {
    val tickColor = CapTheme.colors.mutedControl
    val progressColor = CapTheme.colors.blue
    Canvas(
        modifier.height(22.dp).semantics {
            progressBarRangeInfo = ProgressBarRangeInfo(fraction, 0f..1f)
        }
    ) {
        val spacing = 8.dp.toPx()
        val width = 1.dp.toPx()
        val tickHeight = 10.dp.toPx()
        val progressWidth = size.width * fraction.coerceIn(0f, 1f)
        var x = 0f
        while (x <= size.width) {
            drawLine(
                color = if (x <= progressWidth) progressColor else tickColor,
                start = Offset(x, size.height - tickHeight),
                end = Offset(x, size.height),
                strokeWidth = width,
            )
            x += spacing
        }
        val indexWidth = 2.dp.toPx()
        val centre = progressWidth.coerceIn(indexWidth / 2, size.width - indexWidth / 2)
        drawRoundRect(
            color = progressColor,
            topLeft = Offset(centre - indexWidth / 2, 0f),
            size = Size(indexWidth, size.height),
            cornerRadius = CornerRadius(indexWidth / 2),
        )
    }
}

@Composable
private fun ExportDone(
    duration: String,
    canUpload: Boolean,
    onUpload: () -> Unit,
    onShare: () -> Unit,
    onSave: () -> Unit,
) {
    PinnedAction(
        action = {
            if (canUpload) {
                CapPrimaryButton(
                    text = stringResource(R.string.export_upload),
                    onClick = onUpload,
                    modifier = Modifier.fillMaxWidth().testTag("export-upload"),
                )
            }
            Row(
                modifier = Modifier.fillMaxWidth().height(56.dp),
                horizontalArrangement = Arrangement.spacedBy(26.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                DoneAction(
                    text = stringResource(R.string.export_share),
                    onClick = onShare,
                    modifier = Modifier.testTag("export-share"),
                )
                DoneAction(
                    text = stringResource(R.string.export_save),
                    onClick = onSave,
                    modifier = Modifier.testTag("export-save"),
                )
            }
        }
    ) {
        CapLargeNumericReadout(
            value = duration,
            size = CapNumericSize.Count,
            color = MaterialTheme.colorScheme.onSurface,
            modifier = Modifier.testTag("export-duration"),
        )
        Text(
            text = stringResource(R.string.export_done_copy),
            modifier = Modifier.padding(top = 8.dp, bottom = 20.dp),
            color = CapTheme.colors.textSecondary,
            style = CapType.body,
        )
    }
}

/**
 * Keeps [action] in view: the content above it scrolls when the panel is too short for both, and
 * the action follows the content directly when there is room.
 */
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

@Composable
private fun DoneAction(text: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    Box(
        modifier =
            modifier
                .defaultMinSize(minWidth = CapTheme.touchTarget, minHeight = CapTheme.touchTarget)
                .clickable(onClick = onClick, role = Role.Button),
        contentAlignment = Alignment.CenterStart,
    ) {
        Text(text = text, color = MaterialTheme.colorScheme.onSurface, style = CapType.bodyStrong)
    }
}
