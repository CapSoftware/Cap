package so.cap.mobile.features.studio

import android.text.format.Formatter
import androidx.annotation.StringRes
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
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
import androidx.compose.ui.draw.alpha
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
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.util.Locale
import so.cap.kit.CaptionSettings
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack
import so.cap.kit.EditTimeline
import so.cap.kit.SpokenWord
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit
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
    val connection: Connection = Connection.METERED,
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
    val status = status(state, actions)
    BoxWithConstraints(modifier) {
        if (maxHeight >= 240.dp)
            CaptionsPage(model, state, actions, status, ::change, Modifier.fillMaxSize())
        else CaptionsLine(model, state, actions, status, ::change, Modifier.fillMaxSize())
    }
}

/** The styles large, where a tablet has the room. */
@Composable
private fun CaptionsPage(
    model: StudioEditorModel,
    state: CaptionsState,
    actions: CaptionsActions,
    status: CaptionsStatus?,
    change: (CaptionSettings) -> Unit,
    modifier: Modifier,
) {
    val captions = model.project.captions
    Column(modifier.testTag("studio-captions")) {
        TrayHeader(stringResource(R.string.studio_tool_captions), model::closePanel)
        val said = Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(start = 4.dp)
        if (status?.isAll == true) {
            StatusAlone(status, said.padding(start = 12.dp))
            return@Column
        }
        LazyVerticalGrid(
            GridCells.Fixed(2),
            Modifier.weight(1f).selectableGroup(),
            contentPadding = PaddingValues(horizontal = 14.dp, vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item {
                OffCard(captions, change, null, large = true)
            }
            items(CaptionStyleChoice.entries) {
                ChoiceCard(it, captions, state, actions, change, isNamed = true, large = true)
            }
            if (status != null)
                item(span = { GridItemSpan(maxLineSpan) }) { StatusAlone(status, said) }
            else if (!state.words.isNullOrEmpty())
                item(span = { GridItemSpan(maxLineSpan) }) {
                    CapButton(
                        stringResource(R.string.captions_edit_words),
                        { model.choose(StudioEditorModel.Tool.WORDS) },
                        Modifier.fillMaxWidth().testTag("studio-captions-words"),
                        CapButtonStyle.Quiet,
                        CapButtonSize.Medium,
                    )
                }
        }
    }
}

@Composable
private fun OffCard(
    captions: CaptionSettings,
    change: (CaptionSettings) -> Unit,
    status: CaptionsStatus?,
    large: Boolean,
) {
    StyleCard(
        stringResource(R.string.captions_off),
        !captions.enabled,
        status == null,
        "studio-captions-style-off",
        { change(captions.copy(enabled = false)) },
        large,
    ) {
        if (status == null)
            Icon(
                painterResource(CapIcons.CaptionsOff),
                null,
                Modifier.size(22.dp),
                tint = CapTheme.colors.onCanvasSecondary,
            )
        else
            Text(
                stringResource(R.string.captions_off),
                Modifier.clearAndSetSemantics {},
                style = CapType.caption,
                color = Color.White,
            )
    }
}

@Composable
private fun ChoiceCard(
    choice: CaptionStyleChoice,
    captions: CaptionSettings,
    state: CaptionsState,
    actions: CaptionsActions,
    change: (CaptionSettings) -> Unit,
    isNamed: Boolean,
    large: Boolean,
) {
    StyleCard(
        stringResource(choice.label),
        captions.enabled && captions.style.choice() == choice,
        isNamed,
        "studio-captions-style-${choice.name.lowercase(Locale.ROOT)}",
        {
            change(captions.copy(enabled = true, style = choice.style()))
            if (state.words == null) actions.onBegin()
        },
        large,
    ) {
        StyleSample(choice.style(), Modifier.fillMaxSize())
    }
}

@Composable
private fun CaptionsLine(
    model: StudioEditorModel,
    state: CaptionsState,
    actions: CaptionsActions,
    status: CaptionsStatus?,
    change: (CaptionSettings) -> Unit,
    modifier: Modifier,
) {
    val captions = model.project.captions
    Row(modifier.testTag("studio-captions"), verticalAlignment = Alignment.CenterVertically) {
        BackButton(model::closePanel)
        if (status != null && status.isAll) {
            StatusAlone(status, Modifier.weight(1f))
            return@Row
        }
        Box(Modifier.weight(1f).fillMaxHeight()) {
            LazyRow(
                Modifier.fillMaxSize().selectableGroup(),
                contentPadding = PaddingValues(end = 12.dp),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                item("off") { OffCard(captions, change, status, large = false) }
                items(CaptionStyleChoice.entries) {
                    ChoiceCard(
                        it,
                        captions,
                        state,
                        actions,
                        change,
                        isNamed = status == null,
                        large = false,
                    )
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
            if (status != null)
                Column(
                    Modifier.fillMaxHeight().padding(start = 2.dp, end = 12.dp),
                    verticalArrangement =
                        Arrangement.spacedBy(CARD_GAP, Alignment.CenterVertically),
                ) {
                    Spacer(Modifier.height(CARD_HEIGHT))
                    StatusUnderCards(status)
                }
        }
    }
}

private class CaptionsStatus(
    val text: String,
    val action: String? = null,
    val onAction: () -> Unit = {},
    /** There is nothing to choose a style for, so the row only says why. */
    val isAll: Boolean = false,
)

@Composable
private fun status(state: CaptionsState, actions: CaptionsActions): CaptionsStatus? {
    val size =
        Formatter.formatShortFileSize(LocalContext.current, state.modelBytes).replace(' ', '\u00A0')
    val stop = stringResource(R.string.captions_stop)
    val again = stringResource(R.string.captions_try_again)
    val speech = state.speech
    val model = state.model
    return when {
        speech is StudioSpeech.State.Transcribing ->
            CaptionsStatus(
                stringResource(R.string.captions_writing, speech.percent),
                stop,
                actions.onStop,
            )
        speech == StudioSpeech.State.Listening ->
            CaptionsStatus(stringResource(R.string.captions_hearing), stop, actions.onStop)
        speech is StudioSpeech.State.Failed ->
            CaptionsStatus(
                stringResource(speech.message),
                again.takeIf { speech.message != R.string.captions_no_audio },
                actions.onBegin,
                isAll = true,
            )
        state.words != null ->
            if (state.words.isEmpty())
                CaptionsStatus(stringResource(R.string.captions_no_speech), isAll = true)
            else null
        model == SpeechModelStatus.Unsupported ->
            CaptionsStatus(stringResource(R.string.captions_unsupported), isAll = true)
        model == SpeechModelStatus.Waiting ->
            CaptionsStatus(
                stringResource(state.connection.wait),
                stringResource(R.string.captions_model_use_mobile_data).takeIf {
                    state.connection == Connection.METERED
                },
                actions.onUseMobileData,
            )
        model is SpeechModelStatus.Failed ->
            CaptionsStatus(
                stringResource(downloadFailed(model)),
                again,
                actions.onBegin,
            )
        state.isFetching || model is SpeechModelStatus.Downloading -> {
            val share =
                (model as? SpeechModelStatus.Downloading)?.let {
                    (it.received * 100 / it.total.coerceAtLeast(1)).toInt()
                }
            CaptionsStatus(
                stringResource(R.string.captions_fetching, share ?: 0, size),
                stop.takeIf { state.isFetching },
                actions.onStop,
            )
        }
        model == SpeechModelStatus.Ready ->
            CaptionsStatus(stringResource(R.string.captions_on_device))
        else -> CaptionsStatus(stringResource(R.string.captions_first_time, size))
    }
}

/** Takes the place of the names under the styles, which stay where they are. */
@Composable
private fun StatusUnderCards(status: CaptionsStatus) {
    Row(
        Modifier.fillMaxWidth().semantics { liveRegion = LiveRegionMode.Polite },
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(
            status.text,
            Modifier.weight(1f, fill = false).padding(end = 12.dp),
            style = CapType.caption.monospacedDigit(),
            color = CapTheme.colors.onCanvasSecondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (status.action != null)
            Text(
                status.action,
                Modifier.clickable(role = Role.Button, onClick = status.onAction)
                    .testTag("studio-captions-action"),
                style = CapType.caption,
                fontWeight = FontWeight.Medium,
                color = CapTheme.colors.link,
                maxLines = 1,
            )
    }
}

@Composable
private fun StatusAlone(status: CaptionsStatus, modifier: Modifier) {
    Row(
        modifier.padding(end = 12.dp).semantics { liveRegion = LiveRegionMode.Polite },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            status.text,
            Modifier.weight(1f),
            style = CapType.secondary,
            color = CapTheme.colors.onCanvasSecondary,
            maxLines = 3,
            overflow = TextOverflow.Ellipsis,
        )
        if (status.action != null)
            EditorAction(
                status.action,
                status.onAction,
                Modifier.testTag("studio-captions-action"),
                foreground = CapTheme.colors.link,
            )
    }
}

private val CardShape = RoundedCornerShape(8.dp)

@Composable
private fun StyleCard(
    label: String,
    selected: Boolean,
    isNamed: Boolean,
    tag: String,
    onClick: () -> Unit,
    large: Boolean,
    content: @Composable () -> Unit,
) {
    Column(
        Modifier.fillMaxHeight()
            .clip(RoundedCornerShape(12.dp))
            .selectable(selected, role = Role.RadioButton, onClick = onClick)
            .testTag(tag)
            .padding(horizontal = 2.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(CARD_GAP, Alignment.CenterVertically),
    ) {
        Box(
            (if (large) Modifier.fillMaxWidth().height(LARGE_CARD_HEIGHT)
                else Modifier.size(92.dp, CARD_HEIGHT))
                .clip(CardShape)
                .background(CapTheme.colors.panel)
                .then(if (selected) Modifier.border(2.dp, Color.White, CardShape) else Modifier),
            contentAlignment = Alignment.Center,
        ) {
            content()
        }
        Text(
            label,
            Modifier.alpha(if (isNamed) 1f else 0f),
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
private val CARD_HEIGHT = 42.dp
private val LARGE_CARD_HEIGHT = 96.dp
private val CARD_GAP = 4.dp
