package so.cap.mobile.features.studio

import androidx.compose.animation.AnimatedContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import so.cap.kit.SocialAspect
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme

enum class ExportQuality(val label: Int, val longEdge: Int, val shortEdge: Int) {
    HD(R.string.export_quality_720, 1280, 720),
    FULL_HD(R.string.export_quality_1080, 1920, 1080),
}

data class ExportProgress(val files: List<SocialAspect?>, val index: Int, val fraction: Float) {
    fun of(file: Int): Float =
        when {
            file < index -> 1f
            file == index -> fraction
            else -> 0f
        }
}

@Composable
fun StudioExportContent(
    exports: StudioExportModel,
    duration: String,
    onUpload: () -> Unit,
    onShare: () -> Unit,
    onSave: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(
        modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Text(
            stringResource(R.string.export_title),
            style = MaterialTheme.typography.titleLarge,
            color = Color.White,
        )
        Text(
            stringResource(R.string.export_summary, duration),
            style = MaterialTheme.typography.bodyMedium,
            color = Color.White.copy(alpha = 0.6f),
        )
        AnimatedContent(exports.progress, contentKey = { it != null }, label = "export") { shown ->
            if (shown == null) {
                Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    AspectChips(
                        options = ExportFormat.entries,
                        selected = exports.format,
                        tag = "export-aspect",
                        onSelect = exports::choose,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
                        ExportQuality.entries.forEachIndexed { index, option ->
                            SegmentedButton(
                                selected = option == exports.quality,
                                onClick = { exports.choose(option) },
                                colors =
                                    SegmentedButtonDefaults.colors(
                                        activeContainerColor = Color.White,
                                        activeContentColor = Color.Black,
                                        activeBorderColor = Color.White,
                                        inactiveContainerColor = Color.Transparent,
                                        inactiveContentColor = Color.White,
                                        inactiveBorderColor = Color.White.copy(alpha = 0.2f),
                                    ),
                                shape =
                                    SegmentedButtonDefaults.itemShape(
                                        index,
                                        ExportQuality.entries.size,
                                    ),
                                icon = {},
                            ) {
                                Text(stringResource(option.label))
                            }
                        }
                    }
                    if (exports.offersMotionBlur) {
                        Row(
                            Modifier.fillMaxWidth()
                                .toggleable(
                                    exports.motionBlur,
                                    role = Role.Switch,
                                    onValueChange = exports::blur,
                                ),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                stringResource(R.string.export_motion_blur),
                                Modifier.weight(1f),
                                style = MaterialTheme.typography.bodyLarge,
                                color = Color.White,
                            )
                            Switch(checked = exports.motionBlur, onCheckedChange = null)
                        }
                    }
                    if (exports.canUpload) {
                        Button(
                            onClick = onUpload,
                            modifier = Modifier.fillMaxWidth().height(52.dp),
                            colors =
                                ButtonDefaults.buttonColors(
                                    containerColor = CapTheme.colors.blue,
                                    contentColor = Color.White,
                                ),
                        ) {
                            Icon(
                                painterResource(R.drawable.ic_arrow_upward),
                                null,
                                Modifier.size(20.dp),
                            )
                            Text(
                                stringResource(R.string.export_upload),
                                Modifier.padding(start = 8.dp),
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                    }
                    Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        TextButton(onClick = onShare, modifier = Modifier.weight(1f)) {
                            Icon(painterResource(R.drawable.ic_share), null, Modifier.size(18.dp))
                            Text(
                                stringResource(R.string.export_share),
                                Modifier.padding(start = 6.dp),
                            )
                        }
                        TextButton(onClick = onSave, modifier = Modifier.weight(1f)) {
                            Icon(
                                painterResource(R.drawable.ic_download),
                                null,
                                Modifier.size(18.dp),
                            )
                            Text(
                                stringResource(R.string.export_save),
                                Modifier.padding(start = 6.dp),
                            )
                        }
                    }
                }
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    val single = shown.files.size == 1
                    Text(
                        if (single) stringResource(R.string.export_rendering)
                        else
                            stringResource(
                                R.string.export_rendering_count,
                                shown.index + 1,
                                shown.files.size,
                            ),
                        style = MaterialTheme.typography.labelLarge,
                        color = Color.White,
                    )
                    shown.files.forEachIndexed { file, aspect ->
                        ProgressRow(
                            label =
                                if (single) null else stringResource(ExportFormat.of(aspect).label),
                            fraction = shown.of(file),
                            modifier = Modifier.testTag("export-progress-$file"),
                        )
                    }
                    TextButton(
                        onClick = exports::cancel,
                        modifier = Modifier.align(Alignment.End),
                    ) {
                        Text(stringResource(R.string.export_cancel))
                    }
                }
            }
        }
    }
}

@Composable
private fun ProgressRow(label: String?, fraction: Float, modifier: Modifier = Modifier) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        if (label != null) {
            Text(
                label,
                Modifier.width(56.dp),
                style = MaterialTheme.typography.labelLarge,
                color = Color.White,
            )
        }
        LinearProgressIndicator(
            progress = { fraction },
            modifier = Modifier.weight(1f).height(6.dp),
            color = CapTheme.colors.blue,
            trackColor = Color.White.copy(alpha = 0.12f),
        )
        Text(
            stringResource(R.string.export_percent, (fraction * 100).toInt()),
            Modifier.width(52.dp).padding(start = 10.dp),
            style = MaterialTheme.typography.labelLarge,
            color = Color.White.copy(alpha = 0.7f),
        )
    }
}
