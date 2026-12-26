package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.indication
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Canvas
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextPainter
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.min
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import so.cap.kit.CapComment
import so.cap.kit.CapFormat
import so.cap.kit.Reactions
import so.cap.mobile.R
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.fadingTop
import so.cap.mobile.designsystem.monospacedDigit

/**
 * The faces and emoji at the end of the details line. Its tap area reaches up over the title, so it
 * takes no height of its own and the first reaction moves nothing.
 */
@Composable
internal fun ReactionSummary(model: CapDetailModel, player: CapPlayer?) {
    var open by remember { mutableStateOf(false) }
    val reactions = model.reactions
    val people = reactors(model, reactions)
    val names = reactionNames(people.map { personName(model, it) })
    val spoken = pluralStringResource(R.plurals.marker_reactions, reactions.size, reactions.size)
    val show = stringResource(R.string.reactions_show)
    val touches = remember { MutableInteractionSource() }
    val canvas = CapTheme.colors.canvas
    Box(
        Modifier.layout { measurable, constraints ->
                val area = measurable.measure(constraints)
                val line = lineOf(CapType.secondary).roundToInt()
                layout(area.width, line) {
                    area.placeRelative(0, line + TOUCH_BELOW.roundToPx() - area.height)
                }
            }
            .clickable(
                interactionSource = touches,
                indication = null,
                role = Role.Button,
                onClickLabel = show,
            ) {
                open = true
            }
            .semantics(mergeDescendants = true) { contentDescription = "$spoken, $names" }
            .defaultMinSize(CapTheme.touchTarget, CapTheme.touchTarget),
        contentAlignment = Alignment.BottomEnd,
    ) {
        Row(
            Modifier.clearAndSetSemantics {}
                .clip(RoundedCornerShape(12.dp))
                .indication(touches, LocalIndication.current)
                .padding(start = 6.dp, bottom = TOUCH_BELOW),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            val faces = if (LocalDensity.current.fontScale < LARGE_TEXT) MAX_SHOWN_PEOPLE else 0
            Row(horizontalArrangement = Arrangement.spacedBy((-6).dp)) {
                for (person in people.take(faces)) {
                    Avatar(
                        person.author.name.orEmpty().ifBlank { personName(model, person) },
                        person.author.imageUrl,
                        Modifier.background(canvas, CircleShape).padding(1.dp),
                        size = 20.dp,
                    )
                }
            }
            Text(
                model.reactionCounts.take(MAX_SHOWN_EMOJI).joinToString("") { it.emoji },
                style = CapType.secondary,
            )
        }
    }
    if (open) ReactionSheet(model, player) { open = false }
}

private fun reactors(model: CapDetailModel, reactions: List<CapComment>): List<CapComment> =
    reactions.sortedByDescending { model.isMine(it) }.distinctBy { it.author.id }

@Composable
private fun reactionNames(people: List<String>): String =
    when (people.size) {
        0 -> ""
        1 -> people[0]
        2 -> stringResource(R.string.marker_and, people[0], people[1])
        else ->
            pluralStringResource(
                R.plurals.reaction_people,
                people.size - 2,
                people[0],
                people[1],
                people.size - 2,
            )
    }

@Composable
internal fun personName(model: CapDetailModel, comment: CapComment): String =
    if (model.isMine(comment)) stringResource(R.string.viewer_you)
    else comment.author.name?.trim()?.ifEmpty { null } ?: stringResource(R.string.comment_anonymous)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ReactionSheet(model: CapDetailModel, player: CapPlayer?, onDismiss: () -> Unit) {
    val reactions = model.reactions
    val at = remember { player?.currentTime ?: 0.0 }
    DisposableEffect(model) {
        model.reactionsOpened()
        onDispose { model.reactionsClosed() }
    }
    CapSheet(
        onDismiss = onDismiss,
        title = pluralStringResource(R.plurals.marker_reactions, reactions.size, reactions.size),
        scrollable = false,
        contentPadding = PaddingValues(0.dp),
    ) {
        val sheet = this
        Column {
            if (model.reactionsEnabled) {
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 12.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    for (emoji in Reactions.emojis) {
                        val label = stringResource(R.string.reaction_label, emoji)
                        Box(
                            Modifier.size(CapTheme.touchTarget)
                                .clip(CircleShape)
                                .background(CapTheme.colors.panel)
                                .clickable(role = Role.Button) {
                                    sheet.close { model.react(emoji, at) }
                                }
                                .semantics { contentDescription = label },
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                emoji,
                                modifier = Modifier.clearAndSetSemantics {},
                                fontSize = with(LocalDensity.current) { 22.dp.toSp() },
                            )
                        }
                    }
                }
            }
            SheetProblem(
                model.reactionProblem?.description,
                Modifier.padding(horizontal = 4.dp).padding(bottom = 8.dp),
            )
            val list = rememberLazyListState()
            LazyColumn(Modifier.fillMaxWidth().fadingTop(list), list) {
                items(reactions, key = { model.rowKey(it.id) }, contentType = { "reaction" }) {
                    ReactionRow(
                        model,
                        player,
                        it,
                        onPlay = { time -> sheet.close { player?.seek(time) } },
                        Modifier.animateItem(),
                    )
                }
            }
        }
    }
}

