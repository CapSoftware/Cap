package so.cap.mobile.features.studio

import android.content.res.Resources
import android.text.format.Formatter
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CheckboxDefaults
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLocale
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import java.util.Locale
import kotlin.math.roundToInt
import so.cap.kit.CapFormat
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack
import so.cap.kit.Cut
import so.cap.kit.CutKind
import so.cap.kit.CutList
import so.cap.kit.ModelFailure
import so.cap.kit.Transcript
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPanelScaffold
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
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.bodyText,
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
                modifier = Modifier.testTag("studio-captions-enabled-row"),
            )
            CaptionStyleChoices(model)
            EditorAction(
                stringResource(R.string.captions_cleanup),
                { model.choose(StudioEditorModel.Tool.CLEANUP) },
                Modifier.fillMaxWidth(),
                icon = CapIcons.Cut,
                foreground = CapTheme.colors.link,
            )
            TranscriptLines(model, transcript)
            Text(
                stringResource(R.string.captions_transcript_hint),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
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
    PanelTextChoices(
        options = CaptionStyleChoice.entries.map { it to stringResource(it.label) },
        selected = model.project.captions.style.choice(),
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

@Composable
private fun TranscriptLines(model: StudioEditorModel, transcript: Transcript) {
    val timeline = model.project.timeline
    val track =
        remember(transcript, timeline.sourceDuration, timeline.clips) {
            CaptionTrack(transcript.words, timeline)
        }
    track.pages.forEachIndexed { index, page ->
        val active = model.outputTime >= page.start && model.outputTime < page.end
        Row(
            Modifier.fillMaxWidth()
                .heightIn(min = 52.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(if (active) CapTheme.colors.selectedTray else Color.Transparent)
                .testTag("transcript-line-$index")
                .clickable(role = Role.Button) { model.seek(page.start) }
                .padding(horizontal = 6.dp, vertical = 10.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                CapFormat.timestamp(page.start),
                style = CapType.timeLink,
                color = CapTheme.colors.link,
            )
            Text(
                page.words.joinToString(" ") { it.text },
                Modifier.weight(1f),
                style = CapType.bodyText,
                color = Color.White,
            )
        }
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
        is StudioSpeech.State.Transcribing -> {
            if (state is StudioSpeech.State.Transcribing) {
                EditorMessage(
                    stringResource(R.string.captions_transcribing, state.percent),
                    timeLeft(LocalResources.current, state.remaining),
                )
                EditorProgress(state.percent / 100f)
            } else {
                EditorMessage(stringResource(R.string.captions_listening))
                LinearProgressIndicator(
                    modifier = Modifier.fillMaxWidth().padding(bottom = 12.dp),
                    color = CapTheme.colors.link,
                    trackColor = CapTheme.colors.selectedTray,
                )
            }
            EditorAction(
                stringResource(R.string.captions_cancel),
                onCancel,
                Modifier.fillMaxWidth().testTag("studio-captions-cancel"),
                background = CapTheme.colors.selectedTray,
            )
            return
        }
        is StudioSpeech.State.Failed -> {
            EditorMessage(stringResource(R.string.captions_stopped), stringResource(state.message))
            if (
                state.message == R.string.captions_no_audio ||
                    state.message == R.string.captions_too_long
            )
                return
        }
        StudioSpeech.State.Idle -> Unit
    }
    if (modelStatus == SpeechModelStatus.Ready) {
        if (state == StudioSpeech.State.Idle) {
            EditorMessage(
                stringResource(R.string.captions_ready),
                stringResource(R.string.captions_on_device),
            )
        }
        EditorAction(
            stringResource(
                when {
                    state is StudioSpeech.State.Failed -> R.string.captions_try_again
                    transcribeAgain -> R.string.captions_transcribe_again
                    else -> R.string.captions_transcribe
                }
            ),
            onTranscribe,
            Modifier.fillMaxWidth().testTag("studio-transcribe"),
            background = CapTheme.colors.selectedTray,
        )
        return
    }
    if (pausesWithoutModel) {
        EditorMessage(
            stringResource(R.string.cuts_pauses),
            stringResource(R.string.cuts_pauses_without_model),
        )
        EditorAction(
            stringResource(R.string.cuts_find_pauses),
            onTranscribe,
            Modifier.fillMaxWidth().testTag("studio-transcribe"),
            background = CapTheme.colors.action,
        )
    }
    val size = Formatter.formatShortFileSize(LocalContext.current, modelBytes)
    val detail = stringResource(R.string.captions_model_needed, size)
    val button = Modifier.fillMaxWidth().testTag("studio-speech-model-action")
    when (modelStatus) {
        SpeechModelStatus.Unsupported ->
            EditorMessage(
                stringResource(R.string.captions_unavailable),
                stringResource(R.string.captions_unsupported),
            )
        SpeechModelStatus.Waiting -> {
            EditorMessage(stringResource(R.string.captions_model_waiting), detail)
            EditorAction(
                stringResource(R.string.captions_model_use_mobile_data),
                onUseMobileData,
                button,
                background = CapTheme.colors.selectedTray,
            )
        }
        is SpeechModelStatus.Downloading -> {
            val progress =
                (modelStatus.received.toFloat() / modelStatus.total.coerceAtLeast(1)).coerceIn(
                    0f,
                    1f,
                )
            EditorMessage(
                stringResource(R.string.captions_model_downloading, (progress * 100).toInt()),
                detail,
            )
            EditorProgress(progress)
        }
        is SpeechModelStatus.Failed -> {
            EditorMessage(
                stringResource(
                    if (modelStatus.failure == ModelFailure.HASH)
                        R.string.captions_model_failed_check
                    else R.string.captions_model_failed
                ),
                detail,
            )
            EditorAction(
                stringResource(R.string.captions_try_again),
                onDownloadModel,
                button,
                background = CapTheme.colors.selectedTray,
            )
        }
        else -> {
            EditorMessage(stringResource(R.string.settings_captions_model), detail)
            EditorAction(
                stringResource(R.string.captions_model_download),
                onDownloadModel,
                button,
                background = CapTheme.colors.selectedTray,
            )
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
    onPlay: (Cut) -> Unit,
    onApply: (List<Cut>) -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
    previewing: Boolean = false,
    onStopPreview: () -> Unit = {},
) {
    val selection = remember(cuts) { CutSelection(cuts.orEmpty()) }
    CapPanelScaffold(
        title = stringResource(R.string.studio_tool_cleanup),
        onDone = onClose,
        modifier = modifier.testTag("studio-cleanup"),
    ) {
        when {
            cuts == null ->
                SpeechSetup(
                    state,
                    modelStatus,
                    modelBytes,
                    false,
                    onTranscribe,
                    onCancel,
                    onDownloadModel,
                    onUseMobileData,
                    pausesWithoutModel = true,
                )
            cuts.isEmpty() -> {
                EditorMessage(stringResource(R.string.cuts_none))
                EditorAction(
                    stringResource(R.string.cap_done),
                    onClose,
                    Modifier.fillMaxWidth(),
                    foreground = CapTheme.colors.link,
                )
            }
            else -> {
                if (fillersUnavailable) {
                    Text(
                        stringResource(R.string.captions_fillers_unavailable),
                        color = CapTheme.colors.onCanvasSecondary,
                        style = CapType.secondary,
                    )
                }
                cuts.forEachIndexed { index, cut ->
                    val time = CapFormat.timestamp(cut.start)
                    val chosen = selection.isChosen(index)
                    val play = stringResource(R.string.cuts_play, time)
                    val remove =
                        if (cut.kind == CutKind.SILENCE)
                            stringResource(R.string.cuts_remove_silence, time)
                        else stringResource(R.string.cuts_remove_filler, time, fillerWord(cut))
                    Row(
                        Modifier.fillMaxWidth().heightIn(min = 52.dp).testTag("cleanup-cut-$index"),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            time,
                            Modifier.widthIn(min = 48.dp)
                                .heightIn(min = 48.dp)
                                .semantics { contentDescription = play }
                                .clickable(role = Role.Button) { onPlay(cut) }
                                .wrapContentSize(Alignment.CenterStart),
                            color = CapTheme.colors.link,
                            style = CapType.timeLink,
                        )
                        Text(
                            cutLabel(cut, chosen),
                            Modifier.weight(1f),
                            color =
                                if (cut.uncertain) CapTheme.colors.onCanvasSecondary
                                else Color.White,
                            style = CapType.bodyText,
                        )
                        if (cut.kind == CutKind.FILLER) {
                            Text(
                                secondsText(LocalResources.current, cut.end - cut.start),
                                style = CapType.secondary,
                                color = CapTheme.colors.onCanvasSecondary,
                            )
                        }
                        Checkbox(
                            checked = chosen,
                            onCheckedChange = { selection.choose(index, it) },
                            enabled = !cut.uncertain,
                            modifier = Modifier.semantics { contentDescription = remove },
                            colors =
                                CheckboxDefaults.colors(
                                    checkedColor = CapTheme.colors.link,
                                    checkmarkColor = CapTheme.colors.viewer,
                                    uncheckedColor = CapTheme.colors.onCanvasSecondary,
                                ),
                        )
                    }
                }
                val applied = selection.applied
                FlowRow(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    EditorAction(
                        stringResource(
                            if (previewing) R.string.cuts_stop_preview else R.string.cuts_preview
                        ),
                        { if (previewing) onStopPreview() else applied.firstOrNull()?.let(onPlay) },
                        enabled = previewing || applied.isNotEmpty(),
                        foreground = CapTheme.colors.link,
                    )
                    EditorAction(
                        stringResource(R.string.cuts_remove_selected),
                        {
                            onStopPreview()
                            onApply(applied)
                        },
                        Modifier.testTag("cleanup-apply"),
                        enabled = applied.isNotEmpty(),
                        background = CapTheme.colors.action,
                    )
                }
                FlowRow(
                    Modifier.fillMaxWidth().padding(top = 8.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        cuts.count { !it.uncertain }.toString(),
                        color = Color.White,
                        style = CapType.secondary,
                    )
                    Text(
                        stringResource(R.string.cuts_ums_and_silences),
                        color = CapTheme.colors.onCanvasSecondary,
                        style = CapType.secondary,
                    )
                    Text(
                        CapFormat.timestamp(selection.removedSeconds + 0.5),
                        color = Color.White,
                        style = CapType.secondary.monospacedDigit(),
                    )
                    Text(
                        stringResource(R.string.cuts_shorter),
                        color = CapTheme.colors.onCanvasSecondary,
                        style = CapType.secondary,
                    )
                }
                Text(
                    stringResource(R.string.cuts_footer),
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.secondary,
                )
            }
        }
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
