package so.cap.mobile.features.studio

import android.content.res.Resources
import android.text.format.Formatter
import androidx.annotation.StringRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLocale
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import java.util.Locale
import kotlin.math.roundToInt
import so.cap.kit.CapFormat
import so.cap.kit.CaptionPage
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack
import so.cap.kit.Cut
import so.cap.kit.CutKind
import so.cap.kit.CutList
import so.cap.kit.ModelFailure
import so.cap.kit.Transcript
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapSwitch
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

internal enum class CaptionStyleChoice(@StringRes val label: Int) {
    Plain(R.string.captions_style_plain),
    Block(R.string.captions_style_block),
    WordByWord(R.string.captions_style_word_by_word),
}

internal fun CaptionStyle.choice(): CaptionStyleChoice =
    when (this) {
        CaptionStyle.CLEAN,
        CaptionStyle.MINIMAL -> CaptionStyleChoice.Plain
        CaptionStyle.BOLD -> CaptionStyleChoice.Block
        CaptionStyle.HIGHLIGHT -> CaptionStyleChoice.WordByWord
    }

internal fun CaptionStyleChoice.style(): CaptionStyle =
    when (this) {
        CaptionStyleChoice.Plain -> CaptionStyle.CLEAN
        CaptionStyleChoice.Block -> CaptionStyle.BOLD
        CaptionStyleChoice.WordByWord -> CaptionStyle.HIGHLIGHT
    }

@Composable
fun CaptionsPanel(
    model: StudioEditorModel,
    transcript: Transcript?,
    state: StudioSpeech.State,
    modelStatus: SpeechModelStatus,
    modelBytes: Long,
    onTranscribe: () -> Unit,
    onCancel: () -> Unit,
    onDownloadModel: () -> Unit,
    onUseMobileData: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val project = model.project
    Column(modifier.testTag("studio-captions")) {
        if (transcript == null) {
            SpeechSetup(
                state = state,
                modelStatus = modelStatus,
                modelBytes = modelBytes,
                transcribeAgain = false,
                onTranscribe = onTranscribe,
                onCancel = onCancel,
                onDownloadModel = onDownloadModel,
                onUseMobileData = onUseMobileData,
            )
            if (state == StudioSpeech.State.Idle && modelStatus == SpeechModelStatus.Ready) {
                Text(
                    stringResource(R.string.captions_no_transcript),
                    color = CapTheme.colors.textSecondary,
                    style = CapType.body,
                    modifier = Modifier.padding(vertical = 12.dp),
                )
            }
        } else {
            PanelSwitchRow(
                title = stringResource(R.string.captions_show),
                subtitle = stringResource(R.string.captions_on_device),
                checked = project.captions.enabled,
                onChange = {
                    model.change(project.copy(captions = project.captions.copy(enabled = it)))
                },
                bottomBorder = true,
                modifier = Modifier.testTag("studio-captions-enabled-row"),
            )
            CaptionStyleChoices(model)
            TranscriptLines(model, transcript)
            Text(
                stringResource(R.string.captions_transcript_hint),
                color = CapTheme.colors.textSecondary,
                style = CapType.metadata,
                modifier = Modifier.padding(top = 10.dp),
            )
            if (state != StudioSpeech.State.Idle || modelStatus != SpeechModelStatus.Ready) {
                SpeechSetup(
                    state = state,
                    modelStatus = modelStatus,
                    modelBytes = modelBytes,
                    transcribeAgain = true,
                    onTranscribe = onTranscribe,
                    onCancel = onCancel,
                    onDownloadModel = onDownloadModel,
                    onUseMobileData = onUseMobileData,
                )
            }
        }
    }
}

@Composable
private fun CaptionStyleChoices(model: StudioEditorModel) {
    val hairline = CapTheme.colors.editorHairline
    Column(
        Modifier.fillMaxWidth().drawBehind {
            drawLine(hairline, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx())
            drawLine(
                hairline,
                Offset(0f, size.height),
                Offset(size.width, size.height),
                1.dp.toPx(),
            )
        }
    ) {
        PanelTextChoices(
            options = CaptionStyleChoice.entries.map { it to stringResource(it.label) },
            selected = model.project.captions.style.choice(),
            modifier = Modifier.heightIn(min = 52.dp),
            onSelect = { choice ->
                val project = model.project
                model.change(
                    project.copy(
                        captions = project.captions.copy(enabled = true, style = choice.style())
                    )
                )
            },
            tag = "studio-captions-style",
        )
    }
}

