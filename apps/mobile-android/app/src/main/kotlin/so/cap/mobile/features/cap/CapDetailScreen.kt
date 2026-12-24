package so.cap.mobile.features.cap

import android.app.Activity
import android.content.Context
import android.content.pm.ActivityInfo
import android.provider.Settings
import android.view.OrientationEventListener
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.compose.animation.EnterExitState
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import so.cap.kit.CapDetail
import so.cap.kit.CapEditState
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.PictureFrame
import so.cap.kit.UploadPhase
import so.cap.mobile.R
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapNotice
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapSharedScope
import so.cap.mobile.designsystem.LocalCapSharedVisibility
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.features.cap.CapDetailModel.Content
import so.cap.mobile.features.home.LocalCapSelection

@Composable
fun CapDetailScreen(
    model: CapDetailModel,
    player: CapPlayer?,
    session: SessionModel,
    onBack: () -> Unit,
    onEdit: (CapEditState) -> Unit,
    onAnalytics: (CapSummary) -> Unit,
) {
    LaunchedEffect(model) { model.load() }
    val isPaneRoot = LocalCapSelection.current?.selected == model.id.rawValue
    val bar: @Composable (ViewerState?) -> Unit = { viewer ->
        CapMediaTheme {
            Row(Modifier.fillMaxSize(), verticalAlignment = Alignment.CenterVertically) {
                CapIconButton(
                    if (isPaneRoot) CapIcons.Close else CapIcons.Back,
                    stringResource(
                        if (isPaneRoot) R.string.viewer_close_detail else R.string.navigate_back
                    ),
                    onClick = onBack,
                    tint = Color.White,
                    modifier = Modifier.padding(start = 2.dp),
                )
                Box(
                    Modifier.weight(1f).placedWhile { viewer?.isStrip != true },
                    contentAlignment = Alignment.Center,
                ) {
                    LeavingLine(model, Modifier.padding(horizontal = 8.dp))
                }
                val detail = model.known
                if (detail != null) {
                    // Hidden, not removed: the sheets and dialogs these open belong to them.
                    Row(Modifier.placedWhile { viewer?.isStrip != true }) {
                        CapMoreActions(
                            model,
                            player,
                            detail,
                            session,
                            onClose = onBack,
                            onEdit = onEdit,
                            onAnalytics = onAnalytics,
                        )
                    }
                }
            }
        }
    }
    if (model.content == Content.Locked) {
        Column(
            Modifier.fillMaxSize()
                .background(CapTheme.colors.viewer)
                .windowInsetsPadding(WindowInsets.systemBars)
        ) {
            Box(Modifier.fillMaxWidth().height(ViewerSizes.bar)) { bar(null) }
            CapMediaTheme { PasswordGate(model) }
        }
    } else {
        Viewer(model, player, session, bar, onBack)
    }
    if (model.showsEditingProRequired) {
        CapNotice(
            title = stringResource(R.string.editor_pro_title),
            body = stringResource(R.string.editor_pro_message),
            onDismiss = { model.showsEditingProRequired = false },
        )
    }
}

