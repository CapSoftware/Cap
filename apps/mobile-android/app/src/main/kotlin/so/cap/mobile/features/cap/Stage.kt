package so.cap.mobile.features.cap

import androidx.compose.animation.EnterExitState
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionScope
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.SpringSpec
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.keepScreenOn
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.ScrollAxisRange
import androidx.compose.ui.semantics.SemanticsPropertyReceiver
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.scrollBy
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.verticalScrollAxisRange
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import kotlin.math.max
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.first
import so.cap.kit.CapDetail
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.LocalCapSharedScope
import so.cap.mobile.designsystem.LocalCapSharedVisibility

@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
internal fun Stage(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail?,
    viewer: ViewerState,
    poster: Poster,
    picture: PictureView?,
    aspect: () -> Float,
    canPull: Boolean,
    landed: Boolean,
    onReply: (() -> Unit)?,
) {
    val label = stringResource(R.string.player_label)
    val touch = remember(player) { StageTouch() }
    val pull = rememberPullBack()
    val ratio = aspect()
    val title = model.knownCap?.title.orEmpty()
    val enlarge = stringResource(R.string.player_fullscreen)
    if (player != null) {
        PresentedEffect(player)
        // The controls outside the app start a service, which would hold up the flying picture.
        LaunchedEffect(player, landed) { if (landed) player.announce() }
        LifecycleEventEffect(Lifecycle.Event.ON_PAUSE) { player.announce() }
    }
    // The thumbnail is rarely the frame the video starts on, so it melts into it.
    val moving = player?.hasFrame == true
    val held = model.held
    val cover =
        animateFloatAsState(
            if (moving) 0f else 1f,
            when {
                !moving -> snap()
                held != null -> CapMotion.gentle()
                else -> CapMotion.fade()
            },
        )
    val covered by remember { derivedStateOf { cover.value > 0f } }
    val isHeld by
        remember(model, player) {
            derivedStateOf { model.held != null && player?.hasFrame != true }
        }
    LaunchedEffect(held, moving) {
        if (held == null || !moving) return@LaunchedEffect
        snapshotFlow { cover.value }.first { it == 0f }
        model.held = null
    }
    var stageWidth by remember { mutableIntStateOf(0) }
    // Pictures that fly between pages are drawn over everything, the captions too.
    val shared = LocalCapSharedScope.current
    val leaving = pageLeaving()
    val isAway = {
        shared?.isTransitionActive == true ||
            player?.isPictureInPicture == true ||
            !viewer.isSettled
    }
    // What plays the video comes once the words about the edit have gone.
    val spoken by
        remember(model) { derivedStateOf { model.held != null && cover.value > WORDS_FROM } }
    val overlay = rememberComesBack(CapMotion.fade()) { spoken || isAway() }
    val status =
        rememberComesBack(if (held == null) CapMotion.fade() else CapMotion.gentle(), isAway)
    Box(
        Modifier.fillMaxSize()
            .onSizeChanged { stageWidth = it.width }
            .then(if (player?.isPlaying == true) Modifier.keepScreenOn() else Modifier)
            .semantics { if (player != null) contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.then(
                    if (!canPull || viewer.showsStrip || viewer.isFull) Modifier
                    else
                        Modifier.stageShared(
                            "cap-thumb-${model.id.rawValue}",
                            // The editor's picture has the corners of the video, not of a
                            // thumbnail.
                            if (held == null || viewer.openBeside) STAGE_CORNER else 0.dp,
                        )
                )
                .then(
                    when {
                        picture == null -> Modifier.aspectRatio(ratio).stagePicture(viewer)
                        viewer.isFull -> Modifier
                        else -> Modifier.aspectRatio(ratio)
                    }
                )
        ) {
            if (player != null) VideoSurface(player)
            if (picture != null) {
                PictureCanvas(picture, poster, viewer, { stageWidth })
            } else if (covered || leaving.value > 0f) {
                if (held != null) {
                    Image(
                        held.picture,
                        null,
                        Modifier.fillMaxSize().graphicsLayer { alpha = cover.value },
                        contentScale = ContentScale.FillBounds,
                    )
                }
                if (held == null || leaving.value > 0f) {
                    val melting = Modifier.graphicsLayer {
                        val melting = melted(leaving.value)
                        alpha = if (held == null) max(cover.value, melting) else melting
                    }
                    val leftOn = model.leftOn
                    if (leftOn == null) PosterImage(poster, melting)
                    else
                        Image(
                            leftOn,
                            null,
                            Modifier.fillMaxSize().then(melting),
                            contentScale = ContentScale.FillBounds,
                        )
                }
            }
        }
        val captions = model.captions
        if (player != null && player.hasFrame && captions != null && !viewer.showsStrip) {
            CaptionOverlay(
                player,
                captions,
                ratio,
                isFull = viewer.isFull,
                presence = overlay,
            )
        }
        if (!viewer.isStrip && player?.isPictureInPicture != true) {
            Box(Modifier.fillMaxSize().graphicsLayer { alpha = overlay() }) {
                BurstLayer(model, ratio)
            }
        }
        Box(
            Modifier.fillMaxSize()
                .clearAndSetSemantics {
                    if (picture != null) reads(picture, viewer, title, enlarge)
                }
                .stageGestures(
                    player.takeUnless { isHeld },
                    viewer,
                    touch,
                    pull,
                    aspect,
                    canPull,
                    picture,
                ) {
                    player?.controls?.toggle()
                    if (viewer.isFull) picture?.run { showsBar = !showsBar } else picture?.open()
                }
        )
        if (player == null || (held != null && covered)) {
            val shade = { status() * cover.value }
            Box(
                Modifier.aspectRatio(ratio).stagePicture(viewer).graphicsLayer {
                    alpha = shade()
                },
                Alignment.Center,
            ) {
                StageStatus(model, detail, poster.failed) {
                    if (held == null) 1f
                    else ((shade() - WORDS_FROM) / (1f - WORDS_FROM)).coerceIn(0f, 1f)
                }
            }
        }
        if (player == null) {
            if (picture != null) PictureBar(picture, viewer, title)
        } else if (!player.isPictureInPicture) {
            SkipRipple(touch)
            PlayerOverlay(
                player,
                viewer,
                title,
                ratio,
                hasCaptions = captions != null,
                presence = overlay,
                shade = { if (held == null) 1f else 1f - cover.value },
                onReply = onReply,
            )
        }
    }
}

