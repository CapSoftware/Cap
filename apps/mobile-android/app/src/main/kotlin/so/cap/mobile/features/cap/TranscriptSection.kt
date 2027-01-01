package so.cap.mobile.features.cap

import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import java.text.Normalizer
import java.util.Locale
import so.cap.kit.CapFormat
import so.cap.kit.TranscriptCue
import so.cap.kit.TranscriptExport
import so.cap.mobile.R
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.features.cap.CapDetailModel.Transcript

internal fun LazyListScope.transcriptSection(
    model: CapDetailModel,
    player: CapPlayer?,
    query: String,
    onQuery: (String) -> Unit,
) {
    when (val transcript = model.transcript) {
        Transcript.Idle,
        Transcript.Loading ->
            item(key = TRANSCRIPT_LOADING_KEY) {
                Column(
                    Modifier.fillMaxWidth().heightIn(min = 160.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterVertically),
                ) {
                    CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
                    Text(
                        stringResource(R.string.transcript_loading),
                        color = CapTheme.colors.onCanvasSecondary,
                        style = CapType.control,
                    )
                }
            }
        is Transcript.Unavailable ->
            item(key = TRANSCRIPT_NONE_KEY) {
                EmptyState(
                    icon = R.drawable.ic_closed_caption,
                    title =
                        stringResource(
                            when (transcript.message) {
                                R.string.transcript_processing ->
                                    R.string.viewer_preparing_transcript
                                R.string.transcript_failed -> R.string.viewer_transcript_failed
                                R.string.transcript_no_audio -> R.string.viewer_no_audio
                                else -> R.string.transcript_none
                            }
                        ),
                    description = stringResource(transcript.message),
                    actions =
                        if (transcript.message == R.string.transcript_failed) {
                            {
                                TextButton(onClick = { model.refresh() }) {
                                    Text(
                                        stringResource(R.string.home_try_again),
                                        color = CapTheme.colors.link,
                                    )
                                }
                            }
                        } else null,
                )
            }
        is Transcript.Loaded -> {
            val cues = transcript.cues
            val trimmed = query.trim()
            val visible = filterCues(cues, trimmed)
            if (visible.isEmpty()) {
                item(key = TRANSCRIPT_NO_RESULTS_KEY) {
                    EmptyState(
                        icon = R.drawable.ic_search,
                        title = stringResource(R.string.transcript_no_results, trimmed),
                        description = stringResource(R.string.transcript_no_results_hint),
                        actions = {
                            TextButton(onClick = { onQuery("") }) {
                                Text(
                                    stringResource(R.string.transcript_clear),
                                    color = CapTheme.colors.link,
                                )
                            }
                        },
                    )
                }
            } else {
                if (trimmed.isNotEmpty()) {
                    item(key = "matches") {
                        Text(
                            "${visible.size}/${cues.size}",
                            modifier = Modifier.padding(horizontal = CapTheme.pageMargin),
                            color = CapTheme.colors.onCanvasSecondary,
                            style = CapType.secondary.monospacedDigit(),
                        )
                    }
                }
                items(visible, key = { "cue-${it.id}" }) { cue ->
                    TranscriptRow(
                        cue,
                        cues,
                        player,
                        Modifier.padding(horizontal = CapTheme.spacing),
                    )
                }
            }
        }
    }
}

internal fun filterCues(cues: List<TranscriptCue>, query: String): List<TranscriptCue> {
    if (query.isEmpty()) return cues
    val folded = query.folded()
    return cues.filter { folded in it.text.folded() }
}

private val marks = Regex("\\p{Mn}+")

private fun String.folded(): String =
    Normalizer.normalize(this, Normalizer.Form.NFD).replace(marks, "").lowercase(Locale.ROOT)

