package so.cap.mobile.features.home

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.VectorConverter
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.dismiss
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import so.cap.kit.CapSummary
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

@Stable
internal class CapPeekState(private val scope: CoroutineScope) {
    var entry: LibraryEntry? by mutableStateOf(null)
        private set

    var isOpen by mutableStateOf(false)
        private set

    var hovered: CapAction? by mutableStateOf(null)
        private set

    var source = Rect.Zero
        private set

    val lift = Animatable(0f)
    val drag = Animatable(Offset.Zero, Offset.VectorConverter)
    internal val rows = mutableStateMapOf<CapAction, Rect>()

    fun lift(entry: LibraryEntry, from: Rect) {
        this.entry = entry
        source = from
        isOpen = false
        hovered = null
        scope.launch {
            drag.snapTo(Offset.Zero)
            lift.animateTo(LIFTED, CapMotion.snappy())
        }
    }

    fun open() {
        if (entry == null || isOpen) return
        isOpen = true
        scope.launch { lift.animateTo(1f, CapMotion.smooth()) }
    }

    fun open(entry: LibraryEntry, from: Rect) {
        lift(entry, from)
        open()
    }

    fun hover(position: Offset): Boolean {
        if (!isOpen) return false
        val next = rows.entries.firstOrNull { it.value.contains(position) }?.key
        if (next == hovered) return false
        hovered = next
        return next != null
    }

    fun letGo(): CapAction? {
        val chosen = hovered
        hovered = null
        return chosen
    }

    fun close() {
        val closing = entry ?: return
        isOpen = false
        scope.launch {
            coroutineScope {
                launch { drag.animateTo(Offset.Zero, CapMotion.smooth()) }
                launch { lift.animateTo(0f, CapMotion.smooth()) }
            }
            if (entry === closing && !isOpen) forget()
        }
    }

    fun forget() {
        entry = null
        isOpen = false
        hovered = null
        rows.clear()
    }

    private companion object {
        const val LIFTED = 0.08f
    }
}

@Composable
internal fun rememberCapPeek(): CapPeekState {
    val scope = rememberCoroutineScope()
    return remember(scope) { CapPeekState(scope) }
}

@Composable
internal fun CapPeek(
    peek: CapPeekState,
    owned: (CapSummary) -> Boolean,
    isUploading: (CapSummary) -> Boolean,
    pixels: (LibraryEntry) -> Int,
    onOpen: (CapSummary) -> Unit,
    onAction: (CapAction, CapSummary) -> Unit,
    onSelect: (CapSummary) -> Unit,
    onMove: (() -> Unit)?,
    video: @Composable (CapSummary, Modifier) -> Unit,
    modifier: Modifier = Modifier,
) {
    val entry = peek.entry ?: return
    val cap = entry.cap
    val title = cap.title.ifEmpty { stringResource(R.string.cap_untitled) }
    val scrim = CapTheme.colors.scrim
    val keyboard = LocalSoftwareKeyboardController.current
    BackHandler(enabled = peek.isOpen) { peek.close() }
    LaunchedEffect(keyboard) { keyboard?.hide() }
    Box(
        modifier
            .fillMaxSize()
            .then(
                if (!peek.isOpen) Modifier
                else Modifier.pointerInput(peek) { detectTapGestures { peek.close() } }
            )
    ) {
        Box(
            Modifier.fillMaxSize()
                .graphicsLayer { alpha = peek.lift.value.coerceIn(0f, 1f) }
                .background(scrim)
        )
        var target by remember { mutableStateOf(Rect.Zero) }
        PeekLayout(
            Modifier.fillMaxSize()
                .windowInsetsPadding(WindowInsets.safeDrawing)
                .padding(20.dp)
                .semantics {
                    paneTitle = title
                    dismiss {
                        peek.close()
                        true
                    }
                },
            // Held to the picture's lower edge, so the two never pass over each other.
            panelShift = { lerp(peek.source, target, peek.lift.value).bottom - target.bottom },
        ) {
            Box(
                Modifier.onGloballyPositioned { target = it.boundsInRoot() }
                    .graphicsLayer {
                        if (target.width == 0f) {
                            alpha = 0f
                            return@graphicsLayer
                        }
                        val at = lerp(peek.source, target, peek.lift.value)
                        transformOrigin = TransformOrigin(0f, 0f)
                        scaleX = at.width / target.width
                        scaleY = scaleX
                        translationX = at.left - target.left + peek.drag.value.x
                        translationY = at.top - target.top + peek.drag.value.y
                        shadowElevation = 24.dp.toPx() * peek.lift.value.coerceIn(0f, 1f)
                        shape = PictureShape
                    }
                    .clip(PictureShape)
                    .peekDrag(peek) { onOpen(cap) }
                    .semantics { contentDescription = title }
            ) {
                CapPicture(cap, pixels(entry), Modifier.fillMaxSize(), showsLabels = false)
                if (peek.isOpen) video(cap, Modifier.fillMaxSize())
            }
            PeekPanel(
                peek,
                entry,
                title,
                owned(cap),
                isUploading(cap),
                onAction,
                onSelect,
                onMove.takeIf { owned(cap) },
            )
        }
    }
}

