package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.drawscope.ContentDrawScope
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.layer.CompositingStrategy
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.node.DrawModifierNode
import androidx.compose.ui.node.LayoutAwareModifierNode
import androidx.compose.ui.node.ModifierNodeElement
import androidx.compose.ui.node.requireGraphicsContext
import androidx.compose.ui.platform.InspectorInfo
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import so.cap.mobile.designsystem.CapMotion

/**
 * One page fades out while the next one fades in, in the same place. The rows of the page that is
 * left are gone by then, so their last pictures are kept until they have faded.
 */
@Stable
internal class PageTurn(private val left: GraphicsLayer, private val density: Density) {
    private val rows = LinkedHashSet<PageRowNode>()
    private var place: LayoutCoordinates? = null
    private var edge = 0f

    /** How far the page that is here has come in. */
    var arrival by mutableStateOf(Animatable(1f))
        private set

    /** The words of both pages are never at half strength together: the old ones go first. */
    fun presence(): Float = ((arrival.value - COMES_FROM) / (1f - COMES_FROM)).coerceIn(0f, 1f)

    fun add(row: PageRowNode) {
        rows += row
    }

    fun remove(row: PageRowNode) {
        rows -= row
    }

    /**
     * Everything above [edge] belongs to both pages. [foot] draws what lies over the rows and under
     * what floats there.
     */
    fun leave(edge: Float, direction: LayoutDirection, foot: DrawScope.() -> Unit) {
        val place = place?.takeIf { it.isAttached } ?: return
        this.edge = edge
        left.compositingStrategy = CompositingStrategy.Offscreen
        left.record(density, direction, place.size) {
            for (row in rows) if (!row.floats) row.drawIn(this, place)
            foot()
            for (row in rows) if (row.floats) row.drawIn(this, place)
        }
        arrival = Animatable(0f)
    }

    suspend fun arrive() {
        arrival.animateTo(1f, CapMotion.smooth())
        // A picture holds on to every row that is on it.
        left.record(density, LayoutDirection.Ltr, IntSize(1, 1)) {}
    }

    val ground: Modifier =
        Modifier.onPlaced { place = it }
            .drawWithContent {
                drawContent()
                val gone = arrival.value / GONE_BY
                if (gone >= 1f) return@drawWithContent
                left.alpha = 1f - gone
                clipRect(top = edge) { this@drawWithContent.drawLayer(left) }
            }

    private companion object {
        const val GONE_BY = 0.55f
        const val COMES_FROM = 0.25f
    }
}

@Composable
internal fun rememberPageTurn(): PageTurn {
    val left = rememberGraphicsLayer()
    val density = LocalDensity.current
    val turn = remember(left, density) { PageTurn(left, density) }
    val arrival = turn.arrival
    LaunchedEffect(arrival) { if (arrival.value < 1f) turn.arrive() }
    return turn
}

/** A part of a page, which comes and goes with it. */
internal fun Modifier.onPage(turn: PageTurn, floats: Boolean = false): Modifier =
    this then PageRowElement(turn, floats)

private data class PageRowElement(private val turn: PageTurn, private val floats: Boolean) :
    ModifierNodeElement<PageRowNode>() {
    override fun create() = PageRowNode(turn, floats)

    override fun update(node: PageRowNode) {
        node.move(turn)
        node.floats = floats
    }

    override fun InspectorInfo.inspectableProperties() {
        name = "onPage"
    }
}

internal class PageRowNode(private var turn: PageTurn, var floats: Boolean) :
    Modifier.Node(), DrawModifierNode, LayoutAwareModifierNode {
    private var picture: GraphicsLayer? = null
    private var placed: LayoutCoordinates? = null

    override fun onAttach() {
        picture = requireGraphicsContext().createGraphicsLayer()
        turn.add(this)
    }

    override fun onDetach() {
        turn.remove(this)
        picture?.let(requireGraphicsContext()::releaseGraphicsLayer)
        picture = null
        placed = null
    }

    fun move(turn: PageTurn) {
        this.turn.remove(this)
        this.turn = turn
        if (isAttached) turn.add(this)
    }

    override fun onPlaced(coordinates: LayoutCoordinates) {
        placed = coordinates
    }

    override fun ContentDrawScope.draw() {
        val picture = picture ?: return drawContent()
        picture.record { this@draw.drawContent() }
        picture.alpha = turn.presence()
        picture.translationY = (1f - turn.arrival.value) * RISE.toPx()
        drawLayer(picture)
    }

    fun drawIn(scope: DrawScope, page: LayoutCoordinates) {
        val picture = picture ?: return
        val at = placed?.takeIf { it.isAttached } ?: return
        val from = page.localPositionOf(at, Offset.Zero)
        with(scope) {
            drawContext.transform.translate(from.x, from.y)
            drawLayer(picture)
            drawContext.transform.translate(-from.x, -from.y)
        }
    }

    private companion object {
        val RISE = 10.dp
    }
}
