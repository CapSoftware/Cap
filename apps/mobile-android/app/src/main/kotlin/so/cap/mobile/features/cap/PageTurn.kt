package so.cap.mobile.features.cap

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection

/**
 * Two pages in one place. The one that was left keeps its last picture and fades out over the one
 * that comes in, from [edge] down: what is above it belongs to both.
 */
@Stable
internal class PageTurn(private var shown: GraphicsLayer, private var left: GraphicsLayer) {
    private var edge = 0f

    fun leave(edge: Float) {
        this.edge = edge
        shown = left.also { left = shown }
        shown.alpha = 1f
    }

    /** A picture keeps every row that was on it. */
    fun forget(density: Density) {
        left.record(density, LayoutDirection.Ltr, IntSize(1, 1)) {}
    }

    fun drawn(arrived: () -> Float): Modifier = Modifier.drawWithContent {
        val content = this
        shown.record { content.drawContent() }
        drawLayer(shown)
        val gone = arrived() / GONE_BY
        if (gone >= 1f) return@drawWithContent
        left.alpha = 1f - gone
        clipRect(top = edge) { this@drawWithContent.drawLayer(left) }
    }

    private companion object {
        const val GONE_BY = 0.7f
    }
}

@Composable
internal fun rememberPageTurn(): PageTurn {
    val first = rememberGraphicsLayer()
    val second = rememberGraphicsLayer()
    return remember(first, second) { PageTurn(first, second) }
}
