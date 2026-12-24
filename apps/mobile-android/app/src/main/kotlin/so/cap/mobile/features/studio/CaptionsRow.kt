package so.cap.mobile.features.studio

import android.text.format.Formatter
import androidx.annotation.StringRes
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import java.util.Locale
import so.cap.kit.CaptionSettings
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack
import so.cap.kit.EditTimeline
import so.cap.kit.SpokenWord
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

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

/**
 * One tap from no captions to words on the picture. If the phone has no speech model yet, [begin]
 * fetches it and the listening starts by itself when it arrives.
 */
class SpeechStart(private val listen: () -> Unit, private val fetch: () -> Unit) {
    var isFetching by mutableStateOf(false)
        private set

    fun begin(model: SpeechModelStatus) {
        when (model) {
            SpeechModelStatus.Ready -> listen()
            SpeechModelStatus.Unsupported -> Unit
            else -> {
                isFetching = true
                fetch()
            }
        }
    }

    fun follow(model: SpeechModelStatus) {
        if (!isFetching || model != SpeechModelStatus.Ready) return
        isFetching = false
        listen()
    }

    fun stop() {
        isFetching = false
    }
}

class CaptionsState(
    /** What was said, or null before anyone has listened. */
    val words: List<SpokenWord>?,
    val speech: StudioSpeech.State,
    val model: SpeechModelStatus,
    val modelBytes: Long,
    val isFetching: Boolean,
)

class CaptionsActions(
    val onBegin: () -> Unit,
    val onStop: () -> Unit,
    val onUseMobileData: () -> Unit,
)

