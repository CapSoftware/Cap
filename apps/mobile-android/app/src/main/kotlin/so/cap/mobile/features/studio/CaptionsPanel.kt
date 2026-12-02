package so.cap.mobile.features.studio

import android.text.format.Formatter
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CheckboxDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import java.util.Locale
import so.cap.kit.CaptionStyle
import so.cap.kit.Cut
import so.cap.kit.CutKind
import so.cap.kit.CutList
import so.cap.kit.ModelFailure
import so.cap.kit.Transcript
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapTheme

private val Muted = Color.White.copy(alpha = 0.6f)
private val Chip = Color.White.copy(alpha = 0.16f)

private val CaptionStyle.label: Int
    get() =
        when (this) {
            CaptionStyle.CLEAN -> R.string.captions_style_clean
            CaptionStyle.HIGHLIGHT -> R.string.captions_style_highlight
            CaptionStyle.BOLD -> R.string.captions_style_bold
            CaptionStyle.MINIMAL -> R.string.captions_style_minimal
        }

@Composable
fun CaptionsPanel(
    model: StudioEditorModel,
    transcript: Transcript?,
    state: StudioSpeech.State,
    modelStatus: SpeechModelStatus,
    modelBytes: Long,
    findsFillers: Boolean,
    onTranscribe: () -> Unit,
    onCancel: () -> Unit,
    onDownloadModel: () -> Unit,
    onUseMobileData: () -> Unit,
    onTidy: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val project = model.project
    val working = state == StudioSpeech.State.Listening || state is StudioSpeech.State.Transcribing
    Column(
        modifier.padding(horizontal = 20.dp).testTag("studio-captions"),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        when (state) {
            StudioSpeech.State.Listening,
            is StudioSpeech.State.Transcribing ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    CircularProgressIndicator(
                        Modifier.size(20.dp),
                        color = Color.White,
                        strokeWidth = 2.dp,
                    )
                    Column(Modifier.weight(1f)) {
                        Text(
                            if (state is StudioSpeech.State.Transcribing) {
                                stringResource(R.string.captions_transcribing, state.percent)
                            } else {
                                stringResource(R.string.captions_listening)
                            },
                            color = Color.White,
                            style = MaterialTheme.typography.bodyMedium,
                        )
                        if (state is StudioSpeech.State.Transcribing) {
                            Text(
                                timeLeft(LocalResources.current, state.remaining),
                                color = Muted,
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                    }
                    TextButton(onClick = onCancel) {
                        Text(stringResource(R.string.captions_cancel), color = Color.White)
                    }
                }
            is StudioSpeech.State.Failed ->
                Text(
                    stringResource(state.message),
                    color = CapTheme.colors.warning,
                    style = MaterialTheme.typography.bodyMedium,
                )
            StudioSpeech.State.Idle -> Unit
        }
        if (modelStatus != SpeechModelStatus.Ready) {
            ModelRow(modelStatus, modelBytes, onDownloadModel, onUseMobileData)
        } else if (!working) {
            PanelButton(
                if (transcript == null) R.string.captions_transcribe
                else R.string.captions_transcribe_again,
                primary = transcript == null,
                onClick = onTranscribe,
            )
        }
        if (transcript != null) {
            SwitchRow(R.string.captions_show, project.captions.enabled) {
                model.change(project.copy(captions = project.captions.copy(enabled = it)))
            }
            Row(
                Modifier.horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                CaptionStyle.entries.forEach { style ->
                    FilterChip(
                        selected = project.captions.style == style,
                        onClick = {
                            model.change(
                                project.copy(
                                    captions = project.captions.copy(enabled = true, style = style)
                                )
                            )
                        },
                        label = { Text(stringResource(style.label)) },
                        colors =
                            FilterChipDefaults.filterChipColors(
                                containerColor = Chip,
                                labelColor = Color.White,
                                selectedContainerColor = Color.White,
                                selectedLabelColor = Color.Black,
                            ),
                        border = null,
                    )
                }
            }
        } else if (modelStatus == SpeechModelStatus.Ready && !working) {
            Text(
                stringResource(R.string.captions_no_transcript),
                color = Muted,
                style = MaterialTheme.typography.bodyMedium,
            )
        }
        Row(
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(CapTheme.controlRadius))
                .clickable(enabled = !working, role = Role.Button, onClick = onTidy)
                .padding(vertical = 8.dp)
                .testTag("studio-tidy"),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Icon(
                painterResource(R.drawable.ic_content_cut),
                contentDescription = null,
                tint = Color.White,
            )
            Column(Modifier.weight(1f)) {
                Text(
                    stringResource(
                        if (findsFillers) R.string.captions_tidy else R.string.captions_tidy_pauses
                    ),
                    color = Color.White,
                    style = MaterialTheme.typography.bodyLarge,
                )
                Text(
                    stringResource(
                        if (findsFillers) R.string.captions_tidy_detail
                        else R.string.captions_fillers_unavailable
                    ),
                    color = Muted,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
    }
}

@Composable
private fun ModelRow(
    status: SpeechModelStatus,
    bytes: Long,
    onDownload: () -> Unit,
    onUseMobileData: () -> Unit,
) {
    if (status == SpeechModelStatus.Unsupported) {
        Text(
            stringResource(R.string.captions_unsupported),
            color = Muted,
            style = MaterialTheme.typography.bodyMedium,
        )
        return
    }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            stringResource(
                R.string.captions_model_needed,
                Formatter.formatShortFileSize(LocalContext.current, bytes),
            ),
            color = Muted,
            style = MaterialTheme.typography.bodyMedium,
        )
        when (status) {
            SpeechModelStatus.Waiting ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        stringResource(R.string.captions_model_waiting),
                        color = Color.White,
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    TextButton(onClick = onUseMobileData) {
                        Text(
                            stringResource(R.string.captions_model_use_mobile_data),
                            color = CapTheme.colors.blue,
                        )
                    }
                }
            is SpeechModelStatus.Downloading ->
                Text(
                    stringResource(
                        R.string.captions_model_downloading,
                        (status.received * 100 / status.total).toInt(),
                    ),
                    color = Color.White,
                    style = MaterialTheme.typography.bodyMedium,
                )
            is SpeechModelStatus.Failed -> {
                Text(
                    stringResource(
                        if (status.failure == ModelFailure.HASH)
                            R.string.captions_model_failed_check
                        else R.string.captions_model_failed
                    ),
                    color = CapTheme.colors.warning,
                    style = MaterialTheme.typography.bodyMedium,
                )
                PanelButton(R.string.captions_try_again, primary = true, onClick = onDownload)
            }
            else ->
                PanelButton(R.string.captions_model_download, primary = true, onClick = onDownload)
        }
    }
}

