package so.cap.mobile.features.record

import android.graphics.Bitmap
import androidx.annotation.DrawableRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterExitState
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

/**
 * One thing to choose before or while recording. [on] is null for an action that isn't a switch.
 */
internal class RecorderChoice(
    val id: String,
    val label: String,
    @DrawableRes val icon: Int,
    val on: Boolean? = null,
    val opens: Boolean = false,
    val enabled: Boolean = true,
    val description: String = label,
    val state: String? = null,
    val tag: String? = null,
    val menu: (@Composable () -> Unit)? = null,
    val onClick: () -> Unit,
)

internal class RecorderChoices(val key: String, val items: List<RecorderChoice>)

private const val SLOTS = 3

@Composable internal fun choicesAreStacked(): Boolean = LocalDensity.current.fontScale > 1.3f

@Composable
private fun choiceRow(): Dp {
    val line = with(LocalDensity.current) { CapType.secondary.lineHeight.toDp() }
    return if (choicesAreStacked()) maxOf(CapTheme.touchTarget, line + 20.dp) else line + 52.dp
}

/** The same height whatever is in it, so nothing above it moves when the choices change. */
@Composable
internal fun recorderStripHeight(): Dp = choiceRow() * if (choicesAreStacked()) SLOTS else 1

@Composable
internal fun RecorderChoiceStrip(choices: RecorderChoices, modifier: Modifier = Modifier) {
    val stacked = choicesAreStacked()
    val row = choiceRow()
    val height = recorderStripHeight()
    AnimatedContent(
        choices,
        modifier = modifier.fillMaxWidth().height(height),
        contentKey = { it.key },
        transitionSpec = { fadeIn(CapMotion.fade()) togetherWith fadeOut(CapMotion.fade()) },
        contentAlignment = Alignment.Center,
        label = "recorder-choices",
    ) { shown ->
        val leaving = transition.targetState == EnterExitState.PostExit
        val reach = if (leaving) Modifier.outOfReach() else Modifier
        if (stacked) {
            Column(reach.fillMaxWidth(), verticalArrangement = Arrangement.Center) {
                shown.items.forEach {
                    key(it.id) { Choice(it, stacked, Modifier.fillMaxWidth().height(row)) }
                }
            }
        } else {
            Row(reach.fillMaxWidth(), horizontalArrangement = Arrangement.Center) {
                shown.items.forEach {
                    key(it.id) { Choice(it, stacked, Modifier.weight(1f).height(height)) }
                }
            }
        }
    }
}

@Composable
private fun Choice(choice: RecorderChoice, stacked: Boolean, modifier: Modifier) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val bright = choice.on != false
    val ink by
        animateColorAsState(
            if (bright) colors.onCanvas else colors.onCanvasSecondary,
            CapMotion.fade(),
            label = "choice-ink",
        )
    val action = {
        haptics.tick()
        choice.onClick()
    }
    Box(modifier, contentAlignment = Alignment.Center) {
        val content =
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(CapTheme.actionRadius))
                .then(
                    if (choice.on == null)
                        Modifier.clickable(
                            enabled = choice.enabled,
                            role = Role.Button,
                            onClick = action,
                        )
                    else
                        Modifier.toggleable(
                            choice.on,
                            enabled = choice.enabled,
                            role = Role.Switch,
                            onValueChange = { action() },
                        )
                )
                .semantics {
                    contentDescription = choice.description
                    choice.state?.let { stateDescription = it }
                }
                .then(choice.tag?.let { Modifier.testTag(it) } ?: Modifier)
                .alpha(if (choice.enabled) 1f else .5f)
        if (stacked) {
            Row(
                content.padding(horizontal = 12.dp, vertical = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                ChoiceIcon(choice.icon, ink, 24.dp)
                ChoiceLabel(choice, ink)
            }
        } else {
            Column(
                content.padding(horizontal = 4.dp, vertical = 9.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                ChoiceIcon(choice.icon, ink, 26.dp)
                ChoiceLabel(choice, ink)
            }
        }
        choice.menu?.invoke()
    }
}