/** The caption styles as they look on the video. Choosing the first one also writes the words. */
@Composable
internal fun CaptionsRow(
    model: StudioEditorModel,
    state: CaptionsState,
    actions: CaptionsActions,
    modifier: Modifier = Modifier,
) {
    val captions = model.project.captions
    val haptics = rememberCapHaptics()
    fun change(next: CaptionSettings) {
        haptics.detent()
        model.change(model.project.copy(captions = next))
    }
    val offered = state.words != null || state.model != SpeechModelStatus.Unsupported
    Row(modifier.testTag("studio-captions"), verticalAlignment = Alignment.CenterVertically) {
        BackButton(model::closePanel)
        LazyRow(
            Modifier.weight(1f).fillMaxHeight().selectableGroup(),
            contentPadding = PaddingValues(end = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            item("status") { CaptionsStatus(state, actions) }
            if (!offered) return@LazyRow
            item("off") {
                StyleCard(
                    stringResource(R.string.captions_off),
                    !captions.enabled,
                    "studio-captions-style-off",
                    { change(captions.copy(enabled = false)) },
                ) {
                    Icon(
                        painterResource(CapIcons.CaptionsOff),
                        null,
                        Modifier.size(22.dp),
                        tint = CapTheme.colors.onCanvasSecondary,
                    )
                }
            }
            items(CaptionStyleChoice.entries) { choice ->
                StyleCard(
                    stringResource(choice.label),
                    captions.enabled && captions.style.choice() == choice,
                    "studio-captions-style-${choice.name.lowercase(Locale.ROOT)}",
                    {
                        change(captions.copy(enabled = true, style = choice.style()))
                        if (state.words == null) actions.onBegin()
                    },
                ) {
                    StyleSample(choice.style(), Modifier.fillMaxSize())
                }
            }
            if (!state.words.isNullOrEmpty())
                item("words") {
                    ActionButton(
                        StudioAction(
                            stringResource(R.string.captions_edit_words),
                            CapIcons.Words,
                            "studio-captions-words",
                        ) {
                            model.choose(StudioEditorModel.Tool.WORDS)
                        },
                        width = null,
                    )
                }
        }
    }
}

@Composable
private fun CaptionsStatus(state: CaptionsState, actions: CaptionsActions) {
    val size = Formatter.formatShortFileSize(LocalContext.current, state.modelBytes)
    val stop = R.string.captions_stop to actions.onStop
    val again = R.string.captions_try_again to actions.onBegin
    val speech = state.speech
    val model = state.model
    val (text, action) =
        when {
            speech is StudioSpeech.State.Transcribing ->
                stringResource(R.string.captions_writing, speech.percent) to stop
            speech == StudioSpeech.State.Listening ->
                stringResource(R.string.captions_hearing) to stop
            speech is StudioSpeech.State.Failed ->
                stringResource(speech.message) to
                    again.takeIf { speech.message != R.string.captions_no_audio }
            state.words != null ->
                if (state.words.isEmpty()) stringResource(R.string.captions_no_speech) to null
                else return
            model == SpeechModelStatus.Unsupported ->
                stringResource(R.string.captions_unsupported) to null
            model == SpeechModelStatus.Waiting && state.isFetching ->
                stringResource(R.string.captions_waiting, size) to
                    (R.string.captions_model_use_mobile_data to actions.onUseMobileData)
            model is SpeechModelStatus.Failed && state.isFetching ->
                stringResource(R.string.captions_fetch_failed) to again
            state.isFetching -> {
                val share =
                    (model as? SpeechModelStatus.Downloading)?.let {
                        (it.received * 100 / it.total.coerceAtLeast(1)).toInt()
                    }
                stringResource(R.string.captions_fetching, share ?: 0, size) to stop
            }
            model == SpeechModelStatus.Ready -> stringResource(R.string.captions_on_device) to null
            else ->
                stringResource(R.string.captions_first_time, size.replace(' ', '\u00A0')) to null
        }
    Row(
        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        TrayStatus(
            text,
            action?.let { stringResource(it.first) },
            "studio-captions-action",
            action?.second ?: {},
            if (speech == StudioSpeech.State.Idle && !state.isFetching && action == null) 108.dp
            else 196.dp,
        )
    }
}

private val CardShape = RoundedCornerShape(8.dp)

@Composable
private fun StyleCard(
    label: String,
    selected: Boolean,
    tag: String,
    onClick: () -> Unit,
    content: @Composable () -> Unit,
) {
    Column(
        Modifier.fillMaxHeight()
            .clip(RoundedCornerShape(12.dp))
            .selectable(selected, role = Role.RadioButton, onClick = onClick)
            .testTag(tag)
            .padding(horizontal = 2.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
    ) {
        Box(
            Modifier.size(92.dp, 42.dp)
                .clip(CardShape)
                .background(CapTheme.colors.panel)
                .then(if (selected) Modifier.border(2.dp, Color.White, CardShape) else Modifier),
            contentAlignment = Alignment.Center,
        ) {
            content()
        }
        Text(
            label,
            style = CapType.caption,
            color = if (selected) Color.White else CapTheme.colors.onCanvasSecondary,
            maxLines = 1,
        )
    }
}

/** The painter of the real captions, with two words, so a card never promises another look. */
@Composable
private fun StyleSample(style: CaptionStyle, modifier: Modifier) {
    val first = stringResource(R.string.captions_sample_first)
    val second = stringResource(R.string.captions_sample_second)
    val sample =
        remember(style, first, second) {
            val words = listOf(SpokenWord(first, 0.0, 1.0, 1.0), SpokenWord(second, 1.0, 2.0, 1.0))
            val painter = CaptionPainter(style, SAMPLE_SIZE, SAMPLE_SIZE)
            CaptionTrack(words, EditTimeline(2.0)).at(0.5)?.let {
                Triple(painter, it, painter.bounds(it, CaptionSettings.DEFAULT_LIFT))
            }
        } ?: return
    val (painter, frame, bounds) = sample
    Canvas(modifier) {
        val fit = 0.84f * minOf(size.width / bounds.width(), size.height / bounds.height())
        withTransform({
            translate(center.x, center.y)
            scale(fit, fit, Offset.Zero)
            translate(-bounds.centerX(), -bounds.centerY())
        }) {
            drawIntoCanvas { painter.draw(it.nativeCanvas, frame) }
        }
    }
}

private const val SAMPLE_SIZE = 1000