@Composable
private fun PanelButton(label: Int, primary: Boolean, onClick: () -> Unit) {
    Button(
        onClick = onClick,
        colors =
            if (primary)
                ButtonDefaults.buttonColors(
                    containerColor = Color.White,
                    contentColor = Color.Black,
                )
            else ButtonDefaults.buttonColors(containerColor = Chip, contentColor = Color.White),
    ) {
        Text(stringResource(label))
    }
}

@Composable
fun CutReview(
    cuts: List<Cut>,
    fillersUnavailable: Boolean,
    onSeek: (Double) -> Unit,
    onApply: (List<Cut>) -> Unit,
    modifier: Modifier = Modifier,
) {
    val selection = remember(cuts) { CutSelection(cuts) }
    Column(
        modifier.padding(horizontal = 20.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            stringResource(R.string.cuts_title),
            color = Color.White,
            style = MaterialTheme.typography.titleLarge,
        )
        if (fillersUnavailable) {
            Text(
                stringResource(R.string.captions_fillers_unavailable),
                color = Muted,
                style = MaterialTheme.typography.bodySmall,
            )
        }
        if (cuts.isEmpty()) {
            Text(
                stringResource(R.string.cuts_none),
                color = Muted,
                style = MaterialTheme.typography.bodyMedium,
            )
            return@Column
        }
        Text(
            stringResource(R.string.cuts_summary, seconds(selection.removedSeconds)),
            color = Muted,
            style = MaterialTheme.typography.bodyMedium,
        )
        if (cuts.any { it.kind == CutKind.FILLER }) {
            Text(
                stringResource(R.string.cuts_fillers_note),
                color = Muted,
                style = MaterialTheme.typography.bodySmall,
            )
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            for (kind in CutKind.entries) {
                if (!selection.offers(kind)) continue
                FilterChip(
                    selected = selection.allChosen(kind),
                    onClick = { selection.toggle(kind) },
                    label = {
                        Text(
                            stringResource(
                                if (kind == CutKind.SILENCE) R.string.cuts_select_pauses
                                else R.string.cuts_select_fillers
                            )
                        )
                    },
                    colors =
                        FilterChipDefaults.filterChipColors(
                            containerColor = Chip,
                            labelColor = Color.White,
                            selectedContainerColor = Color.White,
                            selectedLabelColor = Color.Black,
                        ),
                    border = null,
                )
            }
        }
        LazyColumn(Modifier.fillMaxWidth().heightIn(max = 320.dp)) {
            itemsIndexed(cuts) { index, cut ->
                Row(
                    Modifier.fillMaxWidth()
                        .clip(RoundedCornerShape(CapTheme.controlRadius))
                        .clickable { onSeek(cut.start) }
                        .padding(vertical = 2.dp)
                        .testTag("cut-$index"),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        clock(cut.start),
                        color = Muted,
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.padding(end = 12.dp),
                    )
                    Text(
                        if (cut.kind == CutKind.SILENCE)
                            stringResource(R.string.cuts_pause, seconds(cut.end - cut.start))
                        else
                            stringResource(
                                if (cut.uncertain) R.string.cuts_filler_uncertain
                                else R.string.cuts_filler,
                                cut.label.trim(',', '.', '!', '?'),
                            ),
                        Modifier.weight(1f),
                        color = Color.White,
                        style = MaterialTheme.typography.bodyLarge,
                    )
                    if (!cut.uncertain)
                        Checkbox(
                            checked = selection.isChosen(index),
                            onCheckedChange = { selection.choose(index, it) },
                            colors =
                                CheckboxDefaults.colors(
                                    checkedColor = Color.White,
                                    checkmarkColor = Color.Black,
                                    uncheckedColor = Muted,
                                ),
                        )
                }
            }
        }
        Button(
            onClick = { onApply(selection.applied) },
            enabled = selection.applied.isNotEmpty(),
            modifier = Modifier.fillMaxWidth().testTag("cuts-apply"),
            colors =
                ButtonDefaults.buttonColors(
                    containerColor = Color.White,
                    contentColor = Color.Black,
                ),
        ) {
            Text(stringResource(R.string.cuts_apply))
        }
    }
}