@Composable
private fun ChoiceIcon(@DrawableRes icon: Int, ink: Color, size: Dp) {
    AnimatedContent(
        icon,
        transitionSpec = {
            (fadeIn(CapMotion.fade()) + scaleIn(CapMotion.bouncy(), .7f)) togetherWith
                fadeOut(CapMotion.fade())
        },
        label = "choice-icon",
    ) {
        Icon(painterResource(it), null, Modifier.size(size), tint = ink)
    }
}

@Composable
private fun ChoiceLabel(choice: RecorderChoice, ink: Color) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(
            choice.label,
            style = CapType.secondary.copy(fontWeight = FontWeight.Medium),
            color = ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
        )
        if (choice.opens) {
            Icon(
                painterResource(CapIcons.ChevronDown),
                null,
                Modifier.size(16.dp),
                tint = ink,
            )
        }
    }
}

/** A quiet line under the dial for what isn't a choice: something to resume, retry or turn on. */
internal class RecorderHint(
    val id: String,
    val label: String,
    @DrawableRes val icon: Int,
    val tag: String? = null,
    val urgent: Boolean = false,
    @DrawableRes val trailing: Int? = null,
    val onClickLabel: String? = null,
    val picture: Bitmap? = null,
    val onClick: () -> Unit,
)

/** The height of one line of [RecorderShelf], which is also enough for two smaller ones. */
@Composable
internal fun recorderHintHeight(): Dp =
    with(LocalDensity.current) {
        maxOf(
            CapTheme.touchTarget,
            CapType.control.lineHeight.toDp() + 16.dp,
            CapType.secondary.lineHeight.toDp() * 2 + 4.dp,
        )
    }

/** Two lines at most, above each other if [stacked]. Nothing is cut either way. */
@Composable
internal fun RecorderShelf(
    hints: List<RecorderHint>,
    stacked: Boolean,
    modifier: Modifier = Modifier,
) {
    val row = recorderHintHeight()
    val shown = hints.sortedByDescending { it.urgent }.take(2)
    AnimatedContent(
        shown,
        modifier = modifier.fillMaxWidth().height(if (stacked) row * 2 else row),
        contentKey = { items -> items.map { it.id } },
        transitionSpec = { fadeIn(CapMotion.fade()) togetherWith fadeOut(CapMotion.fade()) },
        contentAlignment = Alignment.BottomCenter,
        label = "recorder-shelf",
    ) { items ->
        if (stacked) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                items.forEach { Hint(it, Modifier.height(row)) }
            }
        } else {
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterHorizontally),
            ) {
                items.forEach {
                    Hint(it, Modifier.weight(1f, fill = false).height(row), items.size > 1)
                }
            }
        }
    }
}

@Composable
private fun Hint(hint: RecorderHint, modifier: Modifier, small: Boolean = false) {
    val colors = CapTheme.colors
    val ink = if (hint.urgent) colors.onCanvas else colors.link
    Row(
        modifier
            .clip(RoundedCornerShape(CapTheme.controlRadius))
            .then(hint.tag?.let { Modifier.testTag(it) } ?: Modifier)
            .clickable(role = Role.Button, onClickLabel = hint.onClickLabel, onClick = hint.onClick)
            .padding(horizontal = if (small) 8.dp else 12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (hint.picture == null)
            Icon(painterResource(hint.icon), null, Modifier.size(20.dp), tint = ink)
        else
            Image(
                hint.picture.asImageBitmap(),
                null,
                Modifier.height(32.dp)
                    .aspectRatio(hint.picture.run { width.toFloat() / height }.coerceIn(0.5f, 1.5f))
                    .clip(RoundedCornerShape(4.dp))
                    .border(1.dp, colors.hairline, RoundedCornerShape(4.dp)),
                alignment = Alignment.TopCenter,
                contentScale = ContentScale.Crop,
            )
        Text(
            hint.label,
            Modifier.weight(1f, fill = false),
            style =
                if (small) CapType.secondary.copy(fontWeight = FontWeight.Medium)
                else CapType.control,
            color = ink,
            maxLines = if (small) 2 else 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (hint.trailing != null) {
            Icon(painterResource(hint.trailing), null, Modifier.size(16.dp), tint = ink)
        }
    }
}
