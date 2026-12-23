package so.cap.mobile.features.studio

import android.text.format.Formatter
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.kit.CaptionStyle
import so.cap.kit.ModelFailure
import so.cap.kit.Transcript
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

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
                stringResource(R.string.captions_edit_words),
                { model.choose(StudioEditorModel.Tool.WORDS) },
                Modifier.testTag("studio-captions-words"),
                foreground = CapTheme.colors.link,
            )
            if (state != StudioSpeech.State.Idle) {
                SpeechSetup(
                    state = state,
                    modelStatus = modelStatus,
                    modelBytes = modelBytes,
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
private fun SpeechSetup(
    state: StudioSpeech.State,
    modelStatus: SpeechModelStatus,
    modelBytes: Long,
    onTranscribe: () -> Unit,
    onCancel: () -> Unit,
    onDownloadModel: () -> Unit,
    onUseMobileData: () -> Unit,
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
            if (state.message == R.string.captions_no_audio) return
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
                    else -> R.string.captions_transcribe
                }
            ),
            onTranscribe,
            Modifier.fillMaxWidth().testTag("studio-transcribe"),
            background = CapTheme.colors.selectedTray,
        )
        return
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