@Composable
internal fun TranscriptSearch(
    model: CapDetailModel,
    cues: List<TranscriptCue>,
    toasts: ToastCenter,
    state: TextFieldState,
    modifier: Modifier,
) {
    val colors = CapTheme.colors
    val label = stringResource(R.string.transcript_search)
    var focused by remember { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val searching = focused || state.text.isNotEmpty()
    Row(
        modifier.fillMaxWidth().background(colors.canvas),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BasicTextField(
            state = state,
            modifier =
                Modifier.weight(1f)
                    .semantics { contentDescription = label }
                    .onFocusChanged {
                        if (it.isFocused && !focused) model.requestSectionReveal()
                        focused = it.isFocused
                    },
            lineLimits = TextFieldLineLimits.SingleLine,
            textStyle = CapType.bodyText.copy(color = colors.onCanvas),
            cursorBrush = SolidColor(colors.link),
            decorator = { field ->
                Row(
                    Modifier.fillMaxWidth()
                        .heightIn(min = 52.dp)
                        .background(
                            if (searching) colors.panel else Color.Transparent,
                            RoundedCornerShape(12.dp),
                        )
                        .padding(start = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (searching)
                        Icon(
                            painterResource(R.drawable.ic_cap_search),
                            null,
                            tint = colors.onCanvasSecondary,
                        )
                    Box(Modifier.weight(1f)) {
                        if (state.text.isEmpty()) {
                            Text(
                                stringResource(R.string.viewer_search),
                                color = if (searching) colors.onCanvasSecondary else colors.link,
                                style = CapType.control,
                            )
                        }
                        field()
                    }
                    if (searching) {
                        CapIconButton(
                            R.drawable.ic_close,
                            stringResource(R.string.transcript_clear),
                            onClick = {
                                state.clearText()
                                focus.clearFocus()
                            },
                            tint = colors.onCanvasSecondary,
                        )
                    }
                }
            },
        )
        if (!searching) TranscriptOptions(model.detail?.cap?.title, cues, toasts)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun TranscriptOptions(title: String?, cues: List<TranscriptCue>, toasts: ToastCenter) {
    val context = LocalContext.current
    var copyOpen by remember { mutableStateOf(false) }
    val subject = title ?: stringResource(R.string.cap_section_transcript)
    val colors = CapTheme.colors
    val compact = LocalDensity.current.fontScale > 1.25f
    val share = {
        val send =
            Intent(Intent.ACTION_SEND)
                .setType("text/plain")
                .putExtra(Intent.EXTRA_TEXT, TranscriptExport.plainText(cues))
                .putExtra(Intent.EXTRA_SUBJECT, subject)
                .putExtra(Intent.EXTRA_TITLE, subject)
        context.startActivity(Intent.createChooser(send, null))
    }
    if (compact) {
        CapIconButton(
            R.drawable.ic_content_copy,
            stringResource(R.string.transcript_copy),
            onClick = { copyOpen = true },
            tint = colors.link,
        )
        CapIconButton(
            R.drawable.ic_share,
            stringResource(R.string.transcript_share),
            onClick = share,
            tint = colors.link,
        )
    } else {
        TextButton(onClick = { copyOpen = true }) {
            Text(stringResource(R.string.viewer_copy), color = colors.link, style = CapType.control)
        }
        TextButton(onClick = share) {
            Text(
                stringResource(R.string.cap_action_share),
                color = colors.link,
                style = CapType.control,
            )
        }
    }
    if (copyOpen) {
        ModalBottomSheet(
            onDismissRequest = { copyOpen = false },
            containerColor = colors.canvas,
            contentColor = colors.onCanvas,
            dragHandle = null,
        ) {
            Column(
                Modifier.fillMaxWidth()
                    .padding(horizontal = CapTheme.compactMargin, vertical = 12.dp)
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        stringResource(R.string.viewer_copy_transcript),
                        modifier = Modifier.weight(1f),
                        style = CapType.panelHeading,
                    )
                    CapIconButton(
                        R.drawable.ic_close,
                        stringResource(R.string.action_cancel),
                        onClick = { copyOpen = false },
                    )
                }
                for (includeTimes in listOf(true, false)) {
                    Text(
                        stringResource(
                            if (includeTimes) R.string.transcript_copy_timestamps
                            else R.string.transcript_copy
                        ),
                        style = CapType.control,
                        modifier =
                            Modifier.fillMaxWidth()
                                .heightIn(min = 56.dp)
                                .clickable(role = Role.Button) {
                                    copyOpen = false
                                    val text =
                                        if (includeTimes) TranscriptExport.timestamped(cues)
                                        else TranscriptExport.plainText(cues)
                                    copyTranscript(context, text, toasts)
                                }
                                .padding(vertical = 16.dp),
                    )
                }
            }
        }
    }
}

private fun copyTranscript(context: Context, text: String, toasts: ToastCenter) {
    copyPlainText(context, R.string.cap_section_transcript, text)
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        toasts.show(context.getString(R.string.transcript_copied), R.drawable.ic_content_copy)
    }
}

@Composable
private fun TranscriptRow(
    cue: TranscriptCue,
    cues: List<TranscriptCue>,
    player: CapPlayer?,
    modifier: Modifier,
) {
    val isActive by
        remember(cue, cues, player) {
            derivedStateOf {
                player != null &&
                    TranscriptCue.active(cues, player.scrubTime ?: player.currentTime)?.id == cue.id
            }
        }
    TimedTextRow(cue.start, cue.text, isActive, player, modifier)
}

@Composable
internal fun TimedTextRow(
    seconds: Double,
    text: String,
    active: Boolean,
    player: CapPlayer?,
    modifier: Modifier,
    label: String? = null,
) {
    val colors = CapTheme.colors
    val stamp = CapFormat.timestamp(seconds)
    val tint by
        animateColorAsState(
            if (active) colors.link.copy(alpha = if (CapTheme.isDark) 0.18f else 0.10f)
            else Color.Transparent,
            CapMotion.tick(),
        )
    val play = stringResource(R.string.transcript_play_from, spokenTime(seconds))
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .clip(RoundedCornerShape(12.dp))
            .background(tint)
            .then(
                if (player != null)
                    Modifier.clickable(role = Role.Button, onClickLabel = play) {
                        player.seek(seconds)
                    }
                else Modifier
            )
            .semantics(mergeDescendants = true) {
                selected = active
                if (label != null) contentDescription = label
            }
            .padding(horizontal = 12.dp, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            stamp,
            modifier = Modifier.widthIn(min = 44.dp),
            color = if (player == null) colors.onCanvasSecondary else colors.link,
            style = if (player == null) CapType.bodyText.monospacedDigit() else CapType.timeLink,
        )
        Text(
            text,
            modifier = Modifier.weight(1f),
            color = colors.onCanvas,
            style = if (active) CapType.control else CapType.bodyText,
        )
    }
}

private const val TRANSCRIPT_LOADING_KEY = "transcript-loading"
private const val TRANSCRIPT_NONE_KEY = "transcript-none"
private const val TRANSCRIPT_NO_RESULTS_KEY = "transcript-no-results"
