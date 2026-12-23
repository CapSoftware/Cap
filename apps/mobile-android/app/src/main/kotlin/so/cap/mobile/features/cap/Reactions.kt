package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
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
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.min
import kotlinx.coroutines.delay
import so.cap.kit.CapComment
import so.cap.kit.CapFormat
import so.cap.kit.Reactions
import so.cap.mobile.R
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

@Composable
internal fun ReactionSummary(model: CapDetailModel, player: CapPlayer?, modifier: Modifier) {
    var open by remember { mutableStateOf(false) }
    val reactions = model.reactions
    val names = reactionNames(model, reactions)
    val spoken = pluralStringResource(R.plurals.marker_reactions, reactions.size, reactions.size)
    val show = stringResource(R.string.reactions_show)
    Row(
        modifier
            .heightIn(min = CapTheme.touchTarget)
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClickLabel = show) { open = true }
            .semantics(mergeDescendants = true) { contentDescription = "$spoken, $names" },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            model.reactionCounts.take(MAX_SHOWN_EMOJI).joinToString("") { it.emoji },
            modifier = Modifier.clearAndSetSemantics {},
            style = CapType.bodyText,
        )
        Text(
            names,
            modifier = Modifier.weight(1f, fill = false).clearAndSetSemantics {},
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
    if (open) ReactionSheet(model, player) { open = false }
}

@Composable
private fun reactionNames(model: CapDetailModel, reactions: List<CapComment>): String {
    val people =
        reactions
            .sortedByDescending { model.isMine(it) }
            .distinctBy { it.author.id }
            .map { personName(model, it) }
    return when (people.size) {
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
}

@Composable
internal fun personName(model: CapDetailModel, comment: CapComment): String =
    if (model.isMine(comment)) stringResource(R.string.viewer_you)
    else comment.author.name?.trim()?.ifEmpty { null } ?: stringResource(R.string.comment_anonymous)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ReactionSheet(model: CapDetailModel, player: CapPlayer?, onDismiss: () -> Unit) {
    val colors = CapTheme.colors
    val reactions = model.reactions
    val at = remember { player?.currentTime ?: 0.0 }
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        containerColor = colors.canvas,
        contentColor = colors.onCanvas,
    ) {
        Column(Modifier.navigationBarsPadding()) {
            Text(
                pluralStringResource(R.plurals.marker_reactions, reactions.size, reactions.size),
                modifier = Modifier.padding(horizontal = 20.dp),
                style = CapType.panelHeading,
            )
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
                                .background(colors.panel)
                                .clickable(role = Role.Button) {
                                    onDismiss()
                                    model.react(emoji, at)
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
            LazyColumn(Modifier.fillMaxWidth()) {
                items(reactions, key = { model.rowKey(it.id) }, contentType = { "reaction" }) {
                    ReactionRow(model, player, it, onDismiss, Modifier.animateItem())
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
    onDismiss: () -> Unit,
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
                        onDismiss()
                        player.seek(time)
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
            for (burst in model.bursts) {
                key(burst.id) {
                    BurstView(burst, maxWidth, maxHeight) { model.finishBurst(burst.id) }
                }
            }
        }
    }
}

@Composable
private fun BurstView(
    burst: CapDetailModel.ReactionBurst,
    width: Dp,
    height: Dp,
    onFinish: () -> Unit,
) {
    val density = LocalDensity.current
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
    Text(
        burst.emoji,
        fontSize = with(density) { size.toSp() },
        modifier =
            Modifier.graphicsLayer {
                val shown = progress.value
                val scale = 0.5f + 0.65f * shown
                scaleX = scale
                scaleY = scale
                alpha = 1f - shown
                translationX = (width * burst.lane.toFloat()).toPx() - size.toPx() / 2
                translationY = (height * (0.78f - 0.66f * shown)).toPx() - size.toPx() / 2
            },
    )
}

private const val MAX_SHOWN_EMOJI = 3
private const val BURST_MILLIS = 1500
private const val BURST_TAIL_MILLIS = 50L
