package so.cap.mobile.features.auth

import android.graphics.Paint
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

private const val MARK_TICK = 15
private const val PETALS = 26
private val ice = Color(0xFFADC9FF)

@Composable
fun SignInHero(modifier: Modifier = Modifier) {
    val colors = CapTheme.colors
    val resources = LocalResources.current
    val bloom =
        remember(resources) {
            Paint(Paint.ANTI_ALIAS_FLAG).apply {
                typeface = resources.getFont(R.font.instrument_serif_regular)
                textSize = 96f
                letterSpacing = -0.04f
                color = android.graphics.Color.WHITE
            }
        }
    val petal = remember {
        Path().apply {
            moveTo(-26f, 2f)
            cubicTo(-25f, -34f, 13f, -226f, 109f, -288f)
            cubicTo(135f, -305f, 150f, -289f, 141f, -261f)
            cubicTo(107f, -133f, 18f, -24f, -26f, 2f)
            close()
        }
    }
    val blade = remember {
        Brush.linearGradient(
            0f to Color(0xFFEEF6FF),
            0.22f to ice,
            0.54f to Color(0xFF4785FF),
            0.82f to Color(0xFF114ED4),
            1f to Color(0xFF08296E),
            start = Offset(-26f, -140f),
            end = Offset(123f, -22f),
        )
    }
    val pointer = remember {
        Path().apply {
            moveTo(140f, 156f)
            lineTo(145.4f, 183f)
            lineTo(151f, 173f)
            lineTo(163.4f, 172f)
            close()
        }
    }
    val marker = remember {
        Path().apply {
            moveTo(-6f, 2f)
            quadraticTo(-6f, 0f, -4f, 0f)
            lineTo(4f, 0f)
            quadraticTo(6f, 0f, 6f, 2f)
            lineTo(6f, 10f)
            lineTo(0f, 15f)
            lineTo(-6f, 10f)
            close()
        }
    }
    val description = stringResource(R.string.sign_in_sample_description)
    Column(modifier) {
        Canvas(
            Modifier.fillMaxWidth()
                .aspectRatio(372f / 248f)
                .clip(RoundedCornerShape(20.dp))
                .semantics { contentDescription = description }
        ) {
            drawRect(colors.viewer)
            scale(size.width / 372f, pivot = Offset.Zero) {
                clipRect(0f, 0f, 372f, 206f) {
                    translate(12f, 111f) {
                        scale(350f / 720f, pivot = Offset.Zero) {
                            repeat(PETALS) { index ->
                                rotate(18f + index * (360f / PETALS), pivot = Offset.Zero) {
                                    drawPath(petal, blade)
                                    drawPath(petal, ice, style = Stroke(1f))
                                }
                            }
                        }
                        drawCircle(colors.viewer, radius = 6f, center = Offset.Zero)
                    }
                    drawContext.canvas.nativeCanvas.drawText("Bloom", 149f, 130f, bloom)
                    drawRect(ice, Offset(140f, 53f), Size(214f, 103f), style = Stroke(1.5f))
                    for (x in listOf(137f, 351f)) {
                        for (y in listOf(50f, 153f)) {
                            drawRect(Color.White, Offset(x, y), Size(6f, 6f))
                            drawRect(ice, Offset(x, y), Size(6f, 6f), style = Stroke(1f))
                        }
                    }
                    drawPath(pointer, Color(0xFF090D17))
                    drawPath(pointer, Color.White, style = Stroke(2.25f, join = StrokeJoin.Round))
                }
                repeat(40) { tick ->
                    val x = 5f + tick * 9f
                    val major = tick % 5 == 4
                    drawLine(
                        if (major) Color(0xFFA8BCDB) else Color(0xFF5B769F),
                        Offset(x, 219f),
                        Offset(x, if (major) 233f else 225.3f),
                        if (major) 1.6f else 1.25f,
                        cap = StrokeCap.Round,
                    )
                }
                translate(5f + MARK_TICK * 9f, 208f) {
                    drawLine(colors.playhead, Offset(0f, 5f), Offset(0f, 35f), 2f)
                    drawPath(marker, colors.playhead)
                }
            }
        }
        val caption = stringResource(R.string.sign_in_sample_comment)
        Box(
            Modifier.fillMaxWidth().heightIn(min = 64.dp).padding(vertical = 12.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                buildAnnotatedString {
                    withStyle(CapType.timeLink.copy(color = colors.link).toSpanStyle()) {
                        append(CapFormat.timestamp((MARK_TICK + 1) / 2.0))
                    }
                    append("  ")
                    append(caption)
                },
                color = colors.onCanvas,
                style = CapType.bodyText,
                textAlign = TextAlign.Center,
            )
        }
    }
}
