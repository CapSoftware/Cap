package so.cap.mobile.features.cap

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
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import java.text.Normalizer
import java.util.Locale
import so.cap.kit.CapFormat
import so.cap.kit.TranscriptCue
import so.cap.mobile.R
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
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = CapType.footnote,
                    )
                }
            }
        is Transcript.Unavailable ->
            item(key = TRANSCRIPT_NONE_KEY) {
                EmptyState(
                    icon = R.drawable.ic_closed_caption,
                    title = stringResource(R.string.transcript_none),
                    description = stringResource(transcript.message),
                )
            }
        is Transcript.Loaded -> {
            val cues = transcript.cues
            item(key = TRANSCRIPT_SEARCH_KEY) {
                TranscriptSearch(
                    model,
                    query,
                    onQuery,
                    Modifier.padding(horizontal = CapTheme.spacing),
                )
            }
            val trimmed = query.trim()
            val visible = filterCues(cues, trimmed)
            if (visible.isEmpty()) {
                item(key = TRANSCRIPT_NO_RESULTS_KEY) {
                    EmptyState(
                        icon = R.drawable.ic_search,
                        title = stringResource(R.string.transcript_no_results, trimmed),
                        description = stringResource(R.string.transcript_no_results_hint),
                    )
                }
            } else {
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
private fun TranscriptSearch(
    model: CapDetailModel,
    query: String,
    onQuery: (String) -> Unit,
    modifier: Modifier,
) {
    val secondary = MaterialTheme.colorScheme.onSurfaceVariant
    val label = stringResource(R.string.transcript_search)
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        TextField(
            value = query,
            onValueChange = onQuery,
            modifier =
                Modifier.weight(1f)
                    .semantics { contentDescription = label }
                    .onFocusChanged { if (it.isFocused) model.requestSectionReveal() },
            placeholder = { Text(label) },
            leadingIcon = {
                Icon(
                    painterResource(R.drawable.ic_search),
                    contentDescription = null,
                    tint = secondary,
                )
            },
            trailingIcon =
                if (query.isNotEmpty()) {
                    {
                        IconButton(onClick = { onQuery("") }) {
                            Icon(
                                painterResource(R.drawable.ic_cancel),
                                contentDescription = stringResource(R.string.transcript_clear),
                                tint = secondary,
                            )
                        }
                    }
                } else {
                    null
                },
            singleLine = true,
            shape = RoundedCornerShape(50),
            colors =
                TextFieldDefaults.colors(
                    focusedContainerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                    unfocusedContainerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                    focusedIndicatorColor = Color.Transparent,
                    unfocusedIndicatorColor = Color.Transparent,
                    disabledIndicatorColor = Color.Transparent,
                ),
        )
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
                player != null && TranscriptCue.active(cues, player.currentTime)?.id == cue.id
            }
        }
    val accent = MaterialTheme.colorScheme.primary
    val secondary = MaterialTheme.colorScheme.onSurfaceVariant
    val stamp = CapFormat.timestamp(cue.start)
    Box(modifier) {
        Row(
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(10.dp))
                .background(if (isActive) accent.copy(alpha = 0.1f) else Color.Transparent)
                .clickable(onClickLabel = stringResource(R.string.transcript_play_from, stamp)) {
                    player?.seek(cue.start)
                }
                .padding(horizontal = 10.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                stamp,
                modifier = Modifier.widthIn(min = 44.dp).alignByBaseline(),
                color = if (isActive) accent else secondary,
                style = CapType.caption.copy(fontWeight = FontWeight.SemiBold).monospacedDigit(),
            )
            Text(
                cue.text,
                modifier = Modifier.weight(1f).alignByBaseline(),
                color = if (isActive) MaterialTheme.colorScheme.onSurface else secondary,
                style = CapType.body,
            )
        }
    }
}

private const val TRANSCRIPT_LOADING_KEY = "transcript-loading"
private const val TRANSCRIPT_NONE_KEY = "transcript-none"
private const val TRANSCRIPT_SEARCH_KEY = "transcript-search"
private const val TRANSCRIPT_NO_RESULTS_KEY = "transcript-no-results"
