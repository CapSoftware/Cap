package so.cap.mobile.features.screenshot

import android.graphics.RenderNode
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Canvas
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import kotlin.math.ceil
import kotlin.math.floor

/**
 * The picture and its marks, painted once and kept. The mark in hand is taken out of its sheet and
 * drawn on top, so it moves at the same cost among fifty others as alone. A chosen mark waits there
 * already, and one just put down goes back into its sheet once the hand rests: painting a sheet
 * again takes in every mark that crosses that one, which is no work for a frame someone is moving.
 */
class ScreenshotSheets(images: ScreenshotImages) {
    private val size = Size(images.width.toFloat(), images.height.toFloat())

    /** The picture and what is mixed into it: covers, spotlights and highlights. */
    val ground = Sheet(size)

    /** The solid marks above it. */
    val top = Sheet(size)

    private class Lifted(val id: String, val solid: Boolean, val slot: Slot)

    private var lifted = emptyList<Lifted>()

    /** The marks drawn on their own, from the lowest to the highest. */
    val apart: List<String>
        get() = lifted.map { it.id }

    /**
     * [held] is under a finger and [chosen] has its handles out. While the hand is [busy] with
     * others, whatever was apart stays apart.
     */
    fun show(
        pieces: List<Piece>,
        held: String?,
        chosen: String?,
        busy: Boolean,
        faint: String?,
        alpha: Float,
    ) {
        val up = up(pieces, held, chosen, busy)
        val old = lifted
        lifted = up.map { piece ->
            val slot = old.find { it.id == piece.id }?.slot ?: Slot()
            slot.hold(piece, if (faint != null && piece.holds(faint)) alpha else 1f)
            Lifted(piece.id, piece.solid, slot)
        }
        for (gone in old) if (lifted.none { it.id == gone.id }) gone.slot.clear()
        val (solid, mixed) = pieces.filter { it !in up }.partition { it.solid }
        ground.show(mixed, faint, alpha)
        top.show(solid, faint, alpha)
    }

    // A mark is only taken out where it looks the same: nothing that stays may lie over it. In hand
    // a solid one rises above the rest. A cover can't, since a spotlight dims what is below it.
    private fun up(
        pieces: List<Piece>,
        held: String?,
        chosen: String?,
        busy: Boolean,
    ): List<Piece> {
        val up = ArrayDeque<Piece>()
        var inHand: Piece? = null
        for ((index, piece) in pieces.withIndex().reversed()) {
            val moving = held != null && piece.holds(held)
            val wanted =
                moving ||
                    chosen != null && piece.holds(chosen) ||
                    busy && lifted.any { it.id == piece.id }
            if (!wanted) continue
            val free =
                moving && piece.solid ||
                    pieces.listIterator(index + 1).asSequence().none {
                        it.solid == piece.solid &&
                            it !in up &&
                            it !== inHand &&
                            it.reach().overlaps(piece.reach())
                    }
            if (!free) continue
            if (moving) inHand = piece else up.addFirst(piece)
        }
        inHand?.let(up::addLast)
        return up
    }

    /** Whether a mark drawn on its own goes above the [solid] ones, or below them. */
    fun holds(solid: Boolean): Boolean = lifted.any { it.solid == solid }

    fun DrawScope.drawHeld(solid: Boolean) = drawIntoCanvas {
        for (mark in lifted) if (mark.solid == solid) it.nativeCanvas.drawRenderNode(mark.slot.node)
    }

    fun release() {
        ground.release()
        top.release()
        for (mark in lifted) mark.slot.clear()
        lifted = emptyList()
    }
}

private class Slot {
    val node = RenderNode("mark")
    var id: String? = null
    var made: Any? = null

    fun hold(piece: Piece, alpha: Float) {
        node.alpha = alpha
        if (made == piece.made && node.hasDisplayList()) return
        made = piece.made
        val reach = piece.reach()
        val left = floor(reach.left).toInt()
        val top = floor(reach.top).toInt()
        node.setPosition(left, top, ceil(reach.right).toInt(), ceil(reach.bottom).toInt())
        node.record(Size(node.width.toFloat(), node.height.toFloat())) {
            drawIntoCanvas { it.translate(-left.toFloat(), -top.toFloat()) }
            piece.run { draw() }
        }
    }

    fun clear() {
        id = null
        made = null
        node.discardDisplayList()
    }
}

private fun RenderNode.record(size: Size, block: DrawScope.() -> Unit) {
    val canvas = beginRecording()
    Canvas(canvas).drawScreenshot(size, block)
    endRecording()
}

class Sheet(private val picture: Size) {
    private val layer = RenderNode("sheet").apply { setUseCompositingLayer(true, null) }
    private val marks =
        RenderNode("marks").apply {
            clipToBounds = false
            setPosition(0, 0, picture.width.toInt(), picture.height.toInt())
        }
    private var made: Any? = null
    private var slots = emptyList<Slot>()

    internal fun show(pieces: List<Piece>, faint: String?, alpha: Float) {
        if (!seat(pieces)) reseat(pieces)
        var next = 0
        for (piece in pieces) {
            while (slots[next].id != piece.id) next++
            slots[next].hold(piece, if (faint != null && piece.holds(faint)) alpha else 1f)
        }
        if (!marks.hasDisplayList()) list()
    }

    // The list of marks is itself part of the sheet, and changing it paints the whole sheet again.
    // Empty places at its end take the next marks, so putting one down changes nothing else.
    private fun seat(pieces: List<Piece>): Boolean {
        val here = pieces.mapTo(HashSet()) { it.id }
        for (slot in slots) if (slot.id != null && slot.id !in here) slot.clear()
        var next = 0
        for (piece in pieces) {
            var empty = -1
            while (next < slots.size && slots[next].id == null) {
                if (empty < 0) empty = next
                next++
            }
            if (next < slots.size && slots[next].id == piece.id) {
                next++
                continue
            }
            if (empty < 0) return false
            slots[empty].id = piece.id
            next = empty + 1
        }
        return (next until slots.size).all { slots[it].id == null }
    }

    private fun reseat(pieces: List<Piece>) {
        val old = slots.filter { it.id != null }.associateBy { it.id }
        slots =
            pieces.map { piece -> old[piece.id] ?: Slot().apply { id = piece.id } } +
                List(SPARE) { Slot() }
        list()
    }

    private fun list() =
        marks.record(picture) {
            drawIntoCanvas { canvas ->
                for (slot in slots) canvas.nativeCanvas.drawRenderNode(slot.node)
            }
        }

    /** Draws [content] through the kept sheet. It is made again only when [of] changes. */
    fun DrawScope.drawSheet(of: Any, content: DrawScope.() -> Unit) {
        if (made != of || !layer.hasDisplayList()) {
            made = of
            layer.setPosition(0, 0, ceil(size.width).toInt(), ceil(size.height).toInt())
            layer.record(size, content)
        }
        drawIntoCanvas { it.nativeCanvas.drawRenderNode(layer) }
    }

    fun DrawScope.drawMarks() = drawIntoCanvas { it.nativeCanvas.drawRenderNode(marks) }

    internal fun release() {
        layer.discardDisplayList()
        marks.discardDisplayList()
        for (slot in slots) slot.clear()
        slots = emptyList()
        made = null
    }

    private companion object {
        const val SPARE = 12
    }
}
