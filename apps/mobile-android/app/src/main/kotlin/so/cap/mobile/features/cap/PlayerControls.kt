package so.cap.mobile.features.cap

import android.content.Context
import android.view.accessibility.AccessibilityManager
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsIgnoringVisibility
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.text.DecimalFormat
import java.text.DecimalFormatSymbols
import java.util.Locale
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.kit.CapViewer
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapSegmented
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapSwitchRow
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics

class ControlsState(private val scope: CoroutineScope, visible: Boolean = true) {
    var visible by mutableStateOf(visible)
        private set

    var isPlaying = false
        private set

    var isScrubbing = false

    private var hide: Job? = null

    fun show(autoHide: Boolean = true) {
        visible = true
        if (autoHide) scheduleHide() else hide?.cancel()
    }

    fun hide() {
        hide?.cancel()
        visible = false
    }

    fun toggle() {
        if (visible && isPlaying) {
            hide()
        } else {
            show()
        }
    }

    fun playingChanged(playing: Boolean) {
        if (isPlaying == playing) return
        isPlaying = playing
        if (playing) scheduleHide() else if (!isScrubbing) show(autoHide = false)
    }

    fun scheduleHide() {
        hide?.cancel()
        if (!isPlaying) return
        hide = scope.launch {
            delay(HIDE_AFTER)
            if (isPlaying && !isScrubbing) visible = false
        }
    }

    companion object {
        val HIDE_AFTER = 3.seconds
    }
}

