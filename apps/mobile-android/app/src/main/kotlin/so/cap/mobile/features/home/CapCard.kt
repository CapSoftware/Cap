package so.cap.mobile.features.home

import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapThumbnail
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.StatLabel

private const val THUMBNAIL_SHADOW_ALPHA = 0.3f

@Composable
fun CapCard(
    cap: CapSummary,
    userId: String,
    onClick: () -> Unit,
    onAction: (CapAction) -> Unit,
    modifier: Modifier = Modifier,
) {
    val owned = cap.isOwned(userId)
    val secondary = MaterialTheme.colorScheme.onSurfaceVariant
    val actions = CapAction.available(cap, owned)
    val actionLabels = actions.map { stringResource(it.label) }
    val haptics = LocalHapticFeedback.current
    val density = LocalDensity.current
    var pressedAt by remember { mutableStateOf(Offset.Zero) }
    var height by remember { mutableIntStateOf(0) }
    var menuOffset by remember { mutableStateOf<DpOffset?>(null) }
    CapMenu(
        actions = actions,
        expanded = menuOffset != null,
        offset = menuOffset ?: DpOffset.Zero,
        onDismiss = { menuOffset = null },
        onAction = onAction,
    )
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .onSizeChanged { height = it.height }
                .pointerInput(Unit) {
                    awaitEachGesture {
                        pressedAt = awaitFirstDown(requireUnconsumed = false).position
                    }
                }
                .combinedClickable(
                    onClickLabel = stringResource(R.string.cap_open_action),
                    onLongClickLabel = stringResource(R.string.cap_actions_action),
                    role = Role.Button,
                    onLongClick = {
                        haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                        menuOffset =
                            with(density) {
                                DpOffset(pressedAt.x.toDp(), (pressedAt.y - height).toDp())
                            }
                    },
                    onClick = onClick,
                )
                .semantics {
                    customActions =
                        actions.zip(actionLabels) { action, label ->
                            CustomAccessibilityAction(label) {
                                onAction(action)
                                true
                            }
                        }
                },
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        CapThumbnail(
            cap = cap,
            modifier =
                Modifier.shadow(
                    elevation = 6.dp,
                    shape = RoundedCornerShape(CapTheme.thumbnailRadius),
                    ambientColor = Color.Black.copy(alpha = THUMBNAIL_SHADOW_ALPHA),
                    spotColor = Color.Black.copy(alpha = THUMBNAIL_SHADOW_ALPHA),
                ),
        )
        Row(
            modifier = Modifier.padding(horizontal = 2.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(
                    text = cap.title.ifEmpty { stringResource(R.string.cap_untitled) },
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    style = CapType.headline,
                )
                CompositionLocalProvider(
                    LocalContentColor provides secondary,
                    LocalTextStyle provides CapType.subheadline,
                ) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (!owned && cap.ownerName.isNotEmpty()) {
                            Text(
                                text = cap.ownerName,
                                modifier = Modifier.weight(1f, fill = false),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text("·")
                        }
                        Text(
                            text = CapFormat.relative(cap.createdAt),
                            modifier = if (owned) Modifier.weight(1f, fill = false) else Modifier,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        if (owned) {
                            val size =
                                with(LocalDensity.current) { CapType.subheadline.fontSize.toDp() }
                            Icon(
                                painter =
                                    painterResource(
                                        if (cap.isPublic) R.drawable.ic_public
                                        else R.drawable.ic_lock
                                    ),
                                contentDescription =
                                    stringResource(
                                        if (cap.isPublic) R.string.cap_public
                                        else R.string.cap_private
                                    ),
                                modifier = Modifier.size(size),
                            )
                        }
                    }
                }
            }
            CompositionLocalProvider(
                LocalContentColor provides secondary,
                LocalTextStyle provides CapType.footnote.copy(fontWeight = FontWeight.Medium),
            ) {
                Row(
                    modifier = Modifier.padding(top = 2.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    if (owned) {
                        StatLabel(
                            cap.viewCount,
                            R.drawable.ic_visibility,
                            stringResource(R.string.stat_views),
                        )
                    }
                    if (cap.commentCount > 0) {
                        StatLabel(
                            cap.commentCount,
                            R.drawable.ic_chat_bubble,
                            stringResource(R.string.stat_comments),
                        )
                    }
                    if (cap.reactionCount > 0) {
                        StatLabel(
                            cap.reactionCount,
                            R.drawable.ic_mood,
                            stringResource(R.string.stat_reactions),
                        )
                    }
                }
            }
        }
    }
}
