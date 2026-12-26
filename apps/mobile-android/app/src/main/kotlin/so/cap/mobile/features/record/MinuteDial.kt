package so.cap.mobile.features.record

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun MinuteDial(readout: String, seconds: Long, caption: String, warning: Boolean) {
    val colors = CapTheme.colors
    BoxWithConstraints(
        Modifier.fillMaxWidth().testTag("recorder-dial"),
        contentAlignment = Alignment.Center,
    ) {
        val fullDiameter = minOf(maxWidth, 382.dp)
        val diameter = minOf(fullDiameter, minHeight)
        val showFace = diameter >= maxOf(200.dp, fullDiameter * .8f)
        if (showFace) DialFace(diameter, seconds)
        val style = CapType.idleClock
        val measured = rememberTextMeasurer().measure(readout, style, softWrap = false)
        val availableWidth = if (showFace) diameter * .76f else maxWidth - 48.dp
        val scale =
            with(LocalDensity.current) {
                minOf(
                    1f,
                    availableWidth.toPx().coerceAtLeast(1f) / measured.size.width.coerceAtLeast(1),
                    diameter.toPx() * .4f / measured.size.height.coerceAtLeast(1),
                )
            }
        Column(
            Modifier.fillMaxWidth()
                .padding(horizontal = 24.dp, vertical = 12.dp)
                .testTag("recorder-timer-caption"),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(if (showFace) 8.dp else 4.dp),
        ) {
            Text(
                readout,
                style =
                    style.copy(
                        fontSize = style.fontSize * scale,
                        lineHeight = style.lineHeight * scale,
                    ),
                color = colors.onCanvas,
                softWrap = false,
            )
            if (!showFace) CompactScale(seconds)
            Text(
                caption,
                style = if (warning) CapType.control else CapType.bodyText,
                color = if (warning) colors.onCanvas else colors.onCanvasSecondary,
                textAlign = TextAlign.Center,
            )
        }
    }
}

@Composable
private fun CompactScale(seconds: Long) {
    val colors = CapTheme.colors
    Box(
        Modifier.fillMaxWidth().height(24.dp).testTag("recorder-compact-ruler"),
        contentAlignment = Alignment.Center,
    ) {
        Canvas(Modifier.matchParentSize()) {
            val step = size.width / 48f
            for (offset in -23..23) {
                val x = center.x + offset * step
                val length = if ((seconds + offset) % 5L == 0L) 8.dp.toPx() else 4.dp.toPx()
                drawLine(
                    colors.onCanvasSecondary.copy(alpha = (24 - kotlin.math.abs(offset)) / 32f),
                    Offset(x, center.y - length),
                    Offset(x, center.y + length),
                    strokeWidth = 1.dp.toPx(),
                )
            }
        }
        Icon(
            painterResource(R.drawable.ic_cap_time_marker),
            null,
            Modifier.size(10.dp, 24.dp),
            tint = colors.playhead,
        )
    }
}

@Composable
private fun DialFace(diameter: Dp, seconds: Long) {
    val colors = CapTheme.colors
    val sweep = (seconds % 60) * 6f
    val markerHeight = diameter * .1f
    Box(Modifier.size(diameter).testTag("recorder-minute-scale")) {
        Canvas(Modifier.matchParentSize()) {
            val radius = size.minDimension * .48f
            drawCircle(
                brush =
                    Brush.radialGradient(
                        0f to colors.canvas,
                        .53f to colors.canvas,
                        1f to colors.panel,
                        radius = radius,
                    ),
                radius = radius,
            )
            drawCircle(colors.hairline, radius, style = Stroke(1.dp.toPx()))
            val outside = radius * .92f
            repeat(60) { index ->
                val major = index % 5 == 0
                val length = radius * if (major) .12f else .05f
                rotate(index * 6f) {
                    drawLine(
                        color = colors.onCanvasSecondary.copy(alpha = if (major) .7f else .32f),
                        start = Offset(center.x, center.y - outside),
                        end = Offset(center.x, center.y - outside + length),
                        strokeWidth = if (major) 1.6.dp.toPx() else 1.dp.toPx(),
                        cap = StrokeCap.Round,
                    )
                }
            }
            drawRect(
                Brush.verticalGradient(
                    .52f to colors.canvas.copy(alpha = 0f),
                    .92f to colors.canvas.copy(alpha = .93f),
                    1f to colors.canvas,
                )
            )
            if (sweep > 0f) {
                drawArc(
                    color = colors.link,
                    startAngle = -90f,
                    sweepAngle = sweep,
                    useCenter = false,
                    topLeft = Offset(center.x - outside, center.y - outside),
                    size = Size(outside * 2, outside * 2),
                    style = Stroke(3.dp.toPx(), cap = StrokeCap.Round),
                )
            }
        }
        Box(Modifier.matchParentSize().rotate(sweep), contentAlignment = Alignment.TopCenter) {
            Icon(
                painterResource(R.drawable.ic_cap_time_marker),
                contentDescription = null,
                modifier =
                    Modifier.padding(top = diameter * .04f)
                        .size(markerHeight * (28f / 72f), markerHeight),
                tint = colors.playhead,
            )
        }
    }
}
