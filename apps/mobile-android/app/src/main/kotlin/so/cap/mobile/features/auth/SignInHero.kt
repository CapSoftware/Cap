package so.cap.mobile.features.auth

import androidx.compose.animation.core.withInfiniteAnimationFrameNanos
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.offset
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColors
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.drawCapHand
import so.cap.mobile.features.record.dialPlate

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
    Box(modifier.semantics { contentDescription = description }, Alignment.Center) {
        Box(
            Modifier.largestSquare(FACE)
                .fadesWithItsShadow { faceAlpha(scene()) }
                .dialPlate(CircleShape)
        )
        Canvas(Modifier.fillMaxSize()) { drawHero(scene(), words, colors, line) }
    }
}

private fun Modifier.largestSquare(part: Float) = layout { measurable, constraints ->
    val side = (minOf(constraints.maxWidth, constraints.maxHeight) * part).roundToInt()
    val square = measurable.measure(Constraints.fixed(side, side))
    layout(side, side) { square.place(0, 0) }
}

/** Fades as one picture. A layer only the size of the dial would cut its shadow off. */
private fun Modifier.fadesWithItsShadow(shown: () -> Float) = layout { measurable, constraints ->
    val room = SHADOW_ROOM.roundToPx()
    val picture = measurable.measure(constraints.offset(room * 2, room * 2))
    layout(picture.width - room * 2, picture.height - room * 2) {
        picture.placeWithLayer(-room, -room) {
            alpha = shown()
            compositingStrategy = CompositingStrategy.Offscreen
        }
    }
}
    .padding(SHADOW_ROOM)

private val SHADOW_ROOM = 80.dp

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
    val face = side * FACE / 2
    val outside = face * .93f
    val ruler =
        maxOf(outside * DIAL_SWEEP, minOf(size.width - HAND_ROOM.toPx(), LONGEST_RULER.toPx()))
    val rulerY = center.y + RULER_DROP.toPx()
    val arc = UnrollingArc(center.x, center.y, outside, rulerY, ruler)
    val drawn = mix(side, maxOf(side, RULER_SCALE.toPx()), scene.straight)

    drawRestOfDial(face, outside, faceAlpha(scene), colors)

    for (second in 0..HeroScene.LENGTH.toInt()) {
        val major = second % 5 == 0
        arc.moveTo(second.toFloat(), scene.straight)
        drawTick(arc, drawn * FACE / 2 * tickLength(major), major, colors)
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

    drawReadout(scene, words, ruler, rulerY, colors)
    drawLink(scene, words, ruler, rulerY, colors)
    if (scene.reply > 0f && side >= ROOM_FOR_REPLY.toPx()) drawReply(scene, words, arc, colors)

    arc.moveTo(scene.hand, scene.straight)
    val inward = drawn * .0816f
    drawCapHand(
        tip = Offset(arc.x - sin(arc.angle) * inward, arc.y + cos(arc.angle) * inward),
        length = drawn * .1f,
        color = colors.playhead,
        headWidth = (drawn * .039f).toDp(),
        angle = arc.angle * 180f / PI.toFloat(),
    )
}

/** The ticks no recording this short reaches. They leave with the dial. */
private fun DrawScope.drawRestOfDial(face: Float, outside: Float, alpha: Float, colors: CapColors) {
    if (alpha == 0f) return
    for (second in HeroScene.LENGTH.toInt() + 1 until 60) {
        val major = second % 5 == 0
        rotate(second * 6f) {
            drawLine(
                color = colors.onCanvasSecondary,
                start = Offset(center.x, center.y - outside),
                end = Offset(center.x, center.y - outside + face * tickLength(major)),
                strokeWidth = tickWidth(major),
                cap = StrokeCap.Round,
                alpha = alpha * tickAlpha(major),
            )
        }
    }
}

private fun DrawScope.drawTick(
    arc: UnrollingArc,
    length: Float,
    major: Boolean,
    colors: CapColors,
) {
    drawLine(
        color = colors.onCanvasSecondary,
        start = Offset(arc.x, arc.y),
        end = Offset(arc.x - sin(arc.angle) * length, arc.y + cos(arc.angle) * length),
        strokeWidth = tickWidth(major),
        cap = StrokeCap.Round,
        alpha = tickAlpha(major),
    )
}

private fun DrawScope.drawReadout(
    scene: HeroScene,
    words: HeroWords,
    ruler: Float,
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
            center,
            large * mix(.86f, 1f, onDial),
            colors.onCanvas,
            onDial,
        )
    }
    val onRuler = ((scene.straight - TIME_ARRIVES) / (1f - TIME_ARRIVES)).coerceIn(0f, 1f)
    if (onRuler > 0f) {
        drawWords(
            time,
            Offset(center.x + (ruler - time.size.width * small) / 2, rulerY - TIME_RISE.toPx()),
            small,
            colors.onCanvas,
            onRuler,
        )
    }
}

private fun DrawScope.drawLink(
    scene: HeroScene,
    words: HeroWords,
    ruler: Float,
    rulerY: Float,
    colors: CapColors,
) {
    if (scene.link <= 0f) return
    val side = size.minDimension
    val width = words.link.size.width
    val onDial = minOf(.6f, side * .6f / width)
    if (scene.straight == 0f && onDial * CapType.section.fontSize.value < READABLE) return
    drawWords(
        words.link,
        Offset(center.x, mix(center.y + side * .2f, rulerY - LINK_RISE.toPx(), scene.straight)),
        mix(onDial, minOf(LARGEST_LINK, ruler * .88f / width), scene.straight),
        colors.onCanvas,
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
    val top = arc.y + REPLY_DROP.toPx() + (1f - scene.reply) * 6.dp.toPx()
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

private fun faceAlpha(scene: HeroScene) = ((1f - scene.straight) * 1.6f - .6f).coerceIn(0f, 1f)

private fun tickLength(major: Boolean) = if (major) .082f else .042f

private fun tickAlpha(major: Boolean) = if (major) .7f else .32f

private fun DrawScope.tickWidth(major: Boolean) = if (major) 2.dp.toPx() else 1.25.dp.toPx()

/** How much of the picture's square the dial fills. */
private const val FACE = .96f

/** The clock is gone before the arc reaches it, and is back once the ruler is nearly flat. */
private const val TIME_LEAVES = 0.3f
private const val TIME_ARRIVES = 0.7f
private val ROOM_FOR_REPLY = 240.dp
private val LONGEST_RULER = 372.dp

/** The size of dial the ruler's ticks and hand are drawn for when the dial itself was smaller. */
private val RULER_SCALE = 360.dp

/** Half the hand's head at either end of the ruler. */
private val HAND_ROOM = 16.dp
private val RULER_DROP = 36.dp
private val TIME_RISE = 23.dp
private val LINK_RISE = 74.dp
private val REPLY_DROP = 44.dp
private const val LARGEST_LINK = 1.6f

/** In dp. A link too small to read on the dial isn't drawn there. */
private const val READABLE = 12f
private const val ARC_STEPS = 48
private const val LONGEST_FRAME = 0.05f
