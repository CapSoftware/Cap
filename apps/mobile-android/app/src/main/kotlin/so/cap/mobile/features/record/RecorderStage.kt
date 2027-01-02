package so.cap.mobile.features.record

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.ContentTransform
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.shadow.Shadow
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.text
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlin.math.min
import kotlin.math.roundToInt
import so.cap.kit.StartDelay
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.movingShadow

internal class DialWords(
    val label: String?,
    val caption: String,
    val strong: Boolean = false,
)

/** The start delay as something you can set. Null everywhere it can't be changed. */
internal class DelayControl(
    val seconds: Int,
    val minimum: Int,
    val name: String,
    val value: String,
    val clear: String,
    val onDelay: (Int) -> Unit,
)

internal fun Modifier.at(rect: () -> Rect?): Modifier = layout { measurable, constraints ->
    val place = rect()
    if (place == null || place.isEmpty) {
        layout(constraints.maxWidth, constraints.maxHeight) {}
    } else {
        val placeable =
            measurable.measure(
                Constraints.fixed(place.width.roundToInt(), place.height.roundToInt())
            )
        layout(constraints.maxWidth, constraints.maxHeight) {
            placeable.place(place.left.roundToInt(), place.top.roundToInt())
        }
    }
}

private class MovingShape(private val radius: () -> Float) : Shape {
    override fun createOutline(size: Size, layoutDirection: LayoutDirection, density: Density) =
        Outline.Rounded(
            androidx.compose.ui.geometry.RoundRect(
                Rect(Offset.Zero, size),
                androidx.compose.ui.geometry.CornerRadius(
                    radius().coerceIn(0f, size.minDimension / 2f)
                ),
            )
        )
}

@Composable
internal fun RecorderStage(
    motion: StageMotion,
    dial: DialState,
    clock: DialClock,
    words: DialWords,
    delay: DelayControl?,
    voice: RecorderVoice?,
    modifier: Modifier = Modifier,
    finder: (@Composable (Modifier) -> Unit)? = null,
    finderTools: (@Composable () -> Unit)? = null,
    picture: (@Composable (Modifier) -> Unit)? = null,
    notice: RecorderNotice? = null,
) {
    val colors = CapTheme.colors
    // Words this large need the whole stage; a circle would cut them off.
    val wordsOnly = notice != null && choicesAreStacked()
    FollowClock(dial, clock)
    Box(modifier.fillMaxSize().testTag("recorder-dial")) {
        if (!wordsOnly) Plate(motion, finder != null)
        if (finder != null) {
            Box(
                Modifier.at { motion.pose()?.frame }
                    .graphicsLayer {
                        val pose = motion.pose() ?: return@graphicsLayer
                        shape = MovingShape { pose.radius }
                        clip = true
                        alpha = 1f - pose.dial
                    }
            ) {
                // The camera keeps the size it records at and is only scaled, so its surface is
                // never rebuilt while the frame around it moves.
                finder(
                    Modifier.layout { measurable, constraints ->
                        val live = motion.live() ?: return@layout layout(0, 0) {}
                        val placeable =
                            measurable.measure(
                                Constraints.fixed(live.width.roundToInt(), live.height.roundToInt())
                            )
                        val width = constraints.maxWidth
                        val height = constraints.maxHeight
                        layout(width, height) {
                            placeable.placeWithLayer(
                                (width - placeable.width) / 2,
                                (height - placeable.height) / 2,
                            ) {
                                val scale =
                                    maxOf(
                                        width / placeable.width.toFloat(),
                                        height / placeable.height.toFloat(),
                                    )
                                scaleX = scale
                                scaleY = scale
                            }
                        }
                    }
                )
                Box(
                    Modifier.fillMaxSize()
                        .graphicsLayer { alpha = 1f - (motion.pose()?.docked ?: 1f) }
                        .background(Color.Black.copy(alpha = .42f))
                )
                Box(
                    Modifier.fillMaxSize()
                        .graphicsLayer { alpha = motion.pose()?.docked ?: 0f }
                        .background(TopShade)
                )
                finderTools?.invoke()
            }
        }
        MinuteDial(
            dial,
            voice,
            adjustable = delay != null && notice == null,
            minimumDelay = delay?.minimum ?: 0,
            onDelay = { delay?.onDelay?.invoke(it) },
            modifier =
                Modifier.at { motion.pose()?.let { if (it.dial > 0f) it.frame else null } }
                    .graphicsLayer { alpha = if (wordsOnly) 0f else motion.pose()?.dial ?: 0f },
        )
        if (picture != null) {
            picture(
                Modifier.at { motion.pose()?.picture }
                    .graphicsLayer {
                        val pose = motion.pose() ?: return@graphicsLayer
                        shape = MovingShape { pose.pictureRadius }
                        clip = true
                    }
            )
            // A dark recording has no edge of its own on a dark screen.
            if (CapTheme.isDark) {
                val edge = remember(motion) { MovingShape { motion.pose()?.pictureRadius ?: 0f } }
                Box(
                    Modifier.at { motion.pose()?.picture }
                        .border(CapTheme.hairline, colors.onCanvas.copy(alpha = .16f), edge)
                )
            }
        }
        val overPicture = finder != null || picture != null
        val ink = if (overPicture) Color.White else colors.onCanvas
        if (notice != null) {
            NoticeFace(
                notice,
                Modifier.at {
                    if (wordsOnly) motion.space?.area
                    else motion.pose()?.frame?.let { it.deflate(it.width * .13f) }
                },
            )
        } else {
            DialFace(
                motion,
                dial,
                clock,
                words,
                delay,
                ink,
                overPicture,
                labelled = picture != null,
            )
        }
    }
}

