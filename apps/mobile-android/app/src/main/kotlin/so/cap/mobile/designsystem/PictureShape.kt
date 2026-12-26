package so.cap.mobile.designsystem

import androidx.compose.foundation.border
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.unit.Dp

/**
 * Cuts a picture to [shape] with a hairline just inside it. Many recordings are a white page, which
 * has no edge of its own on a white one.
 */
@Composable
fun Modifier.pictureShape(shape: Shape): Modifier =
    clip(shape)
        .border(
            Dp.Hairline,
            if (CapTheme.isDark) Color.White.copy(alpha = 0.16f)
            else CapTheme.colors.onCanvas.copy(alpha = 0.2f),
            shape,
        )
