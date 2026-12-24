package so.cap.mobile.services.capture

import android.content.Context
import android.view.WindowManager
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.core.graphics.Insets
import kotlinx.coroutines.CompletableDeferred
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.screenshot.STAGE_MARGIN
import so.cap.mobile.features.screenshot.resting
import so.cap.mobile.features.screenshot.stageBehind

/**
 * The [picture] on its way from the card, where it is at [spot], to the place it has in the editor,
 * with the editor's own dark coming up behind it. It covers whatever starts underneath, so the
 * editor is there with the same picture in the same place once this has gone.
 */
internal class PictureFlight(
    context: Context,
    private val picture: ImageBitmap,
    private val spot: Rect,
) {
    private val flown = Animatable(0f)
    private val gone = Animatable(0f)
    private val place = editorPlace(context, picture)
    private val overlay =
        ComposeOverlay(context, TITLE) {
                CapMediaTheme {
                    val ground = CapTheme.colors.viewer
                    Box(Modifier.fillMaxSize().graphicsLayer { alpha = 1f - gone.value }) {
                        Canvas(Modifier.fillMaxSize()) {
                            drawRect(ground, alpha = (flown.value * 1.6f).coerceIn(0f, 1f))
                        }
                        MovingPicture(picture, place, { spot }, { 1f - flown.value })
                    }
                }
            }
            .apply {
                params.width = WindowManager.LayoutParams.MATCH_PARENT
                params.height = WindowManager.LayoutParams.MATCH_PARENT
            }

    /** Returns once the picture is there to be seen, still where the card has it. */
    suspend fun open(): Boolean {
        if (!overlay.open()) return false
        val drawn = CompletableDeferred<Unit>()
        overlay.root.afterDrawn { drawn.complete(Unit) }
        drawn.await()
        return true
    }

    /** [onNear] runs when what is left of the way is too little to notice a held up frame. */
    suspend fun fly(onNear: () -> Unit) {
        var near = false
        flown.animateTo(1f, CapMotion.smooth(0.002f)) {
            if (!near && value > NEAR) {
                near = true
                onNear()
            }
        }
    }

    suspend fun land() {
        gone.animateTo(1f, CapMotion.fade())
        close()
    }

    fun close() = overlay.close()

    private companion object {
        const val TITLE = "Cap capture opening"
        const val NEAR = 0.97f
    }
}

private fun editorPlace(context: Context, picture: ImageBitmap): Rect {
    val density = context.resources.displayMetrics.density
    val screen = CapturedScreen.of(context, statusBar = 0)
    val area = screen.area
    val whole = Size(screen.size.width.toFloat(), screen.size.height.toFloat())
    val stage =
        stageBehind(
            whole,
            Insets.of(
                area.left,
                area.top,
                screen.size.width - area.right,
                screen.size.height - area.bottom,
            ),
            density,
        )
    val size = Size(picture.width.toFloat(), picture.height.toFloat())
    val view =
        resting(Rect(0f, 0f, size.width, size.height), stage.size, STAGE_MARGIN.value * density)
    return Rect(
        stage.left + view.x,
        stage.top + view.y,
        stage.left + view.x + size.width * view.scale,
        stage.top + view.y + size.height * view.scale,
    )
}