private val TopShade =
    Brush.verticalGradient(0f to Color.Black.copy(alpha = .46f), .24f to Color.Transparent)

private val PlateAmbient =
    Shadow(
        radius = 44.dp,
        color = Color(0xFF16233F),
        offset = DpOffset(0.dp, 18.dp),
        alpha = .13f,
    )

private val PlateContact =
    Shadow(
        radius = 3.dp,
        color = Color(0xFF16233F),
        offset = DpOffset(0.dp, 1.dp),
        alpha = .14f,
    )

@Composable
private fun Plate(motion: StageMotion, finder: Boolean) {
    val shape = remember(motion) { MovingShape { motion.pose()?.radius ?: 0f } }
    Box(Modifier.at { motion.pose()?.frame }.dialPlate(shape, plain = finder))
}

/** What the dial's ticks are printed on. */
@Composable
internal fun Modifier.dialPlate(shape: Shape, plain: Boolean = false): Modifier {
    val colors = CapTheme.colors
    val dark = CapTheme.isDark
    val face =
        when {
            plain -> Brush.verticalGradient(listOf(colors.panel, colors.panel))
            dark -> Brush.verticalGradient(listOf(Color(0xFF171D28), Color(0xFF10141C)))
            else -> Brush.verticalGradient(listOf(colors.canvas, colors.panel))
        }
    val raised =
        if (dark) this else movingShadow(shape, PlateAmbient).movingShadow(shape, PlateContact)
    return raised.background(face, shape)
}

@Composable
private fun DialFace(
    motion: StageMotion,
    dial: DialState,
    clock: DialClock,
    words: DialWords,
    delay: DelayControl?,
    ink: Color,
    overPicture: Boolean,
    labelled: Boolean,
) {
    val colors = CapTheme.colors
    val ticking by rememberDialSeconds(clock)
    val readout = recordingClock(dial.heldSeconds?.toLong() ?: ticking)
    Layout(
        modifier = Modifier.fillMaxSize(),
        content = {
            Text(
                words.label.orEmpty(),
                style = CapType.control,
                color = if (overPicture) ink else colors.onCanvasSecondary,
                textAlign = TextAlign.Center,
            )
            Readout(readout, ink, delay, clock, held = dial.heldSeconds != null)
            Text(
                words.caption,
                style = if (words.strong) CapType.control else CapType.bodyText,
                color =
                    when {
                        overPicture || words.strong -> ink
                        else -> colors.onCanvasSecondary
                    },
                textAlign = TextAlign.Center,
                modifier = Modifier.testTag("recorder-timer-caption"),
            )
            if (labelled) Box(Modifier.background(TimeLabel, CircleShape))
        },
    ) { children, constraints ->
        val pose = motion.pose()
        val seat = motion.space?.seat?.width
        if (pose == null || seat == null) {
            children.forEach { it.measure(constraints.copy(minWidth = 0, minHeight = 0)) }
            return@Layout layout(constraints.maxWidth, constraints.maxHeight) {}
        }
        val lineWidth =
            min(
                    constraints.maxWidth.toFloat(),
                    pose.frame.width * if (pose.dial > .5f) .66f else .9f,
                )
                .roundToInt()
                .coerceAtLeast(1)
        val line = Constraints(maxWidth = lineWidth)
        val label = children[0].measure(line)
        val number = children[1].measure(Constraints())
        val oneLine = children[2].maxIntrinsicWidth(Constraints.Infinity) <= lineWidth
        val caption = children[2].measure(line)
        // Fitted here rather than in composition, so the first frame already has the right size.
        val fit = minOf(1f, seat * .72f / number.width, seat * .36f / number.height)
        val scale = pose.numberScale * fit
        val room = if (oneLine || words.strong || seat > SMALL_DIAL.toPx()) 1f else 0f
        layout(constraints.maxWidth, constraints.maxHeight) {
            val half = number.height * scale / 2f
            // Centres the number by its digits, which sit high in their line, not by its line.
            val plate =
                children.getOrNull(3)?.let {
                    val pad = 8.dp.toPx()
                    it.measure(
                        Constraints.fixed(
                            (number.width * scale + pad * 2).roundToInt(),
                            (number.height * scale + pad).roundToInt(),
                        )
                    )
                }
            // A long time grows away from the picture's edge.
            val centre =
                if (plate == null) pose.number
                else
                    pose.number.copy(
                        x = maxOf(pose.number.x, pose.picture.left + 10.dp.toPx() + plate.width / 2)
                    )
            plate?.placeWithLayer(
                (centre.x - plate.width / 2f).roundToInt(),
                (centre.y - plate.height / 2f).roundToInt(),
            ) {
                alpha = pose.docked
            }
            number.placeWithLayer(
                (centre.x - number.width / 2f).roundToInt(),
                (centre.y - number.height / 2f).roundToInt(),
            ) {
                scaleX = scale
                scaleY = scale
            }
            label.placeWithLayer(
                (centre.x - label.width / 2f).roundToInt(),
                (centre.y - half - label.height * .55f).roundToInt(),
            ) {
                alpha = 1f - pose.docked
            }
            caption.placeWithLayer(
                (centre.x - caption.width / 2f).roundToInt(),
                (centre.y + half - 4.dp.toPx() * (1f - pose.docked)).roundToInt(),
            ) {
                alpha = pose.caption * room
            }
        }
    }
}