@Composable
private fun TranscriptLines(model: StudioEditorModel, transcript: Transcript) {
    val timeline = model.project.timeline
    val track =
        remember(transcript, timeline.sourceDuration, timeline.clips) {
            CaptionTrack(transcript.words, timeline)
        }
    track.pages.forEachIndexed { index, page ->
        val active = model.outputTime >= page.start && model.outputTime < page.end
        TranscriptLine(
            page = page,
            active = active,
            bottomBorder = index == track.pages.lastIndex,
            onClick = { model.seek(page.start) },
            modifier = Modifier.testTag("transcript-line-$index"),
        )
    }
}

@Composable
private fun TranscriptLine(
    page: CaptionPage,
    active: Boolean,
    bottomBorder: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val hairline = CapTheme.colors.editorHairline
    val color = if (active) CapTheme.colors.editorText else CapTheme.colors.textSecondary
    Row(
        modifier
            .fillMaxWidth()
            .drawBehind {
                drawLine(hairline, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx())
                if (bottomBorder) {
                    drawLine(
                        hairline,
                        Offset(0f, size.height),
                        Offset(size.width, size.height),
                        1.dp.toPx(),
                    )
                }
            }
            .clickable(onClick = onClick)
            .padding(top = 12.dp, bottom = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            CapFormat.timestamp(page.start),
            color = color,
            style = CapType.body.monospacedDigit(),
            modifier = Modifier.widthIn(min = 40.dp),
            maxLines = 1,
        )
        Text(
            page.words.joinToString(" ") { it.text },
            color = color,
            style = CapType.body,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
internal fun SpeechSetup(
    state: StudioSpeech.State,
    modelStatus: SpeechModelStatus,
    modelBytes: Long,
    transcribeAgain: Boolean,
    onTranscribe: () -> Unit,
    onCancel: () -> Unit,
    onDownloadModel: () -> Unit,
    onUseMobileData: () -> Unit,
    pausesWithoutModel: Boolean = false,
) {
    when (state) {
        StudioSpeech.State.Listening,
        is StudioSpeech.State.Transcribing -> SpeechProgressRow(state, onCancel)
        is StudioSpeech.State.Failed ->
            Text(
                stringResource(state.message),
                color = CapTheme.colors.warning,
                style = CapType.body,
                modifier = Modifier.padding(vertical = 12.dp),
            )
        StudioSpeech.State.Idle -> Unit
    }
    if (modelStatus != SpeechModelStatus.Ready) {
        if (pausesWithoutModel && !state.working) {
            TranscribeRow(
                title = stringResource(R.string.cuts_pauses),
                detail = stringResource(R.string.cuts_pauses_without_model),
                label = stringResource(R.string.cuts_find_pauses),
                onClick = onTranscribe,
            )
        }
        SpeechModelRows(modelStatus, modelBytes, onDownloadModel, onUseMobileData)
    } else if (!state.working) {
        TranscribeRow(
            title = stringResource(R.string.captions_show),
            detail = stringResource(R.string.captions_on_device),
            label =
                stringResource(
                    if (transcribeAgain) R.string.captions_transcribe_again
                    else R.string.captions_transcribe
                ),
            onClick = onTranscribe,
        )
    }
}

private val StudioSpeech.State.working: Boolean
    get() = this == StudioSpeech.State.Listening || this is StudioSpeech.State.Transcribing

@Composable
private fun SpeechProgressRow(state: StudioSpeech.State, onCancel: () -> Unit) {
    val hairline = CapTheme.colors.editorHairline
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 68.dp)
            .drawBehind { drawLine(hairline, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx()) }
            .padding(vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        CircularProgressIndicator(
            Modifier.size(20.dp),
            color = CapTheme.colors.editorText,
            strokeWidth = 2.dp,
        )
        Column(Modifier.weight(1f)) {
            Text(
                if (state is StudioSpeech.State.Transcribing) {
                    stringResource(R.string.captions_transcribing, state.percent)
                } else {
                    stringResource(R.string.captions_listening)
                },
                color = CapTheme.colors.editorText,
                style = CapType.body,
            )
            if (state is StudioSpeech.State.Transcribing) {
                Text(
                    timeLeft(LocalResources.current, state.remaining),
                    color = CapTheme.colors.textSecondary,
                    style = CapType.metadata,
                )
            }
        }
        PanelTextButton(
            text = stringResource(R.string.captions_cancel),
            onClick = onCancel,
            tag = "studio-captions-cancel",
        )
    }
}

@Composable
private fun TranscribeRow(title: String, detail: String, label: String, onClick: () -> Unit) {
    val hairline = CapTheme.colors.editorHairline
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 68.dp)
            .drawBehind { drawLine(hairline, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx()) }
            .padding(vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, color = CapTheme.colors.editorText, style = CapType.rowTitle)
            Text(detail, color = CapTheme.colors.textSecondary, style = CapType.metadata)
        }
        PanelTextButton(label, onClick, tag = "studio-transcribe")
    }
}

