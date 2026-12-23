package so.cap.mobile.features.screenshot

import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.kit.BoxHandle
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

/**
 * The top and bottom of a crop that runs off the stage. A tap goes there, and a drag brings the
 * edge here.
 */
@Composable
fun BoxScope.CropReach(model: ScreenshotEditorModel, viewport: ScreenshotViewport) {
    Reach(model, viewport, BoxHandle(0, -1), CapIcons.ChevronUp, R.string.screenshot_crop_top_edge)
    Reach(
        model,
        viewport,
        BoxHandle(0, 1),
        CapIcons.ChevronDown,
        R.string.screenshot_crop_bottom_edge,
    )
}

@Composable
private fun BoxScope.Reach(
    model: ScreenshotEditorModel,
    viewport: ScreenshotViewport,
    edge: BoxHandle,
    icon: Int,
    @StringRes label: Int,
) {
    val upwards = edge.y < 0
    var held by remember { mutableStateOf(false) }
    val away by remember {
        derivedStateOf {
            val area = model.project.visible
            if (upwards) viewport.toStage(0.0, area.y).y < 0f
            else viewport.toStage(0.0, area.bottom).y > viewport.stage.height
        }
    }
    val scope = rememberCoroutineScope()
    AnimatedVisibility(
        away && !model.busy || held,
        Modifier.align(if (upwards) Alignment.TopCenter else Alignment.BottomCenter),
        enter = fadeIn(CapMotion.fade()),
        exit = fadeOut(CapMotion.fade()),
    ) {
        val stage = CapTheme.colors.viewer
        val shown by animateFloatAsState(if (held) 0f else 1f, CapMotion.fade(), label = "edge")
        Box(
            Modifier.graphicsLayer { alpha = shown }
                .fillMaxWidth()
                .height(REACH)
                .background(
                    Brush.verticalGradient(
                        (if (upwards) 1f else 0f) to stage.copy(alpha = 0f),
                        0.5f to stage,
                        (if (upwards) 0f else 1f) to stage,
                    )
                ),
            if (upwards) Alignment.TopCenter else Alignment.BottomCenter,
        ) {
            var place by remember { mutableStateOf<LayoutCoordinates?>(null) }
            Row(
                Modifier.onPlaced { place = it }
                    .testTag(if (upwards) "screenshot-crop-top" else "screenshot-crop-bottom")
                    .clickable(role = Role.Button) {
                        scope.launch {
                            viewport.reach(
                                model.project.visible.let { if (upwards) it.y else it.bottom }
                            )
                        }
                    }
                    .pointerInput(edge) {
                        fun point(at: Offset) =
                            viewport.toPicture(
                                at +
                                    (place?.positionInParent() ?: Offset.Zero) +
                                    Offset(
                                        0f,
                                        if (upwards) 0f else viewport.stage.height - REACH.toPx(),
                                    )
                            )
                        detectVerticalDragGestures(
                            onDragStart = {
                                held = true
                                model.pull(edge, point(it))
                            },
                            onDragEnd = {
                                held = false
                                model.release()
                            },
                            onDragCancel = {
                                held = false
                                model.cancel()
                            },
                        ) { change, _ ->
                            change.consume()
                            model.drag(point(change.position), 0.0)
                        }
                    }
                    .padding(horizontal = 16.dp, vertical = 14.dp),
                Arrangement.spacedBy(4.dp),
                Alignment.CenterVertically,
            ) {
                Text(stringResource(label), color = Color.White, style = CapType.control)
                Icon(painterResource(icon), null, Modifier.size(20.dp), tint = Color.White)
            }
        }
    }
}

private val REACH = 88.dp