@Composable
private fun Modifier.peekDrag(peek: CapPeekState, onOpen: () -> Unit): Modifier {
    val scope = rememberCoroutineScope()
    val away = with(LocalDensity.current) { 88.dp.toPx() }
    val haptics = rememberCapHaptics()
    if (!peek.isOpen) return this
    return pointerInput(peek) { detectTapGestures { onOpen() } }
        .pointerInput(peek) {
            val tracker = VelocityTracker()
            detectDragGestures(
                onDragStart = { tracker.resetTracking() },
                onDragCancel = { peek.close() },
                onDragEnd = {
                    val velocity = tracker.calculateVelocity()
                    val fling = Offset(velocity.x, velocity.y).getDistance()
                    if (peek.drag.value.getDistance() > away || fling > away * 12) {
                        haptics.tick()
                        peek.close()
                    } else {
                        scope.launch { peek.drag.animateTo(Offset.Zero, CapMotion.bouncy()) }
                    }
                },
            ) { change, amount ->
                change.consume()
                tracker.addPosition(change.uptimeMillis, change.position)
                val scale = peek.lift.value
                scope.launch { peek.drag.snapTo(peek.drag.value + amount * scale) }
            }
        }
}

@Composable
private fun PeekPanel(
    peek: CapPeekState,
    entry: LibraryEntry,
    title: String,
    owned: Boolean,
    isUploading: Boolean,
    onAction: (CapAction, CapSummary) -> Unit,
    onSelect: (CapSummary) -> Unit,
    onMove: (() -> Unit)?,
) {
    val colors = CapTheme.colors
    Column(
        Modifier.graphicsLayer {
                val shown = ((peek.lift.value - 0.5f) / 0.5f).coerceIn(0f, 1f)
                val pulled = (peek.drag.value.getDistance() / 240.dp.toPx()).coerceIn(0f, 1f)
                // Solid early, or its words would mix with those behind it.
                alpha = (shown * 3f).coerceAtMost(1f) * (1f - pulled)
                scaleX = 0.94f + 0.06f * shown
                scaleY = scaleX
                transformOrigin = TransformOrigin(0.5f, 0f)
            }
            .clip(RoundedCornerShape(CapTheme.groupRadius))
            .background(if (colors.isDark) colors.panel else colors.canvas)
            .pointerInput(Unit) { detectTapGestures {} }
            .verticalScroll(rememberScrollState())
            .padding(vertical = 6.dp)
    ) {
        Column(Modifier.padding(horizontal = 16.dp, vertical = 10.dp)) {
            Text(
                title,
                color = colors.onCanvas,
                style = CapType.rowTitle,
                maxLines = 3,
                overflow = TextOverflow.Ellipsis,
            )
            CaptionDetail(
                entry.cap,
                entry.stamp,
                owned,
                Modifier.padding(top = 2.dp),
                CapType.secondary,
                place = entry.place,
            )
        }
        val row: @Composable (CapAction) -> Unit = { action ->
            PeekRow(
                text = stringResource(action.label),
                icon = action.icon,
                isHovered = peek.hovered == action,
                modifier = Modifier.onGloballyPositioned { peek.rows[action] = it.boundsInRoot() },
            ) {
                onAction(action, entry.cap)
            }
        }
        val (last, first) =
            CapAction.available(entry.cap, owned, isUploading).partition {
                it == CapAction.Delete || it == CapAction.StopUpload
            }
        first.forEach { row(it) }
        PeekRow(
            text = stringResource(R.string.library_select),
            icon = CapIcons.CheckCircle,
            isHovered = false,
        ) {
            onSelect(entry.cap)
        }
        if (onMove != null) {
            PeekRow(
                text = stringResource(R.string.library_move),
                icon = CapIcons.External,
                isHovered = false,
                onClick = onMove,
            )
        }
        last.forEach { row(it) }
    }
}

@Composable
private fun PeekRow(
    text: String,
    icon: Int,
    isHovered: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val colors = CapTheme.colors
    Row(
        modifier
            .fillMaxWidth()
            .background(if (isHovered) colors.quietFill else colors.quietFill.copy(alpha = 0f))
            .clickable(role = Role.Button, onClick = onClick)
            .heightIn(min = CapTheme.touchTarget)
            .padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            modifier = Modifier.size(20.dp),
            tint = colors.onCanvas,
        )
        Spacer(Modifier.width(14.dp))
        Text(text, color = colors.onCanvas, style = CapType.control)
    }
}

@Composable
private fun PeekLayout(
    modifier: Modifier,
    panelShift: () -> Float,
    content: @Composable () -> Unit,
) {
    Layout(content = content, modifier = modifier) { (picture, panel), constraints ->
        val width = constraints.maxWidth
        val height = constraints.maxHeight
        val gap = 12.dp.roundToPx()
        val side = width > height
        val pictureWidth =
            if (side) minOf((width - gap) * 3 / 5, height * 16 / 9)
            else minOf(width, 480.dp.roundToPx(), height / 2 * 16 / 9)
        val pictureHeight = pictureWidth * 9 / 16
        val panelWidth =
            if (side) minOf(width - pictureWidth - gap, 320.dp.roundToPx())
            else minOf(pictureWidth, 288.dp.roundToPx())
        val shown = picture.measure(Constraints.fixed(pictureWidth, pictureHeight))
        val actions =
            panel.measure(
                Constraints(
                    minWidth = panelWidth,
                    maxWidth = panelWidth,
                    maxHeight = if (side) height else height - pictureHeight - gap,
                )
            )
        layout(width, height) {
            if (side) {
                val left = (width - pictureWidth - gap - panelWidth) / 2
                shown.place(left, (height - pictureHeight) / 2)
                actions.place(left + pictureWidth + gap, (height - actions.height) / 2)
            } else {
                val top = (height - pictureHeight - gap - actions.height) / 2
                val left = (width - pictureWidth) / 2
                shown.place(left, top)
                actions.placeWithLayer(left, top + pictureHeight + gap) {
                    translationY = panelShift()
                }
            }
        }
    }
}
