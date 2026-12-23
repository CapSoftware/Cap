package so.cap.mobile.features.auth

import androidx.compose.animation.core.withInfiniteAnimationFrameNanos
import androidx.compose.foundation.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColors
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.drawCapHand

/** A recording made on the dial, unrolled into the ruler and link other people watch it on. */
@Composable
internal fun SignInHero(modifier: Modifier = Modifier) {
    val still = rememberCoroutineScope().coroutineContext[MotionDurationScale]?.scaleFactor == 0f
    var seconds by rememberSaveable { mutableFloatStateOf(0f) }
    if (!still) {
        LaunchedEffect(Unit) {
            var last = withInfiniteAnimationFrameNanos { it }
            while (seconds < HeroScene.DURATION) {
                withInfiniteAnimationFrameNanos {
                    seconds += ((it - last) / 1e9f).coerceIn(0f, LONGEST_FRAME)
                    last = it
                }
            }
        }
    }
    HeroPicture({ if (still) HeroScene.Still else HeroScene.at(seconds) }, modifier)
}

@Composable
internal fun HeroPicture(scene: () -> HeroScene, modifier: Modifier = Modifier) {
    val colors = CapTheme.colors
    val density = LocalDensity.current.density
    val measurer = rememberTextMeasurer(cacheSize = 0)
    val link = stringResource(R.string.sign_in_sample_link)
    val reply = stringResource(R.string.sign_in_sample_reply)
    val author = stringResource(R.string.sign_in_sample_author)
    val words =
        remember(measurer, density, link, reply, author) {
            HeroWords(measurer, Density(density), link, reply, author)
        }
    val description = stringResource(R.string.sign_in_sample_description)
    val line = remember { Path() }
    Canvas(modifier.semantics { contentDescription = description }) {
        drawHero(scene(), words, colors, line)
    }
}

/** The picture's words are part of the drawing, so they keep their size next to the dial's. */
private class HeroWords(
    measurer: TextMeasurer,
    density: Density,
    link: String,
    reply: String,
    author: String,
) {
    private val measure = { text: String, style: TextStyle ->
        measurer.measure(text, style, softWrap = false, density = density)
    }
    val times =
        (0..HeroScene.LENGTH.toInt()).map {
            measure(CapFormat.timestamp(it.toDouble()), CapType.idleClock)
        }
    val link = measure(link, CapType.section)
    val reply = measure(reply, CapType.control)
    val author = measure(author, CapType.secondary)
}