@Composable
private fun ReactionRow(
    model: CapDetailModel,
    player: CapPlayer?,
    reaction: CapComment,
    onPlay: (Double) -> Unit,
    modifier: Modifier,
) {
    val colors = CapTheme.colors
    val time = reaction.timestamp?.takeUnless { model.isScreenshot }
    val name = personName(model, reaction)
    val play = time?.let { stringResource(R.string.comment_play_from, spokenTime(it)) }
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .then(
                if (time != null && player != null)
                    Modifier.clickable(role = Role.Button, onClickLabel = play) {
                        onPlay(time)
                    }
                else Modifier
            )
            .padding(horizontal = 20.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Avatar(
            reaction.author.name.orEmpty().ifBlank { name },
            reaction.author.imageUrl,
            size = 32.dp,
        )
        Text(name, Modifier.weight(1f), style = CapType.bodyText, maxLines = 1)
        if (model.isMine(reaction) && model.deliveries[reaction.id] == null) {
            Text(
                stringResource(R.string.reaction_remove),
                modifier =
                    Modifier.clip(RoundedCornerShape(10.dp))
                        .clickable(role = Role.Button) { model.removeReaction(reaction) }
                        .padding(horizontal = 8.dp, vertical = 14.dp),
                color = colors.link,
                style = CapType.secondary,
            )
        }
        if (time != null) {
            Text(
                CapFormat.timestamp(time),
                color = colors.onCanvasSecondary,
                style = CapType.secondary.monospacedDigit(),
            )
        }
        Text(reaction.content, style = CapType.reading)
    }
}

@Composable
internal fun BurstLayer(model: CapDetailModel, aspect: Float) {
    Box(
        Modifier.fillMaxSize().clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        BoxWithConstraints(Modifier.aspectRatio(aspect)) {
            val size = with(LocalDensity.current) { min(maxHeight * 0.22f, 44.dp).toSp() }
            val style = LocalTextStyle.current.copy(fontSize = size)
            val measurer = rememberTextMeasurer()
            val pictures = remember(style, measurer) { mutableMapOf<String, ImageBitmap>() }
            for (burst in model.bursts) {
                key(burst.id) {
                    val picture =
                        pictures.getOrPut(burst.emoji) {
                            measurer.measure(burst.emoji, style).toPicture()
                        }
                    BurstView(burst, picture, maxWidth, maxHeight) { model.finishBurst(burst.id) }
                }
            }
        }
    }
}

/** One picture per emoji goes to the GPU once. As text, every burst uploaded it again. */
private fun TextLayoutResult.toPicture() =
    ImageBitmap(size.width, size.height).also { TextPainter.paint(Canvas(it), this) }

@Composable
private fun BurstView(
    burst: CapDetailModel.ReactionBurst,
    picture: ImageBitmap,
    width: Dp,
    height: Dp,
    onFinish: () -> Unit,
) {
    val progress = remember { Animatable(0f) }
    val reduceMotion =
        rememberCoroutineScope().coroutineContext[MotionDurationScale]?.scaleFactor == 0f
    LaunchedEffect(burst.id) {
        if (reduceMotion) {
            delay(BURST_MILLIS.toLong())
        } else {
            progress.animateTo(1f, tween(BURST_MILLIS, easing = FastOutSlowInEasing))
        }
        delay(BURST_TAIL_MILLIS)
        onFinish()
    }
    val size = min(height * 0.22f, 44.dp)
    Image(
        picture,
        contentDescription = null,
        modifier =
            Modifier.graphicsLayer {
                val shown = progress.value
                val scale = 0.5f + 0.65f * shown
                scaleX = scale
                scaleY = scale
                alpha = 1f - shown
                compositingStrategy = CompositingStrategy.ModulateAlpha
                translationX = (width * burst.lane.toFloat()).toPx() - size.toPx() / 2
                translationY = (height * (0.78f - 0.66f * shown)).toPx() - size.toPx() / 2
            },
    )
}

private const val MAX_SHOWN_EMOJI = 2
private const val MAX_SHOWN_PEOPLE = 2
private val TOUCH_BELOW = 4.dp
private const val BURST_MILLIS = 1500
private const val BURST_TAIL_MILLIS = 50L
