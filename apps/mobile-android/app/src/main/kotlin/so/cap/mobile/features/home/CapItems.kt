package so.cap.mobile.features.home

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capShared
import so.cap.mobile.features.cap.preloadsCap

@Immutable
internal data class CapItemState(
    val owned: Boolean,
    val progress: CapProgress? = null,
    val isChoosing: Boolean = false,
    val isChosen: Boolean = false,
    val isOpen: Boolean = false,
    val isLifted: Boolean = false,
    val opensFromHere: Boolean = true,
    val isUploading: Boolean = false,
    val ownFrame: ImageBitmap? = null,
    val status: String? = null,
)

@Stable
internal interface CapItemActions {
    fun open(cap: CapSummary)

    fun peek(cap: CapSummary)

    fun run(action: CapAction, cap: CapSummary)
}

@Composable
internal fun CapTile(
    entry: LibraryEntry,
    state: CapItemState,
    pixels: Int,
    actions: CapItemActions,
    morph: LibraryMorph,
    modifier: Modifier = Modifier,
    pictureKey: Any? = null,
) {
    val cap = entry.cap
    Column(modifier.fillMaxWidth().capClick(cap, state, actions)) {
        PictureFrame(entry, state, pixels, morph, Modifier.fillMaxWidth(), pictureKey)
        Box(Modifier.padding(top = 8.dp).fillMaxWidth().fadesWith(morph)) {
            CapCaption(
                cap = cap,
                stamp = entry.stamp,
                owned = state.owned,
                titleLines = 2,
                titleStyle = if (entry.isWide) CapType.rowTitle else CapType.control,
                status = state.status,
                place = entry.place,
                // The line below the title runs on under the link.
                besideTitle = 38.dp,
            )
            CopyLink(
                cap,
                state,
                actions,
                Modifier.align(Alignment.TopEnd).offset(x = 14.dp, y = (-10).dp),
            )
        }
    }
}

@Composable
internal fun CapListItem(
    entry: LibraryEntry,
    state: CapItemState,
    pixels: Int,
    actions: CapItemActions,
    modifier: Modifier = Modifier,
    morph: LibraryMorph? = null,
    pictureWidth: Dp = LIST_PICTURE,
    pictureKey: Any? = null,
    marks: List<IntRange> = emptyList(),
) {
    val cap = entry.cap
    CapSwipe(
        onCopy = { actions.run(CapAction.CopyLink, cap) },
        onDelete = if (state.owned) ({ actions.run(CapAction.Delete, cap) }) else null,
        enabled = !state.isChoosing && SafeUrl.web(cap.shareUrl) != null,
        modifier = modifier,
    ) {
        Row(
            modifier =
                Modifier.fillMaxWidth().capClick(cap, state, actions).padding(vertical = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            PictureFrame(
                entry,
                state,
                pixels,
                morph,
                Modifier.width(pictureWidth),
                pictureKey,
            )
            CapCaption(
                cap = cap,
                stamp = entry.stamp,
                owned = state.owned,
                titleLines = 2,
                modifier =
                    Modifier.weight(1f)
                        .then(if (morph == null) Modifier else Modifier.fadesWith(morph)),
                marks = marks,
                status = state.status,
                place = entry.place,
            )
            CopyLink(
                cap,
                state,
                actions,
                // As wide as its mark, so the words get the room; the target reaches further.
                Modifier.width(20.dp)
                    .wrapContentWidth(unbounded = true)
                    .then(if (morph == null) Modifier else Modifier.fadesWith(morph)),
            )
        }
    }
}

internal val LIST_PICTURE = 128.dp

@Composable
private fun CopyLink(
    cap: CapSummary,
    state: CapItemState,
    actions: CapItemActions,
    modifier: Modifier,
) {
    if (SafeUrl.web(cap.shareUrl) == null) return
    CopyLinkButton(
        title = cap.title.ifEmpty { stringResource(R.string.cap_untitled) },
        onCopy = { actions.run(CapAction.CopyLink, cap) },
        modifier = modifier.alpha(if (state.isChoosing) 0f else 1f),
    )
}

@Composable
private fun PictureFrame(
    entry: LibraryEntry,
    state: CapItemState,
    pixels: Int,
    morph: LibraryMorph?,
    modifier: Modifier,
    pictureKey: Any?,
) {
    val chosen by animateFloatAsState(if (state.isChosen) 1f else 0f, CapMotion.snappy())
    val focus = CapTheme.colors.focus
    Box(
        modifier
            .aspectRatio(16f / 9f)
            .then(if (morph == null) Modifier else Modifier.fliesWith(morph, entry.key))
            .graphicsLayer {
                alpha = if (state.isLifted) 0f else 1f
                scaleX = 1f - 0.06f * chosen
                scaleY = scaleX
            }
    ) {
        CapPicture(
            cap = entry.cap,
            pixels = pixels,
            ownFrame = state.ownFrame,
            modifier =
                Modifier.fillMaxWidth()
                    .aspectRatio(16f / 9f)
                    .then(if (pictureKey == null) Modifier else Modifier.capShared(pictureKey))
                    .then(
                        if (!state.opensFromHere) Modifier
                        else Modifier.capShared("cap-thumb-${entry.cap.id}")
                    ),
            progress = state.progress,
            labels =
                (if (morph == null) Modifier else Modifier.fadesWith(morph)).then(
                    if (pictureKey == null) Modifier else Modifier.showsOnceLanded()
                ),
        )
        if (state.isChosen || state.isOpen) {
            Box(Modifier.matchParentSize().border(3.dp, focus, PictureShape))
        }
        if (state.isChoosing) ChoiceMark(state.isChosen, Modifier.padding(8.dp))
    }
}

@Composable
private fun ChoiceMark(isChosen: Boolean, modifier: Modifier) {
    Box(
        modifier =
            modifier
                .size(24.dp)
                .background(
                    if (isChosen) CapTheme.colors.action else Color.White.copy(alpha = 0.86f),
                    CircleShape,
                )
                .border(
                    if (isChosen) 2.dp else 1.5.dp,
                    if (isChosen) Color.White else Color.Black.copy(alpha = 0.4f),
                    CircleShape,
                ),
        contentAlignment = Alignment.Center,
    ) {
        if (isChosen) {
            Icon(
                painterResource(CapIcons.Check),
                contentDescription = null,
                modifier = Modifier.size(14.dp),
                tint = Color.White,
            )
        }
    }
}

@Composable
private fun Modifier.capClick(
    cap: CapSummary,
    state: CapItemState,
    actions: CapItemActions,
): Modifier {
    val available = CapAction.available(cap, state.owned, state.isUploading)
    val labels = available.map { stringResource(it.label) }
    val hold = stringResource(R.string.cap_actions_action)
    val label =
        stringResource(
            if (state.isChoosing) R.string.library_choose_action else R.string.cap_open_action
        )
    return (if (state.isChoosing) this else preloadsCap(cap.id))
        .clickable(onClickLabel = label, role = Role.Button) { actions.open(cap) }
        .semantics {
            if (state.isChoosing) selected = state.isChosen else if (state.isOpen) selected = true
            if (!state.isChoosing) {
                onLongClick(hold) {
                    actions.peek(cap)
                    true
                }
                customActions =
                    available.zip(labels) { action, name ->
                        CustomAccessibilityAction(name) {
                            actions.run(action, cap)
                            true
                        }
                    }
            }
        }
}