@Composable
private fun SpeechModelRows(
    status: SpeechModelStatus,
    bytes: Long,
    onDownload: () -> Unit,
    onUseMobileData: () -> Unit,
) {
    if (status == SpeechModelStatus.Unsupported) {
        Text(
            stringResource(R.string.captions_unsupported),
            color = CapTheme.colors.textSecondary,
            style = CapType.body,
            modifier = Modifier.padding(vertical = 12.dp),
        )
        return
    }
    val context = LocalContext.current
    val size = Formatter.formatShortFileSize(context, bytes)
    when (status) {
        SpeechModelStatus.Waiting ->
            SpeechModelRow(
                title = stringResource(R.string.captions_model_waiting),
                subtitle = stringResource(R.string.captions_model_needed, size),
                action = stringResource(R.string.captions_model_use_mobile_data),
                onClick = onUseMobileData,
                warning = false,
            )
        is SpeechModelStatus.Downloading ->
            SpeechModelRow(
                title =
                    stringResource(
                        R.string.captions_model_downloading,
                        (status.received * 100 / status.total).toInt(),
                    ),
                subtitle = stringResource(R.string.captions_model_needed, size),
                action = null,
                onClick = {},
                warning = false,
            )
        is SpeechModelStatus.Failed ->
            SpeechModelRow(
                title =
                    stringResource(
                        if (status.failure == ModelFailure.HASH)
                            R.string.captions_model_failed_check
                        else R.string.captions_model_failed
                    ),
                subtitle = stringResource(R.string.captions_model_needed, size),
                action = stringResource(R.string.captions_try_again),
                onClick = onDownload,
                warning = true,
            )
        else ->
            SpeechModelRow(
                title = stringResource(R.string.settings_captions_model),
                subtitle = stringResource(R.string.captions_model_needed, size),
                action = stringResource(R.string.captions_model_download),
                onClick = onDownload,
                warning = false,
            )
    }
}

@Composable
private fun SpeechModelRow(
    title: String,
    subtitle: String,
    action: String?,
    onClick: () -> Unit,
    warning: Boolean,
) {
    val hairline = CapTheme.colors.editorHairline
    Column(
        Modifier.fillMaxWidth()
            .drawBehind { drawLine(hairline, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx()) }
            .padding(top = 12.dp, bottom = if (action == null) 12.dp else 0.dp)
    ) {
        Text(
            title,
            color = if (warning) CapTheme.colors.warning else CapTheme.colors.editorText,
            style = CapType.rowTitle,
        )
        Text(
            subtitle,
            color = CapTheme.colors.textSecondary,
            style = CapType.metadata,
            modifier = Modifier.padding(top = 2.dp),
        )
        if (action != null) {
            Row(Modifier.heightIn(min = 52.dp), verticalAlignment = Alignment.CenterVertically) {
                PanelTextButton(action, onClick, tag = "studio-speech-model-action")
            }
        }
    }
}

@Composable
fun CleanupPanel(
    cuts: List<Cut>?,
    fillersUnavailable: Boolean,
    state: StudioSpeech.State,
    modelStatus: SpeechModelStatus,
    modelBytes: Long,
    onTranscribe: () -> Unit,
    onCancel: () -> Unit,
    onDownloadModel: () -> Unit,
    onUseMobileData: () -> Unit,
    onSeek: (Double) -> Unit,
    onApply: (List<Cut>) -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val selection = remember(cuts) { CutSelection(cuts.orEmpty()) }
    CapPanelScaffold(
        title = stringResource(R.string.studio_tool_cleanup),
        onDone = {
            onApply(selection.applied)
            onClose()
        },
        modifier = modifier.testTag("studio-cleanup"),
    ) {
        when {
            cuts == null ->
                SpeechSetup(
                    state = state,
                    modelStatus = modelStatus,
                    modelBytes = modelBytes,
                    transcribeAgain = false,
                    onTranscribe = onTranscribe,
                    onCancel = onCancel,
                    onDownloadModel = onDownloadModel,
                    onUseMobileData = onUseMobileData,
                    pausesWithoutModel = true,
                )
            cuts.isEmpty() ->
                Text(
                    stringResource(R.string.cuts_none),
                    color = CapTheme.colors.textSecondary,
                    style = CapType.body,
                    modifier = Modifier.padding(vertical = 12.dp),
                )
            else -> {
                if (fillersUnavailable) {
                    Text(
                        stringResource(R.string.captions_fillers_unavailable),
                        color = CapTheme.colors.textSecondary,
                        style = CapType.metadata,
                        modifier = Modifier.padding(bottom = 10.dp),
                    )
                }
                CleanupSummary(cuts, selection)
                cuts.forEachIndexed { index, cut ->
                    CleanupRow(
                        cut = cut,
                        chosen = selection.isChosen(index),
                        onChoose = { selection.choose(index, it) },
                        onPlay = { onSeek(cut.start) },
                        bottomBorder = index == cuts.lastIndex,
                        modifier = Modifier.testTag("cleanup-cut-$index"),
                    )
                }
                Text(
                    stringResource(R.string.cuts_footer),
                    color = CapTheme.colors.textSecondary,
                    style = CapType.metadata,
                    modifier = Modifier.padding(top = 10.dp),
                )
            }
        }
    }
}