private val SMALL_DIAL = 300.dp
private val TimeLabel = Color.Black.copy(alpha = .62f)

private val NoRoll =
    ContentTransform(EnterTransition.None, ExitTransition.None, sizeTransform = null)

@Composable
private fun Readout(
    readout: String,
    ink: Color,
    delay: DelayControl?,
    clock: DialClock,
    held: Boolean,
) {
    val control =
        if (delay == null) Modifier
        else {
            val next = if (delay.seconds > delay.minimum) delay.minimum else StartDelay.STOPS[1]
            Modifier.clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) {
                delay.onDelay(next)
            }
        }
    Row(
        control.testTag("recorder-readout").clearAndSetSemantics {
            text = AnnotatedString(readout)
            if (delay != null) {
                contentDescription = delay.name
                stateDescription = delay.value
                val last = StartDelay.STOPS.last().toFloat()
                progressBarRangeInfo =
                    ProgressBarRangeInfo(
                        delay.seconds.toFloat(),
                        0f..last,
                        StartDelay.STOPS.size - 2,
                    )
                setProgress { wanted ->
                    val by = if (wanted > delay.seconds) 1 else -1
                    val stop = StartDelay.step(delay.seconds, by, delay.minimum)
                    if (stop == delay.seconds) false
                    else {
                        delay.onDelay(stop)
                        true
                    }
                }
                onClick(delay.clear) {
                    delay.onDelay(delay.minimum)
                    true
                }
            }
        },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val falling = clock is DialClock.Counting
        readout.forEachIndexed { index, char ->
            key(readout.length - index) {
                AnimatedContent(
                    char,
                    transitionSpec = {
                        // Under a finger the number is the finger's; it has no time to roll.
                        if (held) return@AnimatedContent NoRoll
                        val up = if (falling) -1 else 1
                        (slideInVertically(CapMotion.snappy()) { it / 4 * up } +
                            fadeIn(CapMotion.fade())) togetherWith
                            (slideOutVertically(CapMotion.snappy()) { -it / 4 * up } +
                                fadeOut(CapMotion.fade())) using
                            SizeTransform(clip = false)
                    },
                    label = "digit",
                ) {
                    Text(it.toString(), style = CapType.idleClock, color = ink, softWrap = false)
                }
            }
        }
    }
}

@Composable
private fun NoticeFace(notice: RecorderNotice, modifier: Modifier) {
    val colors = CapTheme.colors
    val shown by animateFloatAsState(1f, CapMotion.fade(), label = "notice")
    androidx.compose.foundation.layout.Column(
        modifier.graphicsLayer { alpha = shown }.testTag("recorder-permission"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement =
            androidx.compose.foundation.layout.Arrangement.spacedBy(
                8.dp,
                Alignment.CenterVertically,
            ),
    ) {
        Text(
            notice.title,
            style = CapType.panelHeading,
            color = colors.onCanvas,
            textAlign = TextAlign.Center,
            modifier = Modifier.semantics { heading() },
        )
        Text(
            notice.message,
            style = CapType.bodyText,
            color = colors.onCanvasSecondary,
            textAlign = TextAlign.Center,
        )
    }
}
