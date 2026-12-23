package so.cap.mobile.features.cap

import android.graphics.Rect
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.keepScreenOn
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.kit.CapDetail
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.capShared

@Composable
internal fun Stage(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail?,
    viewer: ViewerState,
    poster: Poster,
    aspect: () -> Float,
    canPull: Boolean,
    onReply: (() -> Unit)?,
) {
    val label = stringResource(R.string.player_label)
    val touch = remember(player) { StageTouch() }
    val pull = rememberPullBack()
    val ratio = aspect()
    val title = model.knownCap?.title.orEmpty()
    if (player != null) PresentedEffect(player)
    // The thumbnail is rarely the frame the video starts on, so it melts into it.
    val moving = player?.hasFrame == true
    val cover =
        animateFloatAsState(if (moving) 0f else 1f, if (moving) CapMotion.fade() else snap())
    val covered by remember { derivedStateOf { cover.value > 0f } }
    Box(
        Modifier.fillMaxSize()
            .then(if (player?.isPlaying == true) Modifier.keepScreenOn() else Modifier)
            .semantics { if (player != null) contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.then(
                    if (!canPull || viewer.showsStrip || viewer.isFull) Modifier
                    else Modifier.capShared("cap-thumb-${model.id.rawValue}")
                )
                .aspectRatio(ratio)
                .stagePicture(viewer)
        ) {
            if (player != null) VideoSurface(player)
            if (covered) {
                PosterImage(
                    poster,
                    Modifier.graphicsLayer { alpha = cover.value },
                    contentDescription = title.takeIf { detail?.viewer?.isScreenshot == true },
                )
            }
        }
        val captions = model.captions
        if (player != null && player.hasFrame && captions != null && !viewer.showsStrip) {
            val raised = player.controls.visible && !player.isScrubbing
            val lift =
                when {
                    viewer.isFull && (raised || player.isScrubbing) -> ViewerSizes.timeline + 16.dp
                    raised -> 56.dp
                    else -> 0.dp
                }
            CaptionOverlay(
                player,
                captions,
                ratio,
                lift,
                buttons = viewer.isFull && raised,
                crowded = (raised || player.isScrubbing) && !viewer.isFull,
            )
        }
        if (!viewer.isStrip) BurstLayer(model, ratio)
        Box(
            Modifier.fillMaxSize()
                .clearAndSetSemantics {}
                .stageGestures(
                    player,
                    viewer,
                    touch,
                    pull,
                    aspect,
                    canPull,
                ) {
                    player?.controls?.toggle()
                }
        )
        if (player == null) {
            StageStatus(model, detail, poster.failed)
        } else if (!player.isPictureInPicture) {
            SkipRipple(touch)
            PlayerOverlay(
                player,
                viewer,
                title,
                hasCaptions = captions != null,
                onReply = onReply,
            )
        }
    }
}

internal val CapDetail.chaptersShown
    get() = if (viewer.settings.disableChapters) emptyList() else chapters

private fun Modifier.stagePicture(viewer: ViewerState): Modifier = graphicsLayer {
    val zoom = viewer.zoom
    scaleX = zoom.scale
    scaleY = zoom.scale
    translationX = zoom.x
    translationY = zoom.y
    if (viewer.showsStrip) {
        clip = true
        shape = RoundedCornerShape((28 * viewer.shrunk).dp)
    }
}

@Composable
private fun PresentedEffect(player: CapPlayer) {
    val pictureInPicture = LocalPictureInPicture.current
    DisposableEffect(player, pictureInPicture) {
        player.presented()
        pictureInPicture?.shown(player)
        onDispose {
            pictureInPicture?.hidden(player)
            player.dismissed()
        }
    }
}

@Composable
private fun VideoSurface(player: CapPlayer) {
    val pictureInPicture = LocalPictureInPicture.current
    VideoTexture(
        player,
        modifier =
            Modifier.fillMaxSize()
                .clearAndSetSemantics {}
                .onGloballyPositioned { coordinates ->
                    if (player.isPictureInPicture) return@onGloballyPositioned
                    val bounds = coordinates.boundsInWindow()
                    pictureInPicture?.placed(
                        player,
                        Rect(
                            bounds.left.roundToInt(),
                            bounds.top.roundToInt(),
                            bounds.right.roundToInt(),
                            bounds.bottom.roundToInt(),
                        ),
                    )
                },
    )
}