private fun seconds(value: Double): String = String.format(Locale.getDefault(), "%.1f s", value)

private fun clock(value: Double): String {
    val total = value.toInt()
    return String.format(Locale.getDefault(), "%d:%02d", total / 60, total % 60)
}

class CutSelection(private val cuts: List<Cut>) {
    private val chosen = mutableStateListOf(*cuts.map { it.remove && !it.uncertain }.toTypedArray())

    val applied: List<Cut>
        get() = cuts.filterIndexed { index, cut -> chosen[index] && !cut.uncertain }

    val removedSeconds: Double
        get() = CutList.removedSeconds(applied.map { it.copy(remove = true) })

    fun isChosen(index: Int): Boolean = chosen[index]

    fun choose(index: Int, value: Boolean) {
        if (!cuts[index].uncertain) chosen[index] = value
    }

    fun offers(kind: CutKind): Boolean = choosable(kind).isNotEmpty()

    fun allChosen(kind: CutKind): Boolean = choosable(kind).all { chosen[it] }

    fun toggle(kind: CutKind) {
        val all = allChosen(kind)
        choosable(kind).forEach { chosen[it] = !all }
    }

    private fun choosable(kind: CutKind): List<Int> =
        cuts.indices.filter { cuts[it].kind == kind && !cuts[it].uncertain }
}
