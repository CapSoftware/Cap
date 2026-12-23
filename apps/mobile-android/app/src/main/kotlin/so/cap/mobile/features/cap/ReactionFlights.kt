package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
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
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.rememberCapHaptics

@Stable
internal class ReactionFlightState {
    class Flight(val id: Long, val emoji: String, val time: Double, val from: Offset)

    var timeline: Rect? by mutableStateOf(null)

    var strip: Rect? by mutableStateOf(null)

    val track: Rect?
        get() = strip ?: timeline

    var origin: Offset? = null

    var flights by mutableStateOf(emptyList<Flight>())
        private set

    private var count = 0L

    fun launch(emoji: String, time: Double?): Boolean {
        val from = origin ?: return false
        if (track?.isEmpty != false) return false
        flights = (flights + Flight(count++, emoji, time ?: 0.0, from)).takeLast(MAX_FLIGHTS)
        return true
    }

    fun land(id: Long) {
        flights = flights.filter { it.id != id }
    }

    private companion object {
        const val MAX_FLIGHTS = 8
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
        val at = it.boundsInRoot()
        model.flights.strip = at.takeUnless(Rect::isEmpty)?.copy(top = at.bottom - 1f)
    }
}

@Composable
internal fun ReactionFlights(model: CapDetailModel, player: CapPlayer?) {
    val state = model.flights
    val duration = player?.duration ?: return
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
                        val track = state.track ?: return@FlyingReaction null
                        val along = (flight.time / duration).coerceIn(0.0, 1.0).toFloat()
                        Offset(track.left + track.width * along, track.top) - corner
                    },
                    from = flight.from - corner,
                    onLanded = { state.land(flight.id) },
                )
            }
        }
    }
}

@Composable
private fun FlyingReaction(
    flight: ReactionFlightState.Flight,
    landing: () -> Offset?,
    from: Offset,
    onLanded: () -> Unit,
) {
    val density = LocalDensity.current
    val haptics = rememberCapHaptics()
    val travel = remember { Animatable(0f) }
    val squash = remember { Animatable(0f) }
    val leave = remember { Animatable(0f) }
    val still = rememberCoroutineScope().coroutineContext[MotionDurationScale]?.scaleFactor == 0f
    LaunchedEffect(flight.id) {
        if (still) {
            travel.snapTo(1f)
            delay(REST_MILLIS)
        } else {
            travel.animateTo(1f, tween(FLIGHT_MILLIS, easing = FastOutSlowInEasing))
            haptics.detent()
            squash.animateTo(0f, CapMotion.bouncy(), initialVelocity = LANDING_SPEED)
            delay(REST_MILLIS)
            leave.animateTo(1f, CapMotion.snappy())
        }
        onLanded()
    }
    val size = with(density) { FLIGHT_SIZE.toPx() }
    Text(
        flight.emoji,
        fontSize = with(density) { FLIGHT_SIZE.toSp() },
        modifier =
            Modifier.graphicsLayer {
                val to = landing()
                alpha = if (to == null) 0f else 1f - leave.value
                if (to == null) return@graphicsLayer
                val at = travel.value
                val lift = ARC.toPx() * 4 * at * (1 - at)
                val x = from.x + (to.x - from.x) * at
                val y = from.y + (to.y - from.y) * at - lift
                val rest = 1f - 0.35f * at
                val swell = 0.9f * 4 * at * (1 - at)
                val scale = (rest + swell) * (1f - 0.6f * leave.value)
                scaleX = scale * (1f + squash.value)
                scaleY = scale * (1f - squash.value)
                rotationZ = (1 - at) * at * if (to.x < from.x) -40f else 40f
                translationX = x - this.size.width / 2
                translationY = y - this.size.height / 2 - size * 0.4f * at
            },
    )
}

private val FLIGHT_SIZE = 26.dp
private val ARC = 56.dp
private const val FLIGHT_MILLIS = 460
private const val REST_MILLIS = 520L
private const val LANDING_SPEED = 7f