private fun DrawScope.drawHero(scene: HeroScene, words: HeroWords, colors: CapColors, line: Path) {
    val side = size.minDimension
    val face = side * .48f
    val outside = face * .92f
    val curled = 1f - scene.straight
    val rulerY = center.y + side * .03f
    val arc = UnrollingArc(center.x, center.y, outside, rulerY)

    if (curled > 0f) drawFace(face, outside, curled, colors)

    for (second in 0..HeroScene.LENGTH.toInt()) {
        val major = second % 5 == 0
        arc.moveTo(second.toFloat(), scene.straight)
        val sunk = mix(1f - fadeBelow(arc.y - center.y + side / 2, side), 1f, scene.straight)
        drawTick(arc, face * if (major) .12f else .05f, major, sunk, colors)
    }

    if (scene.recorded > 0f) {
        line.rewind()
        for (step in 0..ARC_STEPS) {
            arc.moveTo(scene.recorded * step / ARC_STEPS, scene.straight)
            if (step == 0) line.moveTo(arc.x, arc.y) else line.lineTo(arc.x, arc.y)
        }
        drawPath(
            line,
            colors.link,
            style = Stroke(3.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
        )
    }

    drawReadout(scene, words, arc, rulerY, colors)
    drawLink(scene, words, colors)
    if (scene.reply > 0f && side >= ROOM_FOR_REPLY.toPx()) drawReply(scene, words, arc, colors)

    arc.moveTo(scene.hand, scene.straight)
    val inward = side * .0816f
    drawCapHand(
        tip = Offset(arc.x - sin(arc.angle) * inward, arc.y + cos(arc.angle) * inward),
        length = side * .1f,
        color = colors.playhead,
        headWidth = (side * .039f).toDp(),
        angle = arc.angle * 180f / PI.toFloat(),
    )
}

private fun DrawScope.drawFace(face: Float, outside: Float, curled: Float, colors: CapColors) {
    val alpha = (curled * 1.6f - .6f).coerceIn(0f, 1f)
    if (alpha == 0f) return
    drawCircle(
        Brush.radialGradient(
            0f to colors.canvas,
            .53f to colors.canvas,
            1f to colors.panel,
            center = center,
            radius = face,
        ),
        radius = face,
        alpha = alpha,
    )
    drawCircle(colors.hairline, face, alpha = alpha, style = Stroke(1.dp.toPx()))
    for (second in HeroScene.LENGTH.toInt() + 1 until 60) {
        val major = second % 5 == 0
        rotate(second * 6f) {
            drawLine(
                color = colors.onCanvasSecondary,
                start = Offset(center.x, center.y - outside),
                end = Offset(center.x, center.y - outside + face * if (major) .12f else .05f),
                strokeWidth = tickWidth(major),
                cap = StrokeCap.Round,
                alpha = alpha * tickAlpha(major),
            )
        }
    }
    val top = center.y - size.minDimension / 2
    drawRect(
        Brush.verticalGradient(
            .52f to colors.canvas.copy(alpha = 0f),
            .92f to colors.canvas.copy(alpha = .93f),
            1f to colors.canvas,
            startY = top,
            endY = top + size.minDimension,
        )
    )
}

private fun DrawScope.drawTick(
    arc: UnrollingArc,
    length: Float,
    major: Boolean,
    alpha: Float,
    colors: CapColors,
) {
    drawLine(
        color = colors.onCanvasSecondary,
        start = Offset(arc.x, arc.y),
        end = Offset(arc.x - sin(arc.angle) * length, arc.y + cos(arc.angle) * length),
        strokeWidth = tickWidth(major),
        cap = StrokeCap.Round,
        alpha = alpha * tickAlpha(major),
    )
}

private fun DrawScope.drawReadout(
    scene: HeroScene,
    words: HeroWords,
    arc: UnrollingArc,
    rulerY: Float,
    colors: CapColors,
) {
    val side = size.minDimension
    val time = words.times[scene.recorded.toInt()]
    val large = minOf(side * .76f / time.size.width, side * .4f / time.size.height, 1f)
    val small = 15.dp.toPx() / CapType.idleClock.fontSize.value / density
    val onDial = 1f - (scene.straight / TIME_LEAVES).coerceIn(0f, 1f)
    if (onDial > 0f) {
        drawWords(
            time,
            Offset(center.x, center.y - side * .04f),
            large * mix(.86f, 1f, onDial),
            colors.onCanvas,
            onDial,
        )
    }
    val onRuler = ((scene.straight - TIME_ARRIVES) / (1f - TIME_ARRIVES)).coerceIn(0f, 1f)
    if (onRuler > 0f) {
        drawWords(
            time,
            Offset(center.x + (arc.length - time.size.width * small) / 2, rulerY - side * .055f),
            small,
            colors.onCanvas,
            onRuler,
        )
    }
}

private fun DrawScope.drawLink(scene: HeroScene, words: HeroWords, colors: CapColors) {
    if (scene.link <= 0f) return
    val side = size.minDimension
    val large = minOf(1.1f, side * .84f / words.link.size.width)
    drawWords(
        words.link,
        Offset(
            center.x,
            mix(center.y + side * .185f, center.y - side * .17f, scene.straight),
        ),
        mix(large * .5f, large, scene.straight),
        colors.link,
        scene.link,
    )
}

private fun DrawScope.drawReply(
    scene: HeroScene,
    words: HeroWords,
    arc: UnrollingArc,
    colors: CapColors,
) {
    arc.moveTo(HeroScene.REPLY_AT, scene.straight)
    val top = arc.y + size.minDimension * .115f + (1f - scene.reply) * 6.dp.toPx()
    val alpha = scene.reply * scene.straight
    drawText(words.reply, colors.onCanvas, Offset(arc.x, top), alpha)
    drawText(
        words.author,
        colors.onCanvasSecondary,
        Offset(arc.x, top + words.reply.size.height),
        alpha,
    )
}

private fun DrawScope.drawWords(
    words: TextLayoutResult,
    middle: Offset,
    scale: Float,
    color: Color,
    alpha: Float,
) {
    val half = Size(words.size.width / 2f, words.size.height / 2f)
    scale(scale, middle) {
        drawText(words, color, Offset(middle.x - half.width, middle.y - half.height), alpha)
    }
}

private fun fadeBelow(y: Float, side: Float): Float =
    ((y / side - .52f) / .4f).coerceIn(0f, 1f) * .93f

private fun tickAlpha(major: Boolean) = if (major) .7f else .32f

private fun DrawScope.tickWidth(major: Boolean) = if (major) 1.6.dp.toPx() else 1.dp.toPx()

/** The clock is gone before the arc reaches it, and is back once the ruler is nearly flat. */
private const val TIME_LEAVES = 0.3f
private const val TIME_ARRIVES = 0.7f
private val ROOM_FOR_REPLY = 240.dp
private const val ARC_STEPS = 48
private const val LONGEST_FRAME = 0.05f