@Composable
internal fun PlayerOverlay(
    player: CapPlayer,
    viewer: ViewerState,
    title: String,
    aspect: Float,
    hasCaptions: Boolean,
    presence: () -> Float,
    shade: () -> Float,
    onReply: (() -> Unit)?,
) {
    val full = viewer.isFull
    val pinned = rememberTouchExploration()
    val visible = (player.controls.visible || pinned) && !player.isScrubbing && !player.hasEnded
    val alpha by
        animateFloatAsState(
            if (visible) 1f else 0f,
            if (visible) CapMotion.snappy() else CapMotion.fade(),
        )
    LaunchedEffect(viewer, player) {
        snapshotFlow {
            if (player.isScrubbing || player.hasEnded) 1f else alpha
        }
            .collect { viewer.controlsAlpha = it }
    }
    var options by remember { mutableStateOf(false) }
    if (options) PlaybackOptions(player, hasCaptions) { options = false }
    if (viewer.isStrip) return
    val shows by remember { derivedStateOf { alpha > 0.01f } }
    val open = { (1f - viewer.shrunk * 4f).coerceIn(0f, 1f) }
    // The shade rides along to full screen and back. Without it the picture would flash bright.
    if (shows) Box(Modifier.fillMaxSize().shade(viewer, aspect) { alpha * open() * shade() })
    Box(Modifier.fillMaxSize().graphicsLayer { this.alpha = open() * presence() }) {
        if (shows) {
            Box(
                Modifier.fillMaxSize()
                    .graphicsLayer { this.alpha = alpha }
                    .then(if (visible) Modifier else Modifier.clearAndSetSemantics {})
            ) {
                PlayButton(player, Modifier.align(Alignment.Center), enabled = visible)
                if (full) FullscreenBar(title) { player.isFullscreen = false }
                Row(
                    Modifier.align(if (full) Alignment.BottomCenter else Alignment.TopCenter)
                        .fillMaxWidth()
                        .then(if (full) Modifier.fullInsets() else Modifier)
                        .padding(horizontal = 4.dp)
                        .padding(bottom = if (full) ViewerSizes.timeline else 0.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    SpeedChip(player, enabled = visible, onMore = { options = true })
                    Spacer(Modifier.weight(1f))
                    CapIconButton(
                        CapIcons.Settings,
                        stringResource(R.string.player_options),
                        onClick = { options = true },
                        enabled = visible,
                        tint = Color.White,
                    )
                    CapIconButton(
                        if (full) CapIcons.ExitFullscreen else CapIcons.Fullscreen,
                        stringResource(
                            if (full) R.string.player_close_fullscreen
                            else R.string.player_fullscreen
                        ),
                        onClick = { player.isFullscreen = !full },
                        enabled = visible,
                        tint = Color.White,
                    )
                }
            }
        } else if (player.isBuffering && !player.isScrubbing) {
            Waiting(Modifier.align(Alignment.Center))
        }
        HoldBadge(player, Modifier.align(Alignment.TopCenter))
        if (player.hasEnded && !player.isScrubbing)
            EndScreen(
                player,
                onReply,
                if (full) Modifier.background(EndShade)
                else Modifier.shadePicture(aspect, EndShade),
            )
        ResumedChip(player, Modifier.align(Alignment.TopStart))
    }
}

@Composable
internal fun PictureBar(picture: PictureView, viewer: ViewerState, title: String) {
    val pinned = rememberTouchExploration()
    val visible = viewer.isFull && (picture.showsBar || pinned)
    val alpha =
        animateFloatAsState(
            if (visible) 1f else 0f,
            if (visible) CapMotion.snappy() else CapMotion.fade(),
        )
    val shows by remember { derivedStateOf { alpha.value > 0.01f } }
    if (!shows || !viewer.isFull) return
    Box(
        Modifier.fillMaxSize()
            .graphicsLayer { this.alpha = alpha.value * viewer.fullness }
            .then(if (visible) Modifier else Modifier.clearAndSetSemantics {})
    ) {
        Box(Modifier.fillMaxWidth().background(BarShade)) {
            FullscreenBar(title) { viewer.isReading = false }
        }
    }
}

private fun Modifier.shade(viewer: ViewerState, aspect: Float, alpha: () -> Float): Modifier =
    drawBehind {
        val shown = alpha()
        val full = viewer.fullness
        if (full < 1f) {
            val picture = ViewerGeometry.fitted(aspect, size.width, size.height)
            val corner =
                if (viewer.openBeside) viewer.corner(picture.width, STAGE_CORNER.toPx()) else 0f
            translate(picture.left, picture.top) {
                drawRoundRect(
                    Shade,
                    size = picture.size,
                    cornerRadius = CornerRadius(corner),
                    alpha = shown * (1f - full),
                )
            }
            clipRect(picture.left, picture.top, picture.right, picture.bottom) {
                drawRect(FullShade, alpha = shown * full)
            }
        } else {
            drawRect(FullShade, alpha = shown)
        }
    }

// Shades the video and not the page beside a tall one.
private fun Modifier.shadePicture(aspect: Float, shade: Brush): Modifier = drawBehind {
    val picture = ViewerGeometry.fitted(aspect, size.width, size.height)
    val corner = if (picture.width < size.width - 1f) STAGE_CORNER.toPx() else 0f
    translate(picture.left, picture.top) {
        drawRoundRect(shade, size = picture.size, cornerRadius = CornerRadius(corner))
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Modifier.fullInsets(): Modifier =
    windowInsetsPadding(WindowInsets.systemBarsIgnoringVisibility.union(WindowInsets.displayCutout))

@Composable
private fun PlayButton(player: CapPlayer, modifier: Modifier, enabled: Boolean) {
    val playing = player.wantsToPlay
    val haptics = rememberCapHaptics()
    Box(modifier.size(72.dp), contentAlignment = Alignment.Center) {
        if (player.isBuffering) Waiting(Modifier.fillMaxSize())
        Box(
            Modifier.size(PLAY_BUTTON)
                .clickable(enabled = enabled, role = Role.Button) {
                    haptics.tick()
                    player.togglePlay()
                }
                .background(Color.Black.copy(alpha = 0.36f), CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            AnimatedContent(
                playing,
                transitionSpec = {
                    (scaleIn(CapMotion.snappy(), initialScale = 0.6f) + fadeIn(CapMotion.fade()))
                        .togetherWith(
                            scaleOut(CapMotion.snappy(), targetScale = 0.6f) +
                                fadeOut(CapMotion.fade())
                        )
                },
                label = "play",
            ) { pauses ->
                Icon(
                    painterResource(if (pauses) CapIcons.Pause else CapIcons.Play),
                    contentDescription =
                        stringResource(if (pauses) R.string.player_pause else R.string.player_play),
                    modifier = Modifier.size(32.dp),
                    tint = Color.White,
                )
            }
        }
    }
}

@Composable
internal fun Waiting(modifier: Modifier) {
    var shown by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        delay(WAIT_BEFORE_SPINNER)
        shown = true
    }
    if (!shown) return
    CircularProgressIndicator(
        modifier.defaultMinSize(48.dp, 48.dp),
        color = Color.White,
        trackColor = Color.White.copy(alpha = 0.2f),
        strokeWidth = 2.5.dp,
    )
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun BoxScope.FullscreenBar(title: String, onClose: () -> Unit) {
    Row(
        Modifier.align(Alignment.TopStart)
            .fillMaxWidth()
            .windowInsetsPadding(
                WindowInsets.systemBarsIgnoringVisibility
                    .union(WindowInsets.displayCutout)
                    .only(WindowInsetsSides.Horizontal + WindowInsetsSides.Top)
            )
            .height(ViewerSizes.bar)
            .padding(horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CapIconButton(
            CapIcons.Back,
            stringResource(R.string.player_close_fullscreen),
            onClick = onClose,
            tint = Color.White,
        )
        Text(
            title,
            modifier = Modifier.weight(1f).padding(horizontal = 4.dp),
            color = Color.White,
            style = CapType.rowTitle,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun SpeedChip(player: CapPlayer, enabled: Boolean, onMore: () -> Unit) {
    val name = speedName(player.rate)
    val label = stringResource(R.string.player_speed_label, name)
    val haptics = rememberCapHaptics()
    Box(
        Modifier.defaultMinSize(CapTheme.touchTarget, CapTheme.touchTarget)
            .combinedClickable(
                enabled = enabled,
                role = Role.Button,
                onClickLabel = stringResource(R.string.player_speed_next),
                onLongClickLabel = stringResource(R.string.player_options),
                onLongClick = onMore,
            ) {
                haptics.detent()
                player.cycleRate()
            }
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            name,
            modifier = Modifier.padding(horizontal = 12.dp).clearAndSetSemantics {},
            color = Color.White,
            style = CapType.control.monospacedDigit(),
        )
    }
}

@Composable
private fun PlaybackOptions(player: CapPlayer, hasCaptions: Boolean, onDismiss: () -> Unit) {
    val pictureInPicture = LocalPictureInPicture.current
    CapSheet(onDismiss = onDismiss, title = stringResource(R.string.player_options)) {
        val sheet = this
        Column(verticalArrangement = Arrangement.spacedBy(20.dp)) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OptionTitle(stringResource(R.string.player_speed), speedName(player.rate))
                CapSegmented(
                    options = CapViewer.PLAYBACK_SPEEDS,
                    selected = player.rate,
                    onSelect = player::changeRate,
                    label = { speedNumber(it) },
                )
            }
            if (player.qualities.isNotEmpty()) {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    OptionTitle(stringResource(R.string.player_quality))
                    val automatic = stringResource(R.string.player_quality_auto)
                    CapSegmented(
                        options = listOf<Int?>(null) + player.qualities,
                        selected = player.quality,
                        onSelect = player::chooseQuality,
                        label = { height -> height?.let { "${it}p" } ?: automatic },
                    )
                }
            }
            if (hasCaptions || pictureInPicture?.isSupported == true) {
                CapListGroup {
                    if (hasCaptions) {
                        CapSwitchRow(
                            title = stringResource(R.string.player_captions),
                            checked = player.captionsEnabled,
                            onCheckedChange = { player.toggleCaptions() },
                            icon = CapIcons.Captions,
                        )
                    }
                    if (pictureInPicture?.isSupported == true) {
                        CapListRow(
                            title = stringResource(R.string.player_picture_in_picture),
                            icon = CapIcons.PictureInPicture,
                            onClick = { sheet.close { pictureInPicture.enter() } },
                            chevron = false,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun OptionTitle(text: String, value: String? = null) {
    Row(Modifier.fillMaxWidth()) {
        Text(
            text,
            modifier = Modifier.weight(1f).semantics { heading() },
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
        )
        if (value != null) {
            Text(
                value,
                modifier = Modifier.clearAndSetSemantics {},
                color = CapTheme.colors.onCanvas,
                style = CapType.secondary.monospacedDigit(),
            )
        }
    }
}

@Composable
private fun HoldBadge(player: CapPlayer, modifier: Modifier) {
    val held = player.heldRate
    val shown = remember { floatArrayOf(2f) }
    if (held != null) shown[0] = held
    AnimatedVisibility(
        held != null,
        modifier.padding(top = 12.dp).clearAndSetSemantics {},
        enter = fadeIn(CapMotion.fade()) + scaleIn(CapMotion.bouncy(), initialScale = 0.8f),
        exit = fadeOut(CapMotion.fade()) + scaleOut(CapMotion.snappy(), targetScale = 0.9f),
    ) {
        Text(
            speedName(shown[0]),
            modifier =
                Modifier.background(Color.Black.copy(alpha = 0.56f), CircleShape)
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            color = Color.White,
            style = CapType.control.monospacedDigit(),
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun EndScreen(player: CapPlayer, onReply: (() -> Unit)?, modifier: Modifier) {
    Box(modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterHorizontally),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            CapButton(
                stringResource(R.string.player_replay),
                onClick = player::togglePlay,
                style = if (onReply == null) CapButtonStyle.Primary else CapButtonStyle.Quiet,
                size = CapButtonSize.Medium,
                icon = CapIcons.Replay,
            )
            if (onReply != null) {
                CapButton(
                    stringResource(R.string.player_reply),
                    onClick = onReply,
                    size = CapButtonSize.Medium,
                    icon = CapIcons.Reply,
                )
            }
        }
    }
}

@Composable
private fun ResumedChip(player: CapPlayer, modifier: Modifier) {
    val at = player.resumedAt ?: return
    var shown by remember(player) { mutableStateOf(!player.resumeSeen) }
    LaunchedEffect(player) {
        delay(RESUMED_SHOWN)
        player.resumeSeen = true
        shown = false
    }
    AnimatedVisibility(
        shown && !player.controls.visible && !player.isScrubbing && !player.hasEnded,
        modifier.padding(8.dp),
        enter = fadeIn(CapMotion.fade()),
        exit = fadeOut(CapMotion.fade()),
    ) {
        Row(
            Modifier.defaultMinSize(minHeight = CapTheme.touchTarget)
                .clickable(role = Role.Button) {
                    shown = false
                    player.resumeSeen = true
                    player.seek(0.0)
                }
                .padding(vertical = 6.dp)
                .background(Color.Black.copy(alpha = 0.56f), CircleShape)
                .padding(horizontal = 14.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                stringResource(R.string.player_resumed, CapFormat.timestamp(at)),
                color = Color.White.copy(alpha = 0.86f),
                style = CapType.secondary,
            )
            Text(
                stringResource(R.string.player_start_over),
                color = Color.White,
                style = CapType.secondary.copy(fontWeight = CapType.control.fontWeight),
            )
        }
    }
}

@Composable
internal fun SkipRipple(touch: StageTouch) {
    val skip = touch.skip ?: return
    val spread = remember { Animatable(0f) }
    val strength = remember { Animatable(0f) }
    LaunchedEffect(skip.id) {
        launch {
            spread.snapTo(0.2f)
            spread.animateTo(1f, CapMotion.gentle())
        }
        strength.animateTo(1f, CapMotion.snappy())
        delay(SKIP_SHOWN)
        strength.animateTo(0f, CapMotion.smooth())
        touch.skip = null
    }
    Box(Modifier.fillMaxSize().clipToBounds().clearAndSetSemantics {}) {
        Canvas(Modifier.fillMaxSize()) {
            // Dark, so it reads on a white screen recording as well as on a photo.
            val rim = size.width * if (skip.forward) 1.1f else -0.1f
            val reach = size.width * 0.44f
            val dark = Color.Black.copy(alpha = 0.44f * strength.value)
            drawCircle(dark, reach, Offset(rim, size.height / 2f))
            drawCircle(
                Color.White.copy(alpha = 0.26f * strength.value * (1f - spread.value)),
                radius = reach * spread.value,
                center = skip.at,
            )
        }
        Text(
            stringResource(
                if (skip.forward) R.string.player_skipped_forward else R.string.player_skipped_back,
                skip.seconds,
            ),
            modifier =
                Modifier.align(if (skip.forward) Alignment.CenterEnd else Alignment.CenterStart)
                    .fillMaxWidth(0.34f)
                    .graphicsLayer {
                        alpha = strength.value
                        translationX =
                            (1f - spread.value) * 12.dp.toPx() * if (skip.forward) -1 else 1
                    },
            color = Color.White,
            style = CapType.clock,
            textAlign = TextAlign.Center,
        )
    }
}

internal fun speedName(rate: Float, locale: Locale = Locale.getDefault()): String =
    speedNumber(rate, locale) + "×"

private fun speedNumber(rate: Float, locale: Locale = Locale.getDefault()): String =
    DecimalFormat("0.##", DecimalFormatSymbols(locale)).format(rate.toDouble())

@Composable
internal fun rememberTouchExploration(): Boolean {
    val context = LocalContext.current
    val manager =
        remember(context) {
            context.getSystemService(Context.ACCESSIBILITY_SERVICE) as AccessibilityManager
        }
    var enabled by remember(manager) { mutableStateOf(manager.isTouchExplorationEnabled) }
    DisposableEffect(manager) {
        val listener = AccessibilityManager.TouchExplorationStateChangeListener { enabled = it }
        manager.addTouchExplorationStateChangeListener(listener)
        onDispose { manager.removeTouchExplorationStateChangeListener(listener) }
    }
    return enabled
}

internal val PLAY_BUTTON = 64.dp
private val Shade =
    Brush.verticalGradient(
        0f to Color.Black.copy(alpha = 0.6f),
        0.5f to Color.Black.copy(alpha = 0.16f),
        1f to Color.Black.copy(alpha = 0.16f),
    )
private val BarShade = Color.Black.copy(alpha = 0.86f)
private val EndShade = SolidColor(Color.Black.copy(alpha = 0.5f))
// Heavy where the title and the timeline are, so they read over the words of a recording.
private val FullShade =
    Brush.verticalGradient(
        0f to Color.Black.copy(alpha = 0.84f),
        0.1f to Color.Black.copy(alpha = 0.7f),
        0.24f to Color.Black.copy(alpha = 0.16f),
        0.7f to Color.Black.copy(alpha = 0.16f),
        0.86f to Color.Black.copy(alpha = 0.66f),
        1f to Color.Black.copy(alpha = 0.84f),
    )
private val WAIT_BEFORE_SPINNER = 400.milliseconds
private val SKIP_SHOWN = 520.milliseconds
private val RESUMED_SHOWN = 5.seconds
