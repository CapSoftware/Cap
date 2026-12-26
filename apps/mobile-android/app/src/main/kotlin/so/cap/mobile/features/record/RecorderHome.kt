package so.cap.mobile.features.record

import android.provider.Settings
import androidx.annotation.DrawableRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsIgnoringVisibility
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import so.cap.kit.CapSummary
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.LocalToastFloor
import so.cap.mobile.designsystem.toastsStandHere
import so.cap.mobile.features.launch.LaunchFlight
import so.cap.mobile.features.launch.LaunchLockup
import so.cap.mobile.services.overlay.staysClearOfOverlay

internal enum class RecorderVisualPhase {
    Idle,
    Countdown,
    Live,
    Paused,
    Saving,
    After,
}

internal data class RecorderDialMode(
    val id: String,
    val title: String,
    val label: String,
    val enabled: Boolean = true,
)

internal data class RecorderNotice(val title: String, val message: String)

internal class RecorderHeader(
    val latestCap: CapSummary?,
    val accountName: String,
    val onLibrary: () -> Unit,
    val onSettings: () -> Unit,
    val onClose: () -> Unit,
)

@Composable
internal fun RecorderHome(
    modes: List<RecorderDialMode>,
    mode: String,
    onMode: (String) -> Unit,
    phase: RecorderVisualPhase,
    form: StageForm,
    clock: DialClock,
    words: DialWords,
    primary: RecorderAction?,
    choices: RecorderChoices,
    header: RecorderHeader,
    modifier: Modifier = Modifier,
    delay: DelayControl? = null,
    leading: RecorderAction? = null,
    hints: List<RecorderHint> = emptyList(),
    voice: RecorderVoice? = null,
    camera: CameraSeat? = null,
    finder: (@Composable (Modifier) -> Unit)? = null,
    finderTools: (@Composable () -> Unit)? = null,
    picture: (@Composable (Modifier) -> Unit)? = null,
    pictureAspect: Float? = null,
    info: (@Composable () -> Unit)? = null,
    notice: RecorderNotice? = null,
    opening: (@Composable (Modifier) -> Unit)? = null,
    dial: DialState = remember { DialState((clock as? DialClock.Resting)?.seconds ?: 0) },
    motion: StageMotion = remember { StageMotion(form) },
) {
    val colors = CapTheme.colors
    val idle = phase == RecorderVisualPhase.Idle
    val after = phase == RecorderVisualPhase.After
    val selected = modes.indexOfFirst { it.id == mode }.coerceAtLeast(0)
    val choose: (Int) -> Unit = { modes.getOrNull(it)?.let { option -> onMode(option.id) } }
    val swipe = rememberModeSwipe(selected)
    val still = animationsAreOff()
    val toasted = LocalToastFloor.current?.isTaken == true
    LaunchedEffect(form) { motion.become(form, still) }
    pictureAspect?.let { motion.pictureAspect = it }
    Box(
        modifier
            .fillMaxSize()
            .background(colors.canvas)
            // Recording from the camera hides the system bars; the dial must not move with them.
            .windowInsetsPadding(
                WindowInsets.systemBarsIgnoringVisibility
                    .union(WindowInsets.displayCutout)
                    .only(WindowInsetsSides.Vertical)
            )
            .swipesModes(swipe, selected, modes.size, idle, choose),
        contentAlignment = Alignment.TopCenter,
    ) {
        BoxWithConstraints(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
            val window = maxHeight
            val wide = maxWidth > maxHeight && maxHeight < 560.dp
            LaunchedEffect(wide) { motion.turned(wide) }
            val barHeight = if (wide) RecorderActionHeight + 16.dp else RecorderActionHeight + 28.dp
            // Android shows what was copied over the bottom left corner, on top of whatever is
            // there. After a recording that must be the choice that says the same, not Share.
            val raised by
                animateFloatAsState(
                    if (after && !wide) 1f else 0f,
                    if (after) snap() else CapMotion.smooth(),
                    label = "recorder-share-raised",
                )
            val stripHeight = recorderStripHeight()
            // Two lines above each other need the room of a tall window, or of one that scrolls.
            val roomy = window >= 680.dp || LocalDensity.current.fontScale > 1.15f
            val hintHeight = recorderHintHeight()
            // When everything can't fit it scrolls, and must stop above the bar: what is behind the
            // bar counts as on screen for TalkBack, so it would never be brought into view.
            var cramped by remember { mutableStateOf(false) }
            val aboveBar = cramped && !after && !wide
            val body = if (aboveBar) window - barHeight else window
            Box(
                (if (wide) Modifier else Modifier.widthIn(max = 560.dp)).fillMaxSize(),
                contentAlignment = if (wide) Alignment.BottomEnd else Alignment.BottomCenter,
            ) {
                RecorderBody(
                    motion = motion,
                    wide = wide,
                    after = after,
                    reserved = if (aboveBar) 0.dp else barHeight,
                    hint = hintHeight,
                    secondHint = if (roomy) hintHeight else 0.dp,
                    onCramped = { cramped = it },
                    raised = { raised },
                    smallest = if (notice != null && choicesAreStacked()) 360.dp else 196.dp,
                    modifier =
                        Modifier.align(Alignment.TopCenter)
                            .height(body)
                            .verticalScroll(rememberScrollState()),
                    height = body,
                    stage = {
                        RecorderStage(
                            motion,
                            dial,
                            clock,
                            words,
                            delay,
                            voice,
                            finder = finder,
                            finderTools = finderTools,
                            picture = picture,
                            notice = notice,
                        )
                        opening?.invoke(Modifier.at { motion.pose()?.frame })
                        CameraBubble(
                            camera.takeIf { form == StageForm.Dial && notice == null },
                            { motion.space?.seat },
                        )
                    },
                    header = { RecorderHeaderBar(header, idle, after) },
                    switch = {
                        ModeSwitch(
                            modes,
                            selected,
                            swipe,
                            choose,
                            Modifier.padding(horizontal = CapTheme.compactMargin).goneWhen(!idle),
                        )
                    },
                    shelf = {
                        RecorderShelf(
                            if (idle && !toasted) hints else emptyList(),
                            stacked = roomy && finder == null,
                            Modifier.padding(horizontal = CapTheme.compactMargin),
                        )
                    },
                    strip = {
                        RecorderChoiceStrip(
                            choices,
                            Modifier.toastsStandHere()
                                .staysClearOfOverlay()
                                .padding(horizontal = CapTheme.compactMargin),
                        )
                    },
                    info = { info?.invoke() },
                )
                RecorderActionBar(
                    primary,
                    leading,
                    if (wide)
                        Modifier.fillMaxWidth(.5f)
                            .toastsStandHere()
                            .padding(horizontal = CapTheme.compactMargin, vertical = 8.dp)
                    else
                        Modifier.offset {
                                IntOffset(0, -((stripHeight - 8.dp) * raised).roundToPx())
                            }
                            .toastsStandHere()
                            .background(colors.canvas)
                            .padding(horizontal = CapTheme.compactMargin)
                            .padding(top = 12.dp, bottom = 16.dp),
                )
            }
        }
    }
}