private fun Modifier.placedWhile(shown: () -> Boolean): Modifier =
    layout { measurable, constraints ->
        val placeable = measurable.measure(constraints)
        layout(placeable.width, placeable.height) { if (shown()) placeable.place(0, 0) }
    }

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Viewer(
    model: CapDetailModel,
    player: CapPlayer?,
    session: SessionModel,
    bar: @Composable (ViewerState?) -> Unit,
    onBack: () -> Unit,
) {
    val viewer = rememberViewerState(player)
    val poster = rememberPoster(model.id, model.knownCap, model.ownPicture)
    val detail = model.detail
    val problem = problemFor(model)
    RetryWhenOnline(model)
    val inPane = LocalCapSelection.current != null
    if (model.knownCap != null) ContentMark("cap")
    val playable = player?.takeUnless {
        model.playbackFailed ||
            (problem != null && !(model.isOutOfReach && model.playsOwnFilm)) ||
            (model.mediaUrl == null && detail?.cap?.isProcessing == true) ||
            detail?.viewer?.isScreenshot == true ||
            detail?.viewer?.overShareLimit == true
    }
    val showsPicture =
        problem == null || playable != null || (model.isOutOfReach && poster.image != null)
    val shape =
        when {
            !showsPicture -> WIDE
            playable?.knowsAspect == true -> playable.videoAspect
            else -> poster.aspect?.let { if (PictureFrame.isPage(it)) PAGE else it } ?: WIDE
        }.coerceIn(TALLEST, WIDEST)
    val aspect = animateFloatAsState(shape, CapMotion.smooth(0.001f), label = "aspect")
    LaunchedEffect(player, playable) {
        if (player != null && playable == null) {
            player.isFullscreen = false
        }
    }
    val isScreenshot = problem == null && detail?.viewer?.isScreenshot == true
    val picture = rememberPictureView(viewer, poster, model.knownCap, isScreenshot) { aspect.value }
    FullscreenEffect(viewer, playable, picture)
    var isWriting by remember { mutableStateOf(false) }
    KeyboardEffect(viewer, isWriting) { model.highlightedCommentId != null }
    val landed = rememberLanded()
    if (landed) ContentMark("cap-landed")
    val rest = animateFloatAsState(if (landed) 1f else 0f, CapMotion.fade(), label = "rest")
    val afterTheFlight: @Composable (@Composable () -> Unit) -> Unit = { content ->
        if (landed) Box(Modifier.graphicsLayer { alpha = rest.value }) { content() }
    }
    Box(Modifier.fillMaxSize()) {
        ViewerScaffold(
            viewer = viewer,
            aspect = { aspect.value },
            inPane = inPane,
            hasTimeline = (playable?.duration ?: 0.0) > 0 || model.expectsVideo,
            room = rememberConversationRoom(model.knownCap?.title),
            bar = { Box(Modifier.placedWhile { !viewer.isFull }) { bar(viewer) } },
            stage = {
                CapMediaTheme {
                    if (problem != null && !showsPicture) {
                        ProblemFrame(problem.icon, problem.isMissing)
                    } else {
                        Stage(
                            model,
                            playable,
                            detail,
                            viewer,
                            poster,
                            picture,
                            aspect = { aspect.value },
                            canPull = !inPane,
                            landed = landed,
                            onReply =
                                if (model.commentsEnabled && detail != null) {
                                    {
                                        playable?.isFullscreen = false
                                        model.requestComposer()
                                    }
                                } else null,
                        )
                    }
                }
            },
            timeline = {
                val known = model.known
                val isWaiting = model.held != null && playable?.hasFrame != true
                if (
                    playable != null && known != null && !playable.isPictureInPicture && !isWaiting
                ) {
                    afterTheFlight {
                        CapMediaTheme {
                            PlayerTimeline(
                                playable,
                                known.chaptersShown,
                                model.timelineComments,
                                onMarker = { model.markerSelected(it) },
                                trackModifier = Modifier.reactionLanding(model),
                            )
                        }
                    }
                }
            },
            strip = {
                if (viewer.showsStrip) {
                    CapMediaTheme {
                        ViewerStrip(
                            playable,
                            model.knownCap?.title.orEmpty(),
                            onOpen = viewer::expand,
                            Modifier.reactionLandingOnStrip(model),
                        )
                    }
                }
            },
            feed = {
                val title = model.knownCap?.title
                if (title != null && problem == null && rest.value < 1f) {
                    Box(
                        Modifier.clearAndSetSemantics {}
                            .padding(horizontal = MARGIN, vertical = FEED_TOP)
                    ) {
                        CapTitle(title.ifEmpty { stringResource(R.string.cap_untitled) })
                    }
                }
                afterTheFlight {
                    when {
                        problem != null -> ProblemDetails(model, problem, onBack)
                        detail == null -> LoadingDetails(model.knownCap?.title)
                        else -> Talk(model, playable, detail, session, viewer)
                    }
                }
            },
            composer = {
                if (detail != null) afterTheFlight { ConversationComposer(model, playable) }
            },
            // Only a field on this page: a dialog has the keyboard to itself.
            modifier = Modifier.fillMaxSize().onFocusChanged { isWriting = it.hasFocus },
        )
        ReactionFlights(model, playable)
    }
}

