package so.cap.mobile.features.home

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.lazy.grid.LazyGridItemInfo
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.GraphicsLayerScope
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import so.cap.mobile.app.LibraryLayout
import so.cap.mobile.designsystem.CapMotion

@Stable
internal class LibraryMorph(private val grid: LazyGridState) {
    var layout by mutableStateOf(LibraryLayout.GRID)
    var listPictureWidth = 0f
    var margin = 0f
    private var isRunning by mutableStateOf(false)
    private val progress = Animatable(1f)
    private var from = emptyMap<Any, Rect>()

    val isAtRest: Boolean
        get() = !isRunning

    fun pictureOf(item: LazyGridItemInfo): Rect {
        val width =
            if (layout == LibraryLayout.LIST) listPictureWidth else item.size.width.toFloat()
        val top = grid.layoutInfo.beforeContentPadding + item.offset.y.toFloat()
        val inset = if (layout == LibraryLayout.LIST) (item.size.height - width / RATIO) / 2 else 0f
        return Rect(Offset(margin + item.offset.x, top + inset), Size(width, width / RATIO))
    }

    private fun shown(item: LazyGridItemInfo): Rect {
        val now = pictureOf(item)
        return from[item.key]?.let { lerp(it, now, progress.value) } ?: now
    }

    suspend fun fly(change: () -> Unit) {
        from =
            grid.layoutInfo.visibleItemsInfo
                .filter { (it.key as? String)?.startsWith("cap:") == true }
                .associate { it.key to shown(it) }
        isRunning = true
        try {
            progress.snapTo(0f)
            change()
            progress.animateTo(1f, CapMotion.smooth())
        } finally {
            if (progress.value == 1f) {
                isRunning = false
                from = emptyMap()
            }
        }
    }

    fun picture(scope: GraphicsLayerScope, key: String) {
        if (!isRunning) return
        val was = from[key]
        val item = grid.layoutInfo.visibleItemsInfo.firstOrNull { it.key == key }
        if (was == null || item == null) {
            scope.alpha = progress.value.coerceIn(0f, 1f)
            return
        }
        val now = pictureOf(item)
        val shown = lerp(was, now, progress.value)
        scope.transformOrigin = TransformOrigin(0f, 0f)
        scope.scaleX = shown.width / now.width
        scope.scaleY = scope.scaleX
        scope.translationX = shown.left - now.left
        scope.translationY = shown.top - now.top
    }

    fun caption(scope: GraphicsLayerScope) {
        if (isRunning)
            scope.alpha = ((progress.value - NAMES_FROM) / (1f - NAMES_FROM)).coerceIn(0f, 1f)
    }

    private companion object {
        const val RATIO = 16f / 9f
    }
}

internal fun Modifier.fliesWith(morph: LibraryMorph, key: String): Modifier = graphicsLayer {
    morph.picture(this, key)
}

internal fun Modifier.fadesWith(morph: LibraryMorph): Modifier = graphicsLayer {
    morph.caption(this)
}

// A picture that shrinks into a row is wider than its place until here, and would cover the name.
private const val NAMES_FROM = 0.92f