/** How dark the edited picture is before words can be read on it. */
private const val WORDS_FROM = 0.6f

internal val STAGE_CORNER = CapTheme.thumbnailRadius

internal val CapDetail.chaptersShown
    get() = if (viewer.settings.disableChapters) emptyList() else chapters

private fun Modifier.stagePicture(viewer: ViewerState): Modifier = graphicsLayer {
    val zoom = viewer.zoom
    scaleX = zoom.scale
    scaleY = zoom.scale
    translationX = zoom.x
    translationY = zoom.y
    // A picture with room beside it keeps the corners of its thumbnail.
    val beside = viewer.openBeside && viewer.fullness < 1f
    if (viewer.showsStrip || beside) {
        val corner = if (beside) viewer.corner(size.width, STAGE_CORNER.toPx()) else 0f
        clip = true
        shape = RoundedCornerShape(max(corner, (28 * viewer.shrunk).dp.toPx()))
    }
}

/**
 * The picture that is playing stays on top of the thumbnail it flies to, and melts into it on the
 * way.
 */
@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
private fun Modifier.stageShared(key: Any, corner: Dp): Modifier {
    val shared = LocalCapSharedScope.current ?: return this
    val visibility = LocalCapSharedVisibility.current ?: return this
    val shape = RoundedCornerShape(corner)
    return with(shared) {
        this@stageShared.sharedBounds(
            sharedContentState = rememberSharedContentState(key),
            animatedVisibilityScope = visibility,
            enter = EnterTransition.None,
            exit = ExitTransition.None,
            boundsTransform = { _, _ -> CapMotion.smooth(Rect(1f, 1f, 1f, 1f)) },
            resizeMode = SharedTransitionScope.ResizeMode.RemeasureToBounds,
            clipInOverlayDuringTransition = OverlayClip(shape),
            zIndexInOverlay = 1f,
        )
    }
}

/** Two pictures at once are hard to look at, so they only mix when the flight is nearly over. */
internal fun melted(leaving: Float): Float = ((leaving - 0.7f) / 0.25f).coerceIn(0f, 1f)

/** 0 on the page and 1 once it has gone, moved by the finger that pulls it away. */
@Composable
private fun pageLeaving(): State<Float> {
    val visibility = LocalCapSharedVisibility.current ?: return rememberUpdatedState(0f)
    return visibility.transition.animateFloat(
        transitionSpec = { CapMotion.smooth(0.001f) },
        label = "leaving",
    ) {
        if (it == EnterExitState.PostExit) 1f else 0f
    }
}

/** 0 from the very frame [isGone] turns true, and back up to 1 once it is over. */
@Composable
private fun rememberComesBack(spec: SpringSpec<Float>, isGone: () -> Boolean): () -> Float {
    val gone by rememberUpdatedState(isGone)
    val back by rememberUpdatedState(spec)
    val presence = remember { Animatable(if (isGone()) 0f else 1f) }
    LaunchedEffect(presence) {
        snapshotFlow { gone() }
            .collectLatest {
                if (it) presence.snapTo(0f) else presence.animateTo(1f, back)
            }
    }
    return remember(presence) { { if (gone()) 0f else presence.value } }
}

private fun SemanticsPropertyReceiver.reads(
    picture: PictureView,
    viewer: ViewerState,
    title: String,
    enlarge: String,
) {
    contentDescription = title
    role = Role.Image
    if (!viewer.isFull) {
        onClick(enlarge) {
            picture.open()
            true
        }
    }
    if (!picture.isPage) return
    val frame = picture.frameFor(viewer.isFull)
    verticalScrollAxisRange =
        ScrollAxisRange(
            { -viewer.zoom.y },
            { frame.spare(viewer.zoom.scale) },
        )
    scrollBy { _, distance ->
        val before = viewer.zoom.y
        viewer.fit(frame)
        viewer.zoomTo(viewer.zoom.pinched(1f, 0f, 0f, 0f, -distance, frame))
        viewer.zoom.y != before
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
