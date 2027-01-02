package so.cap.mobile.features.home

import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.lazy.grid.LazyGridItemInfo
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.mobile.app.LibraryLayout
import so.cap.mobile.designsystem.CapHaptics

internal class LibraryTouchHandler(
    private val grid: LazyGridState,
    private val morph: LibraryMorph,
    private val selection: LibrarySelection,
    private val peek: CapPeekState,
    private val haptics: CapHaptics,
    private val scope: CoroutineScope,
    private val density: Density,
) : LibraryTouch {
    var entries: Map<String, LibraryEntry> = emptyMap()
    var order: List<String> = emptyList()
    var origin = Offset.Zero
    var onLayout: ((LibraryLayout) -> Unit)? = null
    var onAction: (CapAction, LibraryEntry) -> Unit = { _, _ -> }

    private var opening: Job? = null
    private var scrolling: Job? = null
    private var finger = Offset.Zero
    private var held: LibraryEntry? = null
    private var pinchedAt = 1f

    private fun itemAt(position: Offset): LazyGridItemInfo? {
        val x = position.x - morph.margin
        val y = position.y - grid.layoutInfo.beforeContentPadding
        return grid.layoutInfo.visibleItemsInfo.firstOrNull { item ->
            item.key in entries &&
                x >= item.offset.x &&
                x < item.offset.x + item.size.width &&
                y >= item.offset.y &&
                y < item.offset.y + item.size.height
        }
    }

    fun pictureOf(entry: LibraryEntry): Rect? =
        grid.layoutInfo.visibleItemsInfo
            .firstOrNull { it.key == entry.key }
            ?.let { morph.pictureOf(it).translate(origin) }

    override fun hold(position: Offset): Boolean {
        val item = itemAt(position) ?: return false
        val entry = entries[item.key] ?: return false
        held = entry
        finger = position
        if (selection.isActive) {
            startSweep(entry)
        } else {
            haptics.start()
            peek.lift(entry, morph.pictureOf(item).translate(origin))
            opening = scope.launch {
                delay(OPENS_AFTER)
                peek.open()
            }
        }
        return true
    }

    private fun startSweep(entry: LibraryEntry) {
        haptics.detent()
        selection.startSweep(entry.cap.id)
        scrolling = scope.launch { scrollAtTheEdges() }
    }

    override fun drag(position: Offset, distance: Float) {
        finger = position
        if (selection.isSweeping) {
            sweep()
            return
        }
        // The menu can open under a finger that is only holding still.
        if (distance < with(density) { MOVES_AFTER.toPx() } && peek.hovered == null) return
        if (peek.isOpen) {
            if (peek.hover(position + origin)) haptics.detent()
        } else {
            val entry = held ?: return
            opening?.cancel()
            peek.forget()
            startSweep(entry)
            sweep()
        }
    }

    private fun sweep() {
        val entry = itemAt(finger)?.let { entries[it.key] } ?: return
        if (selection.sweepTo(entry.cap.id, order)) haptics.tick()
    }

    private suspend fun scrollAtTheEdges() {
        var last = withFrameNanos { it }
        while (true) {
            val now = withFrameNanos { it }
            val seconds = (now - last) / 1_000_000_000f
            last = now
            val edge = with(density) { EDGE.toPx() }
            val height = grid.layoutInfo.viewportSize.height
            val bottom = height - grid.layoutInfo.afterContentPadding * 0.6f
            val push =
                when {
                    finger.y < edge -> (finger.y - edge) / edge
                    finger.y > bottom - edge -> (finger.y - bottom + edge) / edge
                    else -> 0f
                }
            if (push != 0f) {
                val speed = with(density) { EDGE_SPEED.toPx() }
                grid.scrollBy(push.coerceIn(-1.5f, 1.5f) * speed * seconds)
                sweep()
            }
        }
    }

    override fun release() {
        held = null
        scrolling?.cancel()
        if (selection.isSweeping) {
            selection.endSweep()
            return
        }
        opening?.cancel()
        peek.open()
        val entry = peek.entry ?: return
        peek.letGo()?.let { onAction(it, entry) }
    }

    override fun pinch(zoom: Float) {
        val change = onLayout ?: return
        val turned = zoom / pinchedAt
        val next =
            when {
                turned < 1 / PINCHED && morph.layout == LibraryLayout.GRID -> LibraryLayout.LIST
                turned > PINCHED && morph.layout == LibraryLayout.LIST -> LibraryLayout.GRID
                else -> return
            }
        pinchedAt = zoom
        haptics.detent()
        change(next)
    }

    override fun pinchEnd() {
        pinchedAt = 1f
    }

    private companion object {
        const val PINCHED = 1.22f
        val OPENS_AFTER = 160.milliseconds
        val MOVES_AFTER = 14.dp
        val EDGE = 96.dp
        val EDGE_SPEED = 900.dp
    }
}