/**
 * False while the picture is still on its way here from the page before. Faces and many words take
 * long to draw the first time, and the picture would jump, so what is under the title is made after
 * that. A page that no picture flies to has nothing to wait for.
 */
@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
private fun rememberLanded(): Boolean {
    val visibility = LocalCapSharedVisibility.current ?: return true
    val shared = LocalCapSharedScope.current ?: return true
    val page = visibility.transition
    var landed by rememberSaveable { mutableStateOf(page.currentState == EnterExitState.Visible) }
    if (landed) return true
    val way =
        page.animateFloat({ CapMotion.smooth(0.001f) }, label = "landing") {
            if (it == EnterExitState.Visible) 1f else 0f
        }
    LaunchedEffect(shared, way) {
        repeat(2) { withFrameNanos {} }
        if (shared.isTransitionActive) snapshotFlow { way.value }.first { it > LANDED }
        landed = true
    }
    return false
}

/** Keeps the room for the times while there is none to show, as when an edit is applied. */
private val CapDetailModel.expectsVideo: Boolean
    get() =
        when (val content = content) {
            Content.Loading -> knownCap == null || knownCap?.durationSeconds != null
            is Content.Loaded ->
                content.detail.run {
                    !viewer.isScreenshot &&
                        !viewer.overShareLimit &&
                        cap.upload?.phase != UploadPhase.ERROR
                }
            else -> false
        }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Talk(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    session: SessionModel,
    viewer: ViewerState,
) {
    val scope = rememberCoroutineScope()
    var isRefreshing by remember { mutableStateOf(false) }
    val conversation = rememberConversationState(model)
    ContentMark("cap-talk")
    ConversationEffects(model, player, detail)
    ScrolledEffect(conversation.list(model.currentSection), viewer)
    PullToRefreshBox(
        isRefreshing = isRefreshing,
        onRefresh = {
            scope.launch {
                isRefreshing = true
                try {
                    model.refresh().join()
                } finally {
                    isRefreshing = false
                }
            }
        },
        modifier = Modifier.fillMaxSize(),
    ) {
        ConversationFeed(
            model = model,
            player = player,
            detail = detail,
            session = session,
            state = conversation,
            modifier = Modifier.nestedScroll(viewer.scrolling),
        )
    }
}

/**
 * A finger shrinks the video before the list moves, but a screen reader, a key or a jump to a
 * comment can move the list alone.
 */
@Composable
private fun ScrolledEffect(list: LazyListState, viewer: ViewerState) {
    LaunchedEffect(list, viewer) {
        var before = Long.MAX_VALUE
        snapshotFlow { list.place }
            .collect { now ->
                if (now > before && viewer.isOpen) viewer.shrink()
                before = now
            }
    }
    LaunchedEffect(list, viewer) {
        snapshotFlow { list.isScrollInProgress }
            .collect { scrolling -> if (!scrolling) viewer.rest(moved = list.place > 0) }
    }
}

private val LazyListState.place: Long
    get() = (firstVisibleItemIndex.toLong() shl Int.SIZE_BITS) + firstVisibleItemScrollOffset

@Composable
private fun ViewerStrip(
    player: CapPlayer?,
    title: String,
    onOpen: () -> Unit,
    modifier: Modifier,
) {
    val label = stringResource(R.string.viewer_open_video)
    Box(
        modifier.fillMaxSize().drawBehind {
            if (player == null) return@drawBehind
            val line = 2.dp.toPx()
            val end = player.progress(player.duration ?: 0.0) * size.width
            drawRect(
                Color.White.copy(alpha = 0.2f),
                topLeft = Offset(0f, size.height - line),
                size = Size(size.width, line),
            )
            drawRect(
                Color.White,
                topLeft = Offset(0f, size.height - line),
                size = Size(end, line),
            )
        }
    ) {
        Row(
            Modifier.fillMaxSize()
                .padding(start = ViewerSizes.stripInset)
                .clickable(onClickLabel = label, onClick = onOpen)
                .padding(start = ViewerSizes.stripPictureWidth + 12.dp, end = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f)) {
                Text(
                    title,
                    color = Color.White,
                    style = CapType.secondary.copy(fontWeight = CapType.control.fontWeight),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (player != null) {
                    Text(
                        stringResource(
                            R.string.viewer_strip_time,
                            CapFormat.timestamp(player.second.toDouble()),
                            CapFormat.timestamp(player.duration ?: 0.0),
                        ),
                        modifier = Modifier.clearAndSetSemantics {},
                        color = CapTheme.colors.onCanvasSecondary,
                        style = CapType.caption.monospacedDigit(),
                        maxLines = 1,
                    )
                }
            }
            if (player != null) {
                CapIconButton(
                    when {
                        player.hasEnded -> CapIcons.Replay
                        player.wantsToPlay -> CapIcons.Pause
                        else -> CapIcons.Play
                    },
                    stringResource(
                        when {
                            player.hasEnded -> R.string.player_replay
                            player.wantsToPlay -> R.string.player_pause
                            else -> R.string.player_play
                        }
                    ),
                    onClick = player::togglePlay,
                    tint = Color.White,
                )
            }
        }
    }
}