/**
 * The dial's place comes from the window and from parts whose height never changes, so switching
 * modes or starting a recording can't move it.
 */
@Composable
private fun RecorderBody(
    motion: StageMotion,
    wide: Boolean,
    after: Boolean,
    reserved: Dp,
    hint: Dp,
    secondHint: Dp,
    onCramped: (Boolean) -> Unit,
    raised: () -> Float,
    smallest: Dp,
    height: Dp,
    modifier: Modifier,
    stage: @Composable () -> Unit,
    header: @Composable () -> Unit,
    switch: @Composable () -> Unit,
    shelf: @Composable () -> Unit,
    strip: @Composable () -> Unit,
    info: @Composable () -> Unit,
) {
    val keyboard = WindowInsets.ime
    val safe = WindowInsets.systemBarsIgnoringVisibility.union(WindowInsets.displayCutout)
    Layout(
        contents = listOf(stage, header, switch, shelf, strip, info),
        modifier = modifier.fillMaxWidth().onPlaced { motion.origin = it.positionInRoot() },
    ) { slots, constraints ->
        val (stages, headers, switches, shelves, strips) = slots
        val infos = slots[5]
        val width = constraints.maxWidth
        val pane = if (wide) width / 2 else width
        val line = Constraints(minWidth = pane, maxWidth = pane)
        val top = headers.map { it.measure(line) }
        val tabs = switches.map { it.measure(line) }
        val hints = shelves.map { it.measure(line) }
        val inputs = strips.map { it.measure(line) }
        val results = infos.map { it.measure(line) }
        val topHeight = top.maxOfOrNull { it.height } ?: 0
        val tabsHeight = tabs.maxOfOrNull { it.height } ?: 0
        val hintHeight = hint.roundToPx()
        val secondHeight = secondHint.roundToPx()
        val inputsHeight = inputs.maxOfOrNull { it.height } ?: 0
        val resultsHeight = results.maxOfOrNull { it.height } ?: 0
        val keyboardHeight = (keyboard.getBottom(this) - safe.getBottom(this)).coerceAtLeast(0)
        val gap = if (wide) 0 else 14.dp.roundToPx()
        val viewport = height.roundToPx()
        val bar = reserved.roundToPx()
        val stack = topHeight + tabsHeight + hintHeight + secondHeight + inputsHeight + bar
        val needed = if (wide) stack else stack + gap * 2 + smallest.roundToPx()
        onCramped(needed > viewport)
        val total = maxOf(viewport, needed)
        val margin = CapTheme.pageMargin.toPx()
        val area: Rect
        val infoTop: Float
        if (wide) {
            area = Rect(margin, gap.toFloat(), pane - 8.dp.toPx(), viewport - 8.dp.toPx())
            infoTop = area.bottom + 20.dp.toPx()
        } else {
            val from = (topHeight + tabsHeight + gap).toFloat()
            val floorOfOne = (total - bar - inputsHeight - hintHeight - gap).toFloat()
            // The dial is round, so on a tall window there is room under it that a second line
            // can use without the dial giving any of its own.
            val round = minOf(width - 24.dp.toPx(), StageSpace.DIAL * density)
            val spare = floorOfOne - from - round
            val to = floorOfOne - (secondHeight * 2 - spare).coerceIn(0f, secondHeight.toFloat())
            area = Rect(12.dp.toPx(), from, width - 12.dp.toPx(), to)
            // Whoever renames the recording sees what they type: it rides up on the keyboard, and
            // the
            // picture makes the room.
            val floor = minOf(floorOfOne + hintHeight, (viewport - keyboardHeight - gap).toFloat())
            infoTop = floor - resultsHeight
        }
        val space =
            StageSpace(
                density,
                area.top.coerceAtMost(0f),
                area,
                if (after) infoTop else area.bottom + 20.dp.toPx(),
                if (wide)
                    Rect(
                        (width - pane).toFloat(),
                        0f,
                        width.toFloat(),
                        (total - bar - inputsHeight).toFloat(),
                    )
                else null,
                // The mode switch has gone by then, so the picture can have its place.
                if (wide) area.top else topHeight + gap.toFloat(),
            )
        if (motion.space != space) motion.space = space
        val objects = stages.map { it.measure(Constraints.fixed(width, total)) }
        layout(width, total) {
            objects.forEach { it.place(0, 0) }
            val x = width - pane
            top.forEach { it.place(x, 0) }
            tabs.forEach { it.place(x, topHeight) }
            val inputsTop = total - bar - inputsHeight
            val lowered = (bar * raised()).toInt()
            inputs.forEach { it.place(x, inputsTop + lowered) }
            hints.forEach { it.place(x, inputsTop - it.height) }
            results.forEach { it.place(x, if (wide) topHeight else infoTop.toInt()) }
        }
    }
}

