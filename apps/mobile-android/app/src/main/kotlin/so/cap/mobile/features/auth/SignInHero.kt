package so.cap.mobile.features.auth

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColorTokens

private const val DESIGN_WIDTH = 412f
private const val DESIGN_HEIGHT = 610f

@Composable
fun SignInHero(modifier: Modifier = Modifier) {
    BoxWithConstraints(modifier.clearAndSetSemantics {}) {
        val sx = maxWidth.value / DESIGN_WIDTH
        val sy = maxHeight.value / DESIGN_HEIGHT
        val background = MaterialTheme.colorScheme.background
        Canvas(Modifier.fillMaxSize()) {
            drawRect(
                Brush.verticalGradient(
                    colorStops =
                        arrayOf(
                            0f to CapColorTokens.SkyTop,
                            0.40f to CapColorTokens.Sky,
                            0.78f to CapColorTokens.SkyBottom,
                            1f to background,
                        )
                )
            )
            val stroke = 1.dp.toPx()
            val centre =
                Offset(size.width * (206f / DESIGN_WIDTH), size.height * (236f / DESIGN_HEIGHT))
            val ringScale = size.width / (DESIGN_WIDTH * density)
            drawCircle(
                Color.White.copy(alpha = 0.60f),
                92f * density * ringScale,
                centre,
                style = Stroke(stroke),
            )
            drawCircle(
                Color.White.copy(alpha = 0.45f),
                150f * density * ringScale,
                centre,
                style = Stroke(stroke),
            )
            drawCircle(
                Color.White.copy(alpha = 0.32f),
                232f * density * ringScale,
                centre,
                style = Stroke(stroke),
            )
            drawCircle(
                Color.White.copy(alpha = 0.22f),
                340f * density * ringScale,
                centre,
                style = Stroke(stroke),
            )
        }

        Cloud(
            left = maxWidth * (26f / DESIGN_WIDTH),
            top = maxHeight * (84f / DESIGN_HEIGHT),
            width = maxWidth * (150f / DESIGN_WIDTH),
            height = maxHeight * (56f / DESIGN_HEIGHT),
            blur = 8.dp * sx,
        ) {
            CloudPart(0f, 22f, 150f, 34f, sx, sy, Color.White, pill = true)
            CloudPart(34f, 0f, 62f, 56f, sx, sy, Color.White)
        }
        Cloud(
            left = maxWidth * (248f / DESIGN_WIDTH),
            top = maxHeight * (268f / DESIGN_HEIGHT),
            width = maxWidth * (250f / DESIGN_WIDTH),
            height = maxHeight * (124f / DESIGN_HEIGHT),
            blur = 9.dp * sx,
        ) {
            CloudPart(10f, 70f, 230f, 54f, sx, sy, Color(0xFFE6F4FF), pill = true)
            CloudPart(20f, 44f, 84f, 80f, sx, sy, Color.White)
            CloudPart(78f, 0f, 120f, 120f, sx, sy, Color.White)
        }
        Cloud(
            left = maxWidth * (-104f / DESIGN_WIDTH),
            top = maxHeight * (338f / DESIGN_HEIGHT),
            width = maxWidth * (380f / DESIGN_WIDTH),
            height = maxHeight * (190f / DESIGN_HEIGHT),
            blur = 10.dp * sx,
        ) {
            CloudPart(20f, 104f, 340f, 86f, sx, sy, Color(0xFFE6F4FF), pill = true)
            CloudPart(44f, 62f, 130f, 128f, sx, sy, Color.White)
            CloudPart(132f, 8f, 172f, 172f, sx, sy, Color.White)
            CloudPart(252f, 74f, 108f, 108f, sx, sy, Color.White)
        }
        Cloud(
            left = maxWidth * (-60f / DESIGN_WIDTH),
            top = maxHeight * (486f / DESIGN_HEIGHT),
            width = maxWidth * (532f / DESIGN_WIDTH),
            height = maxHeight * (170f / DESIGN_HEIGHT),
            blur = 14.dp * sx,
        ) {
            CloudPart(
                0f,
                60f,
                532f,
                110f,
                sx,
                sy,
                MaterialTheme.colorScheme.background,
                rectangle = true,
            )
            CloudPart(10f, 24f, 150f, 130f, sx, sy, Color.White)
            CloudPart(120f, 40f, 170f, 130f, sx, sy, Color.White)
            CloudPart(250f, 10f, 160f, 150f, sx, sy, Color.White)
            CloudPart(380f, 36f, 140f, 130f, sx, sy, Color.White)
        }

        Image(
            painter = painterResource(R.drawable.cap_logo_large),
            contentDescription = null,
            modifier =
                Modifier.offset(
                        x = maxWidth * (158f / DESIGN_WIDTH),
                        y = maxHeight * (188f / DESIGN_HEIGHT),
                    )
                    .size(96.dp * sx),
        )
    }
}

@Composable
private fun Cloud(
    left: Dp,
    top: Dp,
    width: Dp,
    height: Dp,
    blur: Dp,
    content: @Composable () -> Unit,
) {
    Box(Modifier.offset(left, top).size(width, height).blur(blur)) { content() }
}

@Composable
private fun CloudPart(
    x: Float,
    y: Float,
    width: Float,
    height: Float,
    sx: Float,
    sy: Float,
    color: Color,
    pill: Boolean = false,
    rectangle: Boolean = false,
) {
    val shape: Shape =
        when {
            rectangle -> RoundedCornerShape(0.dp)
            pill -> RoundedCornerShape(percent = 50)
            else -> CircleShape
        }
    Box(
        Modifier.offset(x.dp * sx, y.dp * sy)
            .size(width.dp * sx, height.dp * sy)
            .background(color, shape)
    )
}