/** Typing tucks the video away and brings it back, unless there is a sent comment to look at. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun KeyboardEffect(viewer: ViewerState, isWriting: Boolean, hasSent: () -> Boolean) {
    val typing = isWriting && WindowInsets.isImeVisible
    var made by remember { mutableStateOf(false) }
    LaunchedEffect(typing) {
        if (typing && viewer.isOpen) {
            made = true
            viewer.shrink()
        } else if (!typing && made) {
            made = false
            if (!hasSent()) viewer.expand()
        }
    }
}

@Composable
private fun FullscreenEffect(viewer: ViewerState, player: CapPlayer?, picture: PictureView?) {
    val activity = LocalActivity.current
    val window = LocalWindowInfo.current.containerSize
    val full = player?.isFullscreen == true || (picture != null && viewer.isReading)
    val wide = (player?.videoAspect ?: 1f) > LANDSCAPE
    val turns = full && wide && window.width < window.height && activity.isPhoneSized()
    LaunchedEffect(viewer, full) {
        viewer.fill(
            full,
            animated = !turns,
            frame = picture?.frameFor(full),
        )
        if (full) player?.controls?.show()
    }
    if (player != null) TurnToFill(player, activity)
    BackHandler(enabled = full) {
        player?.isFullscreen = false
        viewer.isReading = false
    }
    if (!full || activity == null) return
    DisposableEffect(activity, wide) {
        val before = activity.requestedOrientation
        if (player == null)
            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_FULL_USER
        else if (wide)
            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        val bars = WindowCompat.getInsetsController(activity.window, activity.window.decorView)
        bars.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        bars.hide(WindowInsetsCompat.Type.systemBars())
        onDispose {
            activity.requestedOrientation = before
            bars.show(WindowInsetsCompat.Type.systemBars())
        }
    }
}

private fun Activity?.isPhoneSized(): Boolean =
    this != null && resources.configuration.smallestScreenWidthDp < 600

/** Phones keep the app upright, so turning one on its side opens the video full screen instead. */
@Composable
private fun TurnToFill(player: CapPlayer, activity: Activity?) {
    val context = LocalContext.current
    if (!activity.isPhoneSized() || player.videoAspect <= LANDSCAPE) return
    DisposableEffect(player, context) {
        var turned = false
        val listener =
            object : OrientationEventListener(context) {
                override fun onOrientationChanged(orientation: Int) {
                    if (orientation == ORIENTATION_UNKNOWN) return
                    val sideways = orientation in 65..115 || orientation in 245..295
                    val upright = orientation < 25 || orientation > 335
                    if (sideways && !turned && player.isPlaying && !player.isPictureInPicture) {
                        if (!context.turnsByItself()) return
                        turned = true
                        player.isFullscreen = true
                    } else if (upright && turned) {
                        turned = false
                        player.isFullscreen = false
                    }
                }
            }
        listener.enable()
        onDispose { listener.disable() }
    }
}

private fun Context.turnsByItself(): Boolean =
    Settings.System.getInt(contentResolver, Settings.System.ACCELEROMETER_ROTATION, 0) == 1

private const val LANDED = 0.97f
private const val WIDE = 16f / 9f
private const val LANDSCAPE = 1.05f
private const val PAGE = 0.8f
private const val TALLEST = 0.4f
private const val WIDEST = 3f
