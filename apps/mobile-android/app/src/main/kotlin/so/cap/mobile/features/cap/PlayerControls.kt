package so.cap.mobile.features.cap

import android.content.Context
import android.content.pm.ActivityInfo
import android.graphics.Rect
import android.view.accessibility.AccessibilityManager
import androidx.activity.compose.LocalActivity
import androidx.annotation.DrawableRes
import androidx.annotation.OptIn
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.hideFromAccessibility
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface
import java.text.DecimalFormat
import java.text.DecimalFormatSymbols
import java.util.Locale
import kotlin.math.roundToInt
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.CapViewer
import so.cap.kit.Chapter
import so.cap.kit.TranscriptCue
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

class ControlsState(private val scope: CoroutineScope) {
    var visible by mutableStateOf(true)
        private set

    var isPlaying = false
        private set

    var isScrubbing = false

    private var hide: Job? = null

    fun show(autoHide: Boolean = true) {
        visible = true
        if (autoHide) scheduleHide() else hide?.cancel()
    }

    fun toggle() {
        if (visible && isPlaying) {
            hide?.cancel()
            visible = false
        } else {
            show()
        }
    }

    fun playingChanged(playing: Boolean) {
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

@OptIn(UnstableApi::class)
@Composable
fun CapPlayerSurface(
    player: CapPlayer,
    modifier: Modifier = Modifier,
    isFullscreen: Boolean = false,
    title: String? = null,
    chapters: List<Chapter> = emptyList(),
    captions: List<TranscriptCue>? = null,
    surfaceColor: Color = Color.Black,
    compactInlineControls: Boolean = false,
    isPresented: Boolean = true,
    overlay: @Composable () -> Unit = {},
) {
    val pictureInPicture = LocalPictureInPicture.current
    if (isPresented) {
        DisposableEffect(player, isFullscreen, pictureInPicture) {
            player.presented()
            pictureInPicture?.shown(player)
            onDispose {
                pictureInPicture?.hidden(player)
                player.dismissed()
            }
        }
    }
    val view = LocalView.current
    val playing = isPresented && player.isPlaying
    DisposableEffect(view, playing) {
        view.keepScreenOn = playing
        onDispose { view.keepScreenOn = false }
    }
    val label = stringResource(R.string.player_label)
    Box(
        modifier
            .fillMaxSize()
            .background(surfaceColor)
            .semantics { contentDescription = label }
            .onGloballyPositioned { coordinates ->
                if (!isPresented || isFullscreen) return@onGloballyPositioned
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
        contentAlignment = Alignment.Center,
    ) {
        PlayerSurface(
            player = player.player,
            modifier = Modifier.aspectRatio(player.videoAspect).clearAndSetSemantics {},
        )
        if (!isPresented) return@Box
        if (captions != null) {
            val raised = isFullscreen && (player.controls.visible || !player.isPlaying)
            CaptionOverlay(player, captions, raised)
        }
        overlay()
        GestureLayer(player)
        PlayerControls(
            player,
            isFullscreen,
            title,
            chapters,
            captionsAvailable = captions != null,
            compactInlineControls,
        )
    }
}

@Composable
fun FullscreenPlayer(
    player: CapPlayer,
    title: String?,
    chapters: List<Chapter>,
    captions: List<TranscriptCue>?,
    overlay: @Composable () -> Unit,
) {
    val activity = LocalActivity.current
    val density = LocalDensity.current
    var dragOffset by remember { mutableFloatStateOf(0f) }
    val shownOffset by animateFloatAsState(dragOffset, tween(if (dragOffset == 0f) 250 else 0))
    Dialog(
        onDismissRequest = { player.isFullscreen = false },
        properties =
            DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        val window = (LocalView.current.parent as? DialogWindowProvider)?.window
        DisposableEffect(window, activity) {
            val previous = activity?.requestedOrientation
            if (player.videoAspect > LANDSCAPE_ASPECT) {
                activity?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            }
            val insets = window?.let { WindowCompat.getInsetsController(it, it.decorView) }
            insets?.systemBarsBehavior =
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            insets?.hide(WindowInsetsCompat.Type.systemBars())
            player.controls.show()
            onDispose {
                if (previous != null) activity.requestedOrientation = previous
            }
        }
        CapPlayerSurface(
            player = player,
            modifier =
                Modifier.graphicsLayer { translationY = shownOffset }
                    .pointerInput(player) {
                        val dismissAt = with(density) { DISMISS_DRAG.toPx() }
                        detectVerticalDragGestures(
                            onDragEnd = {
                                if (dragOffset > dismissAt) player.isFullscreen = false
                                dragOffset = 0f
                            },
                            onDragCancel = { dragOffset = 0f },
                        ) { change, amount ->
                            dragOffset = (dragOffset + amount).coerceAtLeast(0f)
                            change.consume()
                        }
                    },
            isFullscreen = true,
            title = title,
            chapters = chapters,
            captions = captions,
            overlay = overlay,
        )
    }
}

@Composable
private fun GestureLayer(player: CapPlayer) {
    var feedback by remember { mutableStateOf<Pair<Boolean, Long>?>(null) }
    BoxWithConstraints(
        Modifier.fillMaxSize()
            .semantics { hideFromAccessibility() }
            .pointerInput(player) {
                detectTapGestures(
                    onTap = { player.controls.toggle() },
                    onDoubleTap = { offset ->
                        val forward = offset.x > size.width / 2
                        player.skip(if (forward) SKIP_SECONDS else -SKIP_SECONDS)
                        feedback = forward to System.nanoTime()
                    },
                )
            }
    ) {
        val shown = feedback
        LaunchedEffect(shown) {
            if (shown == null) return@LaunchedEffect
            delay(FEEDBACK_SHOWN)
            feedback = null
        }
        AnimatedVisibility(
            visible = shown != null,
            modifier =
                Modifier.align(
                        if (shown?.first == false) Alignment.CenterStart else Alignment.CenterEnd
                    )
                    .padding(horizontal = maxWidth * 0.12f),
            enter = fadeIn(tween(200)) + scaleIn(initialScale = 0.8f),
            exit = fadeOut(tween(200)),
        ) {
            Icon(
                painterResource(
                    if (shown?.first == false) R.drawable.ic_replay_10 else R.drawable.ic_forward_10
                ),
                contentDescription = null,
                tint = Color.White,
                modifier =
                    Modifier.background(Color.Black.copy(alpha = 0.35f), CircleShape)
                        .padding(18.dp)
                        .size(30.dp),
            )
        }
    }
}

@Composable
private fun PlayerControls(
    player: CapPlayer,
    isFullscreen: Boolean,
    title: String?,
    chapters: List<Chapter>,
    captionsAvailable: Boolean,
    compactInlineControls: Boolean = false,
) {
    val controls = player.controls
    if (compactInlineControls && !isFullscreen) {
        if (player.isBuffering && !controls.isScrubbing) {
            CircularProgressIndicator(color = Color.White)
        }
        return
    }
    val visible = controls.visible || !player.isPlaying || rememberTouchExploration()
    val alpha by animateFloatAsState(if (visible) 1f else 0f, tween(200))
    if (alpha == 0f) return
    Box(
        Modifier.fillMaxSize()
            .alpha(alpha)
            .background(
                Brush.verticalGradient(
                    listOf(
                        Color.Black.copy(alpha = 0.45f),
                        Color.Transparent,
                        Color.Transparent,
                        Color.Black.copy(alpha = if (isFullscreen) 0.55f else 0.25f),
                    )
                )
            )
            .then(if (visible) Modifier else Modifier.clearAndSetSemantics {}),
        contentAlignment = Alignment.Center,
    ) {
        if (player.isBuffering && !controls.isScrubbing) {
            CircularProgressIndicator(color = Color.White)
        } else {
            Row(
                horizontalArrangement = Arrangement.spacedBy(28.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                ControlButton(
                    R.drawable.ic_replay_10,
                    stringResource(R.string.player_back),
                    SKIP_BUTTON,
                    enabled = visible,
                ) {
                    player.skip(-SKIP_SECONDS)
                }
                ControlButton(
                    when {
                        player.hasEnded -> R.drawable.ic_replay
                        player.isPlaying -> R.drawable.ic_pause
                        else -> R.drawable.ic_play_arrow
                    },
                    stringResource(
                        when {
                            player.hasEnded -> R.string.player_replay
                            player.isPlaying -> R.string.player_pause
                            else -> R.string.player_play
                        }
                    ),
                    PLAY_BUTTON,
                    enabled = visible,
                    onClick = player::togglePlay,
                )
                ControlButton(
                    R.drawable.ic_forward_10,
                    stringResource(R.string.player_forward),
                    SKIP_BUTTON,
                    enabled = visible,
                ) {
                    player.skip(SKIP_SECONDS)
                }
            }
        }
        Row(
            Modifier.align(Alignment.TopStart)
                .fillMaxWidth()
                .then(if (isFullscreen) Modifier.safeDrawingPadding() else Modifier)
                .padding(horizontal = if (isFullscreen) 20.dp else 8.dp)
                .padding(top = if (isFullscreen) 12.dp else 6.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (isFullscreen) {
                TopBarButton(
                    R.drawable.ic_close,
                    stringResource(R.string.player_close_fullscreen),
                    enabled = visible,
                ) {
                    player.isFullscreen = false
                }
                if (title != null) {
                    Text(
                        title,
                        modifier = Modifier.weight(1f, fill = false),
                        color = Color.White,
                        style = CapType.headline,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            Spacer(Modifier.weight(1f))
            SpeedMenu(player, enabled = visible)
            if (captionsAvailable) CaptionButton(player, enabled = visible)
            if (!isFullscreen) ScreenModeButtons(player, enabled = visible)
        }
        if (isFullscreen && (player.duration ?: 0.0) > 0) {
            PlayerTimeline(
                player = player,
                chapters = chapters,
                modifier =
                    Modifier.align(Alignment.BottomCenter)
                        .safeDrawingPadding()
                        .padding(horizontal = 20.dp)
                        .padding(bottom = 12.dp),
                style = TimelineStyle.Overlay,
            )
        }
    }
}

@Composable
internal fun CaptionButton(player: CapPlayer, enabled: Boolean) {
    TopBarButton(
        if (player.captionsEnabled) R.drawable.ic_closed_caption
        else R.drawable.ic_closed_caption_disabled,
        stringResource(
            if (player.captionsEnabled) R.string.player_hide_captions
            else R.string.player_show_captions
        ),
        enabled = enabled,
        onClick = player::toggleCaptions,
    )
}

@Composable
internal fun ScreenModeButtons(player: CapPlayer, enabled: Boolean) {
    val pictureInPicture = LocalPictureInPicture.current
    if (pictureInPicture?.isSupported == true) {
        TopBarButton(
            R.drawable.ic_picture_in_picture_alt,
            stringResource(R.string.player_picture_in_picture),
            enabled = enabled,
        ) {
            pictureInPicture.enter()
        }
    }
    TopBarButton(
        R.drawable.ic_fullscreen,
        stringResource(R.string.player_fullscreen),
        enabled = enabled,
    ) {
        player.isFullscreen = true
    }
}

@Composable
internal fun TopBarButton(
    @DrawableRes icon: Int,
    label: String,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    IconButton(
        onClick = onClick,
        enabled = enabled,
        modifier = Modifier.size(CapTheme.touchTarget),
        colors =
            IconButtonDefaults.iconButtonColors(
                contentColor = Color.White,
                disabledContentColor = Color.White,
            ),
    ) {
        Icon(painterResource(icon), contentDescription = label, modifier = Modifier.size(22.dp))
    }
}

@Composable
internal fun SpeedMenu(
    player: CapPlayer,
    enabled: Boolean,
    contentColor: Color = Color.White,
    textStyle: androidx.compose.ui.text.TextStyle =
        CapType.subheadline.copy(fontWeight = FontWeight.SemiBold).monospacedDigit(),
) {
    var open by remember { mutableStateOf(false) }
    val name = speedName(player.rate)
    val label = stringResource(R.string.player_speed_label, name)
    Box {
        TextButton(
            onClick = {
                player.controls.show(autoHide = false)
                open = true
            },
            enabled = enabled,
            modifier =
                Modifier.defaultMinSize(CapTheme.touchTarget, CapTheme.touchTarget).semantics {
                    contentDescription = label
                },
            colors =
                ButtonDefaults.textButtonColors(
                    contentColor = contentColor,
                    disabledContentColor = contentColor,
                ),
        ) {
            Text(
                name,
                modifier = Modifier.clearAndSetSemantics {},
                style = textStyle,
            )
        }
        DropdownMenu(
            expanded = open,
            onDismissRequest = {
                open = false
                player.controls.show()
            },
        ) {
            for (speed in CapViewer.PLAYBACK_SPEEDS) {
                val selected = speed == player.rate
                DropdownMenuItem(
                    text = { Text(speedName(speed)) },
                    onClick = {
                        open = false
                        player.changeRate(speed)
                    },
                    modifier = Modifier.semantics { this.selected = selected },
                    trailingIcon =
                        if (selected) {
                            {
                                Icon(
                                    painterResource(R.drawable.ic_check),
                                    contentDescription = null,
                                )
                            }
                        } else {
                            null
                        },
                )
            }
        }
    }
}

internal fun speedName(rate: Float, locale: Locale = Locale.getDefault()): String =
    DecimalFormat("0.##", DecimalFormatSymbols(locale)).format(rate.toDouble()) + "×"

@Composable
private fun ControlButton(
    @DrawableRes icon: Int,
    label: String,
    size: Dp,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    IconButton(
        onClick = onClick,
        enabled = enabled,
        modifier = Modifier.size(size),
        colors =
            IconButtonDefaults.iconButtonColors(
                containerColor = Color.Black.copy(alpha = 0.3f),
                contentColor = Color.White,
                disabledContainerColor = Color.Black.copy(alpha = 0.3f),
                disabledContentColor = Color.White,
            ),
    ) {
        Icon(
            painterResource(icon),
            contentDescription = label,
            modifier = Modifier.size(size * 0.5f),
        )
    }
}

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

private const val SKIP_SECONDS = 10.0
private const val LANDSCAPE_ASPECT = 1.05f
private val DISMISS_DRAG = 120.dp
private val FEEDBACK_SHOWN = 650.milliseconds
private val PLAY_BUTTON = 66.dp
private val SKIP_BUTTON = 48.dp