@Composable
private fun RecorderHeaderBar(header: RecorderHeader, idle: Boolean, after: Boolean) {
    val colors = CapTheme.colors
    val compact = LocalDensity.current.fontScale > 1.35f
    Box(Modifier.padding(top = 4.dp, bottom = 4.dp)) {
        CapTopBar(
            modifier = Modifier.padding(end = 4.dp).goneWhen(!idle),
            navigation = {
                if (compact) {
                    RecorderLibraryTile(
                        header.latestCap,
                        enabled = idle,
                        onClick = header.onLibrary,
                    )
                } else {
                    LaunchLockup(LaunchFlight.Return, Modifier.padding(start = 12.dp, end = 10.dp))
                }
            },
            actions = {
                if (!compact) {
                    RecorderLibraryTile(
                        header.latestCap,
                        enabled = idle,
                        onClick = header.onLibrary,
                    )
                }
                CapIconButton(
                    icon = CapIcons.Settings,
                    label = stringResource(R.string.recorder_open_settings),
                    onClick = header.onSettings,
                    tint = colors.onCanvas,
                    modifier =
                        Modifier.clip(CircleShape).semantics {
                            if (header.accountName.isNotBlank())
                                stateDescription = header.accountName
                        },
                )
            },
        )
        if (after) {
            CapTopBar(
                navigation = {
                    CapIconButton(
                        CapIcons.Close,
                        stringResource(R.string.after_close),
                        header.onClose,
                        modifier = Modifier.testTag("afterClose"),
                    )
                }
            )
        }
    }
}

/** Keeps its place but can't be seen, read or touched. */
@Composable
private fun Modifier.goneWhen(gone: Boolean): Modifier {
    val shown by animateFloatAsState(if (gone) 0f else 1f, CapMotion.fade(), label = "gone")
    val faded = graphicsLayer { alpha = shown }
    return if (gone) faded.outOfReach() else faded
}

/** Can't be read or touched, for what is still on its way out. */
internal fun Modifier.outOfReach(): Modifier =
    clearAndSetSemantics {}
    .pointerInput(Unit) {
        awaitPointerEventScope {
            while (true) {
                awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
            }
        }
    }

@Composable
internal fun RecorderIcon(@DrawableRes resource: Int, color: Color = CapTheme.colors.onCanvas) {
    Icon(painterResource(resource), null, Modifier.size(22.dp), tint = color)
}

@Composable
internal fun animationsAreOff(): Boolean {
    val resolver = LocalContext.current.contentResolver
    return remember(resolver) {
        Settings.Global.getFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
    }
}