@Composable
private fun CleanupSummary(cuts: List<Cut>, selection: CutSelection) {
    Row(
        Modifier.fillMaxWidth().padding(bottom = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(36.dp),
    ) {
        CleanupMetric(
            cuts.count { !it.uncertain }.toString(),
            stringResource(R.string.cuts_ums_and_silences),
        )
        CleanupMetric(
            CapFormat.timestamp(selection.removedSeconds + 0.5),
            stringResource(R.string.cuts_shorter),
        )
    }
}

@Composable
private fun CleanupMetric(value: String, label: String) {
    Column {
        Text(
            value,
            color = CapTheme.colors.editorText,
            style = CapType.largeMetric.monospacedDigit(),
        )
        Text(label, color = CapTheme.colors.textSecondary, style = CapType.metadata)
    }
}

@Composable
private fun CleanupRow(
    cut: Cut,
    chosen: Boolean,
    onChoose: (Boolean) -> Unit,
    onPlay: () -> Unit,
    bottomBorder: Boolean,
    modifier: Modifier = Modifier,
) {
    val hairline = CapTheme.colors.editorHairline
    val enabled = !cut.uncertain
    val foreground =
        if (chosen && enabled) CapTheme.colors.editorText else CapTheme.colors.textSecondary
    val time = CapFormat.timestamp(cut.start)
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .drawBehind {
                drawLine(hairline, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx())
                if (bottomBorder) {
                    drawLine(
                        hairline,
                        Offset(0f, size.height),
                        Offset(size.width, size.height),
                        1.dp.toPx(),
                    )
                }
            }
            .alpha(if (enabled) 1f else 0.55f),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            time,
            color = foreground,
            style = CapType.body.monospacedDigit(),
            modifier = Modifier.widthIn(min = 40.dp),
            maxLines = 1,
        )
        Text(
            cutLabel(cut, chosen),
            Modifier.weight(1f),
            color = foreground,
            style = CapType.body,
        )
        Icon(
            painter = painterResource(R.drawable.ic_cap_play),
            contentDescription = stringResource(R.string.cuts_play, time),
            tint = foreground,
            modifier = Modifier.size(44.dp).clickable(onClick = onPlay).padding(12.dp).size(20.dp),
        )
        CapSwitch(
            checked = chosen,
            onCheckedChange = onChoose,
            enabled = enabled,
            contentDescription =
                if (cut.kind == CutKind.SILENCE) {
                    stringResource(R.string.cuts_remove_silence, time)
                } else {
                    stringResource(R.string.cuts_remove_filler, time, fillerWord(cut))
                },
        )
    }
}

@Composable
private fun cutLabel(cut: Cut, chosen: Boolean): String {
    val resources = LocalResources.current
    if (cut.kind == CutKind.SILENCE) {
        return stringResource(R.string.cuts_silence, secondsText(resources, cut.end - cut.start))
    }
    val locale = LocalLocale.current.platformLocale
    val word =
        fillerWord(cut).replaceFirstChar {
            if (it.isLowerCase()) it.titlecase(locale) else it.toString()
        }
    return when {
        cut.uncertain -> stringResource(R.string.cuts_filler_uncertain, word)
        !chosen -> stringResource(R.string.cuts_kept, word)
        else -> word
    }
}

private fun fillerWord(cut: Cut): String = cut.label.trim(',', '.', '!', '?')

private fun secondsText(resources: Resources, value: Double): String {
    val rounded = (value * 10).roundToInt() / 10.0
    val formatted =
        if (rounded == rounded.toLong().toDouble()) rounded.toLong().toString()
        else String.format(Locale.getDefault(), "%.1f", rounded)
    return resources.getQuantityString(
        R.plurals.cuts_seconds,
        if (rounded == 1.0) 1 else 2,
        formatted,
    )
}

class CutSelection(private val cuts: List<Cut>) {
    private val chosen =
        androidx.compose.runtime.mutableStateListOf(
            *cuts.map { it.remove && !it.uncertain }.toTypedArray()
        )

    val applied: List<Cut>
        get() = cuts.filterIndexed { index, cut -> chosen[index] && !cut.uncertain }

    val removedSeconds: Double
        get() = CutList.removedSeconds(applied.map { it.copy(remove = true) })

    fun isChosen(index: Int): Boolean = chosen[index]

    fun choose(index: Int, value: Boolean) {
        if (!cuts[index].uncertain) chosen[index] = value
    }
}
