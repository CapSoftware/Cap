package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutLinearInEasing
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.launch
import so.cap.kit.CapComment
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.rememberCapHaptics

@Stable
internal class ReactionFlightState {
    class Flight(
        val id: Long,
        val emoji: String,
        val time: Double,
        val from: Offset,
        comment: String,
    ) {
        var comment by mutableStateOf(comment)
        var hasLanded by mutableStateOf(false)
    }

    var timeline: Rect? by mutableStateOf(null)

    var strip: Rect? by mutableStateOf(null)

    var origin: Offset? = null

    var flights by mutableStateOf(emptyList<Flight>())
        private set

    private var count = 0L

    private val sent = LinkedHashMap<String, TimeMark>()

    /** Playback reaches a new reaction right after it is sent, and it has only just been seen. */
    fun justSent(): Set<String> {
        sent.values.removeAll { it.elapsedNow() > SEEN_FOR }
        return sent.keys
    }

    val flying: Set<String> by derivedStateOf {
        flights.filterNot { it.hasLanded }.mapTo(HashSet()) { it.comment }
    }

    fun launch(emoji: String, comment: CapComment): Boolean {
        val from = origin ?: return false
        if ((strip ?: timeline)?.isEmpty != false) return false
        val flight = Flight(count++, emoji, comment.timestamp ?: 0.0, from, comment.id)
        flights = (flights + flight).takeLast(MAX_FLIGHTS)
        sent[comment.id] = TimeSource.Monotonic.markNow()
        return true
    }

    fun rename(from: String, to: String) {
        flights.firstOrNull { it.comment == from }?.comment = to
        sent.remove(from)?.let { sent[to] = it }
    }

    /**
     * Where a reaction at [along] of the video goes: into its bar, or the strip's progress. It
     * comes down in full view first, [clear] above that and beside the hand.
     */
    fun landing(along: Float, bar: Float, clear: Float): Landing? {
        strip?.let {
            val mark = Offset(it.left + it.width * along, it.bottom)
            val x = mark.x.coerceIn(it.left + clear, maxOf(it.left + clear, it.right - clear))
            return Landing(mark, Offset(x, mark.y - clear))
        }
        return timeline?.let {
            val x = it.left + it.width * along
            val y = it.top + it.height * TRACK_LINE - bar / 2
            val side = if (x + clear * 2 > it.right) -1f else 1f
            Landing(Offset(x, y), Offset(x + clear * 1.4f * side, y - clear))
        }
    }

    class Landing(val mark: Offset, val rest: Offset)

    fun finish(id: Long) {
        flights = flights.filter { it.id != id }
    }

    private companion object {
        const val MAX_FLIGHTS = 8
        val SEEN_FOR = 3.seconds
    }
}

internal fun Modifier.reactionLanding(model: CapDetailModel): Modifier = onGloballyPositioned {
    model.flights.timeline = it.boundsInRoot()
}

/**
 * The strip's progress runs along its lower edge, and stands in for the timeline while it shows.
 */
@Composable
internal fun Modifier.reactionLandingOnStrip(model: CapDetailModel): Modifier {
    DisposableEffect(model) { onDispose { model.flights.strip = null } }
    return onGloballyPositioned {
        model.flights.strip = it.boundsInRoot().takeUnless(Rect::isEmpty)
    }
}

@Composable
internal fun ReactionFlights(model: CapDetailModel, player: CapPlayer?) {
    val state = model.flights
    val duration = player?.duration ?: return
    val bar = with(LocalDensity.current) { REACTION_BAR.toPx() }
    val clear = with(LocalDensity.current) { CLEAR.toPx() }
    var corner by remember { mutableStateOf(Offset.Zero) }
    Box(
        Modifier.fillMaxSize()
            .onGloballyPositioned { corner = it.positionInRoot() }
            .clearAndSetSemantics {},
        contentAlignment = Alignment.TopStart,
    ) {
        for (flight in state.flights) {
            key(flight.id) {
                FlyingReaction(
                    flight,
                    landing = {
                        val along = (flight.time / duration).coerceIn(0.0, 1.0).toFloat()
                        state.landing(along, bar, clear)
                    },
                    from = flight.from,
                    corner = { corner },
                    onFinished = { state.finish(flight.id) },
                )
            }
        }
    }
}

@Composable
private fun FlyingReaction(
    flight: ReactionFlightState.Flight,
    landing: () -> ReactionFlightState.Landing?,
    from: Offset,
    corner: () -> Offset,
    onFinished: () -> Unit,
) {
    val density = LocalDensity.current
    val haptics = rememberCapHaptics()
    val travel = remember { Animatable(0f) }
    val squash = remember { Animatable(0f) }
    val leave = remember { Animatable(0f) }
    val still = rememberCoroutineScope().coroutineContext[MotionDurationScale]?.scaleFactor == 0f
    LaunchedEffect(flight.id) {
        if (!still) {
            travel.animateTo(1f, tween(FLIGHT_MILLIS, easing = FastOutSlowInEasing))
            flight.hasLanded = true
            haptics.detent()
            launch { squash.animateTo(0f, CapMotion.bouncy(), initialVelocity = LANDING_SPEED) }
            leave.animateTo(1f, tween(SINK_MILLIS, easing = FastOutLinearInEasing))
        }
        onFinished()
    }
    Text(
        flight.emoji,
        fontSize = with(density) { FLIGHT_SIZE.toSp() },
        modifier =
            Modifier.graphicsLayer {
                val to = landing()
                alpha = if (to == null) 0f else ((1f - leave.value) / GONE_BY).coerceAtMost(1f)
                if (to == null) return@graphicsLayer
                val at = travel.value
                val lift = Offset(0f, ARC.toPx() * 4 * at * (1 - at))
                val flown = lerp(from, to.rest, at) - lift
                val place = lerp(flown, to.mark, leave.value) - corner()
                val swell = 0.9f * 4 * at * (1 - at)
                val rest = 1f - (1f - LANDED_SIZE) * at + swell
                val scale = rest * (1f - 0.8f * leave.value)
                scaleX = scale * (1f + squash.value)
                scaleY = scale * (1f - squash.value)
                rotationZ = (1 - at) * at * if (to.rest.x < from.x) -40f else 40f
                translationX = place.x - this.size.width / 2
                translationY = place.y - this.size.height / 2
            },
    )
}

private val FLIGHT_SIZE = 26.dp
private val ARC = 56.dp
private const val FLIGHT_MILLIS = 460
private const val SINK_MILLIS = 150
private const val LANDED_SIZE = 0.65f
private const val GONE_BY = 0.5f

/** Half of a landed reaction, and a little air. */
private val CLEAR = 12.dp
private const val LANDING_SPEED = 7f
