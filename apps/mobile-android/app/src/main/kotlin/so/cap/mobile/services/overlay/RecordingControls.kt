package so.cap.mobile.services.overlay

import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Outline
import android.graphics.Paint
import android.graphics.PointF
import android.graphics.Rect
import android.graphics.RectF
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.ViewOutlineProvider
import android.view.WindowManager
import android.view.accessibility.AccessibilityManager
import android.widget.FrameLayout
import android.widget.TextView
import androidx.core.view.isGone
import androidx.core.view.isVisible
import kotlin.math.roundToInt
import kotlinx.coroutines.CompletableDeferred
import so.cap.kit.DockLayout
import so.cap.kit.DockSpot
import so.cap.kit.InkChoice
import so.cap.kit.InkColour
import so.cap.kit.InkTool
import so.cap.kit.OverlayArea
import so.cap.kit.OverlayBounds
import so.cap.kit.OverlaySide
import so.cap.kit.SpringSpec
import so.cap.kit.SpringValue
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.record.recordingClock
import so.cap.mobile.services.LiveRecording
import so.cap.mobile.services.RecordingStage

internal class RecordingControls(
    private val context: Context,
    windows: WindowManager,
    private val style: OverlayStyle,
    private val live: LiveRecording,
    private val actions: Actions,
    private val foldMillis: () -> Long?,
) {
    interface Actions {
        fun togglePause()

        fun stop()

        fun draw(on: Boolean)

        fun toggleCamera()

        fun toggleMicrophone()

        fun choose(choice: InkChoice)

        fun undoInk()

        fun clearInk()

        fun beat()

        /** Where the controls are on the display, and whether the card with Stop is open. */
        fun shown(controls: OverlayBounds?, open: Boolean)

        fun lifted()

        fun pull(x: Float, y: Float, reach: Float): PointF?

        fun landed(spot: DockSpot)

        /** What the controls take up has changed, and what floats beside them may have to move. */
        fun reshaped()

        fun putAway()
    }

    private enum class State {
        SLIVER,
        COUNT,
        DIAL,
        CARD,
        DOCK,
        PALETTE,
        NOTICE,
    }

    private val main = Handler(Looper.getMainLooper())
    private val accessibility = context.getSystemService(AccessibilityManager::class.java)
    private val painter = DialPainter(style)
    private val base = Panel()
    private val sheet = Panel()
    private val sheetWindow = OverlayWindow(windows, sheet.root, SHEET_TITLE)
    private val dialWindow = OverlayWindow(windows, base.root, TITLE)
    private val face = Face()
    private val card = Group(sheet)
    private val dock = Group(base)
    private val palette = Group(sheet)
    private val notice = Group(sheet)
    private val groups = listOf(card, dock, palette, notice)
    private val half = style.dp(DialPainter.RADIUS)
    private val dial = style.dp(DialPainter.RADIUS.toInt() * 2)
    private val pad = style.dp(SHADOW_ROOM)
    private val centreX = SpringValue(0.0, SpringSpec.THROWN)
    private val centreY = SpringValue(0.0, SpringSpec.THROWN)
    private val left = SpringValue(-half.toDouble(), SpringSpec.SNAPPY)
    private val top = SpringValue(-half.toDouble(), SpringSpec.SNAPPY)
    private val right = SpringValue(half.toDouble(), SpringSpec.SNAPPY)
    private val bottom = SpringValue(half.toDouble(), SpringSpec.SNAPPY)
    private val radius = SpringValue(half.toDouble(), SpringSpec.SNAPPY)
    private val thin = SpringValue(0.0, SpringSpec.SNAPPY, FINE)
    private val shown = SpringValue(0.0, SpringSpec.STILL, FINE)

    // Nothing is recorded while it counts down, so the dial has no time to show.
    private val clock = SpringValue(0.0, SpringSpec.STILL, FINE)
    private val extents = listOf(left, top, right, bottom, radius, thin)
    private val springs = extents + listOf(centreX, centreY, shown, clock)
    private val loop = FrameLoop(::step)
    private val fold = Runnable { foldAway() }
    private val pulse = Runnable { beat() }

    /** Gone while a screen with the same controls is in front, unless it [takeOver]s from it. */
    var away = false
        set(value) {
            val before = absent
            field = value
            if (absent == before) return
            if (absent) leave() else come()
        }

    private var state = State.DIAL
    private var area = OverlayArea(0, 0, 1, 1, style.density.toDouble())
    private var spot = DockSpot.DEFAULT
    private var opensUp = false
    private var rises = false
    private var closing = false

    // The shape waits for what is on it to go before it changes.
    private var late = false

    // The dial's own window can't show a bigger shape, so nothing grows until the other one is up.
    private var unready = false
    private var counted = false
    private var clearing: CompletableDeferred<Unit>? = null
    private var takesOver = false
    private var arriving: CompletableDeferred<Unit>? = null
    private var openedAt = 0L
    private var beats = 0
    private var level = 0f
    private var second = -1L
    private var time = ""
    private var inking = false
    private var pulled = false
    private var microphone: Boolean? = null
    private var camera: Boolean? = null
    private var choice = InkChoice()
    private var drawing = false
    private var noticeAction: () -> Unit = {}

    private val counting
        get() = live.stage == RecordingStage.COUNTING

    private val startsIn
        get() = (live.recordingAt - System.currentTimeMillis()).coerceAtLeast(0)

    private val paused
        get() = live.stage == RecordingStage.PAUSED

    private var hidden = false

    private val absent
        get() = hidden || (away && !(takesOver && counting && !counted))

    val held
        get() = face.gesture.dragging

    val canSpeak
        get() = !absent && !counting && !held && state != State.CARD && state != State.PALETTE

    /**
     * The place the controls take, wherever their springs are. Drawing takes the room of both its
     * sizes, so the camera moves once and not with every stroke.
     */
    val claim: OverlayBounds?
        get() {
            if (absent) return null
            val placed = place()
            val wide = if (drawing) palette.wide else groupOf(state)?.wide ?: dial
            val tall = tall()
            val x = placed.x + if (spot.side == OverlaySide.RIGHT) half - wide else -half
            val y = placed.y + if (placed.up) half - tall else -half
            return OverlayBounds(
                x.roundToInt(),
                y.roundToInt(),
                x.roundToInt() + wide,
                y.roundToInt() + tall,
            )
        }

    private val stopKey = key(OverlayKey.Look.STRONG, CapIcons.Stop) { stopIfMeant() }
    private val pauseKey =
        key(OverlayKey.Look.CELL, CapIcons.Pause) {
            actions.togglePause()
            if (!paused) go(home())
        }
    private val drawKey = key(OverlayKey.Look.CELL, CapIcons.Pen) { actions.draw(!drawing) }
    private val cameraKey =
        key(OverlayKey.Look.CELL, CapIcons.Camera) {
            actions.toggleCamera()
        }
    private val microphoneKey =
        key(OverlayKey.Look.CELL, CapIcons.Mic) {
            actions.toggleMicrophone()
        }
    private val toolKey = key(OverlayKey.Look.ICON, CapIcons.Pen) { go(State.PALETTE) }
    private val dockUndo = key(OverlayKey.Look.ICON, CapIcons.Undo) { actions.undoInk() }
    private val dockDone =
        key(OverlayKey.Look.ICON, CapIcons.Check) {
            actions.draw(false)
        }
    private val paletteDone =
        key(OverlayKey.Look.STRONG, CapIcons.Check) {
            actions.draw(false)
        }
    private val tools =
        InkTool.entries.associateWith { tool ->
            key(OverlayKey.Look.CELL, tool.icon) { actions.choose(choice.copy(tool = tool)) }
        }
    private val colours =
        InkColour.entries.associateWith { colour ->
            key(OverlayKey.Look.SWATCH, 0) { actions.choose(choice.copy(colour = colour)) }
        }
    private val paletteUndo =
        key(OverlayKey.Look.ICON, CapIcons.Undo) {
            actions.undoInk()
        }
    private val paletteClear =
        key(OverlayKey.Look.ICON, CapIcons.Delete) {
            actions.clearInk()
        }
    private val fades =
        key(OverlayKey.Look.SWITCH, 0) {
            actions.choose(choice.copy(fades = !choice.fades))
        }
    private val noticeText =
        label(15f).apply { accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE }
    private val noticeKey =
        key(OverlayKey.Look.STRONG, CapIcons.Mic) {
            go(home())
            noticeAction()
        }

    init {
        for (key in listOf(stopKey, pauseKey, drawKey, cameraKey, microphoneKey)) card.addView(key)
        for (key in listOf(toolKey, dockUndo, dockDone)) dock.addView(key)
        tools.values.forEach(palette::addView)
        colours.values.forEach(palette::addView)
        for (key in listOf(paletteUndo, paletteClear, fades, paletteDone)) palette.addView(key)
        notice.addView(noticeText)
        notice.addView(noticeKey)
        base.addView(face, FrameLayout.LayoutParams(face.side, face.side))
        sheet.root.visibility = View.GONE
        restyle()
        describe()
    }

    fun show(spot: DockSpot, area: OverlayArea): Boolean {
        this.spot = spot
        this.area = area
        fit()
        val placed = place()
        val outside = if (spot.side == OverlaySide.LEFT) -dial * 0.6 else dial * 0.6
        centreX.snapTo(placed.x + outside)
        centreY.snapTo(placed.y)
        sync()
        if (!sheetWindow.add() || !dialWindow.add()) return false
        if (counting) {
            count()
            words(context.getString(R.string.action_cancel), CapIcons.Close, actions::stop)
        }
        if (absent) base.root.visibility = View.GONE else go(home())
        main.post(pulse)
        return true
    }

    fun remove() {
        main.removeCallbacks(fold)
        main.removeCallbacks(pulse)
        loop.stop()
        dialWindow.remove()
        sheetWindow.remove()
        cleared()
        arrived()
        actions.shown(null, open = false)
    }

    /**
     * Counts over the screen that has the same controls too, and returns once the countdown and its
     * Cancel can be read there.
     */
    suspend fun takeOver() {
        val arriving = CompletableDeferred<Unit>()
        this.arriving = arriving
        val before = absent
        takesOver = true
        if (before && !absent) come()
        loop.start()
        arriving.await()
    }

    private fun arrived() {
        arriving?.complete(Unit)
        arriving = null
    }

    /** Takes the countdown down, and returns once no picture of the screen can still show it. */
    suspend fun clear() {
        val clearing = CompletableDeferred<Unit>()
        this.clearing = clearing
        val before = absent
        counted = true
        clock.moveTo(1.0)
        when {
            absent && !before -> leave()
            absent -> state = home()
            state == State.COUNT -> go(home())
        }
        if (sheet.root.windowVisibility != View.VISIBLE) cleared()
        clearing.await()
    }

    private fun cleared() {
        clearing?.complete(Unit)
        clearing = null
    }

    fun relayout(area: OverlayArea) {
        this.area = area
        fit()
        if (!held && !absent) settle()
    }

    fun restyle() {
        base.restyle()
        sheet.restyle()
        noticeText.setTextColor(style.ink)
        groups.forEach { group ->
            for (index in 0 until group.childCount) group.getChildAt(index).invalidate()
        }
    }

    fun recording(microphone: Boolean?, camera: Boolean?) {
        this.microphone = microphone
        this.camera = camera
        describe()
        if (paused && state == State.SLIVER) go(State.DIAL)
        else if (state == State.CARD) go(State.CARD) else rest()
        face.invalidate()
    }

    fun ink(drawing: Boolean, choice: InkChoice, canUndo: Boolean) {
        val was = this.drawing
        this.drawing = drawing
        this.choice = choice
        dockUndo.isEnabled = canUndo
        paletteUndo.isEnabled = canUndo
        paletteClear.isEnabled = canUndo
        describe()
        if (drawing && !was) go(State.PALETTE) else if (!drawing && was) go(State.DIAL)
    }

    fun inking(inking: Boolean) {
        if (this.inking == inking) return
        this.inking = inking
        if (inking && state != State.DOCK) go(State.DOCK) else dim()
    }

    fun say(text: String, action: String, icon: Int, onAction: () -> Unit) {
        noticeText.text = text
        words(action, icon, onAction)
        go(State.NOTICE)
    }

    private fun words(action: String, icon: Int, onAction: () -> Unit) {
        noticeKey.label = action
        noticeKey.contentDescription = action
        noticeKey.icon(icon)
        noticeAction = onAction
    }

    private fun count() {
        val seconds = ((startsIn + 999) / 1_000).coerceAtLeast(1).toInt()
        val text = context.getString(R.string.overlay_starts_in, seconds)
        if (noticeText.text.toString() != text) noticeText.text = text
    }

    fun hide() {
        hidden = true
        leave()
    }

    fun bringBack() {
        hidden = false
        come()
    }

    private fun leave() {
        main.removeCallbacks(fold)
        state = home()
        groups.forEach { it.live(false) }
        late = false
        unready = false
        shown.moveTo(0.0)
        for (edge in listOf(left, top)) edge.moveTo(-half * SHRUNK)
        for (edge in listOf(right, bottom)) edge.moveTo(half * SHRUNK)
        loop.start()
    }

    private fun come() {
        if (absent) return
        base.root.visibility = View.VISIBLE
        go(home())
    }

    private fun home() =
        when {
            counting && !counted -> State.COUNT
            drawing -> State.DOCK
            else -> State.DIAL
        }

    private fun stopIfMeant() {
        if (SystemClock.uptimeMillis() - openedAt >= STOP_GUARD_MILLIS) actions.stop()
    }

    private fun go(next: State) {
        if (absent) return
        if (next == State.CARD && state != State.CARD) openedAt = SystemClock.uptimeMillis()
        state = next
        val opens = groupOf(next)?.host === sheet
        unready = opens && (unready || !sheet.root.isVisible)
        for (group in groups) group.live(group === groupOf(next))
        face.contentDescription =
            context.getString(
                if (next == State.CARD || next == State.PALETTE) R.string.overlay_close_controls
                else R.string.overlay_show_controls
            )
        face.importantForAccessibility =
            if (next == State.COUNT) View.IMPORTANT_FOR_ACCESSIBILITY_NO
            else View.IMPORTANT_FOR_ACCESSIBILITY_YES
        settle()
        if (opens) openSheet()
        rest()
        actions.reshaped()
    }

    private fun groupOf(state: State): Group? =
        when (state) {
            State.CARD -> card
            State.DOCK -> dock
            State.PALETTE -> palette
            State.COUNT,
            State.NOTICE -> notice
            State.SLIVER,
            State.DIAL -> null
        }

    private fun place(): Placed {
        val placed = DockLayout.place(spot, dial, area)
        // The dial must not move between the drawing tools' two sizes, and the small one has to
        // open downwards.
        val tall = tall()
        val up = !drawing && DockLayout.opensUp(placed.y, dial, tall, area)
        val lowest = area.floor - style.dp(DockLayout.MARGIN.toInt()) - tall
        val y = if (up) placed.y else minOf(placed.y, maxOf(area.top, lowest))
        return Placed(placed.x + dial / 2.0, y + dial / 2.0, up)
    }

    private fun tall(): Int =
        if (drawing) maxOf(palette.tall, dock.tall) else groupOf(state)?.tall ?: dial

    private class Placed(val x: Double, val y: Double, val up: Boolean)

    private fun settle(velocityX: Double = centreX.velocity, velocityY: Double = centreY.velocity) {
        val placed = place()
        centreX.moveTo(placed.x, velocityX)
        centreY.moveTo(placed.y, velocityY)
        reshape()
        dim()
        loop.start()
    }

    private fun reshape() {
        late = unready || groups.any { it.leaving }
        if (late) return
        opensUp = place().up
        val onRight = spot.side == OverlaySide.RIGHT
        val group = groupOf(state)
        if (state == State.SLIVER) {
            val edge = half + style.dp(DockLayout.MARGIN.toFloat()) - style.dp(SLIVER_GAP)
            val inner = edge - style.dp(SLIVER_WIDTH)
            left.moveTo((if (onRight) inner else -edge).toDouble())
            right.moveTo((if (onRight) edge else -inner).toDouble())
            top.moveTo(-style.dp(SLIVER_HEIGHT) / 2.0)
            bottom.moveTo(style.dp(SLIVER_HEIGHT) / 2.0)
            radius.moveTo(style.dp(SLIVER_WIDTH) / 2.0)
        } else {
            val wide = group?.wide ?: dial
            val tall = group?.tall ?: dial
            left.moveTo((if (onRight) half - wide else -half).toDouble())
            right.moveTo((if (onRight) half else wide - half).toDouble())
            top.moveTo((if (opensUp) half - tall else -half).toDouble())
            bottom.moveTo((if (opensUp) half else tall - half).toDouble())
            radius.moveTo(half.toDouble())
        }
        thin.moveTo(if (state == State.SLIVER) 1.0 else 0.0)
        tell(outline { it.value }.around(outline { it.target }))
        arrange()
    }

    // Only the small tools let the drawing through: a big card would be a grey veil on its way out.
    private fun dim() {
        if (absent) return
        if (state != State.SLIVER && shown.target == WHILE_AWAY) shown.snapTo(1.0)
        shown.moveTo(
            when {
                inking && still() -> WHILE_INKING
                state == State.SLIVER -> WHILE_AWAY
                else -> 1.0
            }
        )
        loop.start()
    }

    private fun still() = !late && extents.all { it.settled }

    private fun rest() {
        main.removeCallbacks(fold)
        if (held || absent) return
        val folds =
            state == State.CARD ||
                state == State.NOTICE ||
                (state == State.DIAL && !paused && !counting)
        val wait = foldMillis() ?: return
        if (folds) {
            val shortest = if (state == State.NOTICE) wait * 2 else wait
            main.postDelayed(
                fold,
                accessibility
                    .getRecommendedTimeoutMillis(
                        shortest.toInt(),
                        AccessibilityManager.FLAG_CONTENT_CONTROLS,
                    )
                    .toLong(),
            )
        }
    }

    private fun foldAway() {
        when (state) {
            State.CARD,
            State.NOTICE -> go(home())
            State.DIAL -> if (!paused && !counting) go(State.SLIVER)
            State.SLIVER,
            State.COUNT,
            State.DOCK,
            State.PALETTE -> Unit
        }
    }

    private fun step(seconds: Double): Boolean {
        springs.forEach { it.step(seconds) }
        val clear = groups.none { it.leaving }
        groups.forEach { it.step(seconds, clear) }
        if (late) reshape()
        if (inking && shown.target != WHILE_INKING && still()) dim()
        sync()
        val moving = late || springs.any { !it.settled } || groups.any { !it.settled }
        if (still() && groupOf(state)?.host !== sheet) closeSheet()
        if (!moving && absent) {
            base.root.visibility = View.GONE
            dropSheet()
        }
        // The slide may still have a few pixels to go once the words can be read.
        val readable = state == State.COUNT && !late && notice.settled
        if (arriving != null && (readable || !moving)) arrive()
        if (!moving && !face.gesture.dragging) tell(outline { it.value }.takeUnless { absent })
        return moving
    }

    private fun arrive() {
        if (state == State.COUNT && sheet.root.windowVisibility == View.VISIBLE) {
            sheet.onceDrawn(::arrived)
        } else {
            arrived()
        }
    }

    private fun tell(controls: OverlayBounds?) = actions.shown(controls, state == State.CARD)

    private fun outline(edge: (SpringValue) -> Double): OverlayBounds {
        val x = edge(centreX)
        val y = edge(centreY)
        return OverlayBounds(
            (x + edge(left)).roundToInt() - pad.toInt(),
            (y + edge(top)).roundToInt() - pad.toInt(),
            (x + edge(right)).roundToInt() + pad.toInt(),
            (y + edge(bottom)).roundToInt() + pad.toInt(),
        )
    }

    /**
     * Two windows, because Android moves and resizes a window a frame before its new picture
     * arrives. The dial's own window never changes its left or top while it changes shape, and the
     * sheet's window is full size before there is anything in it, so neither shows an old picture
     * in a new place.
     */
    private fun sync() {
        val x = centreX.value.toFloat()
        val y = centreY.value.toFloat()
        val room = half + pad
        val side = (2 * room).roundToInt()
        val long = if (reachesDown()) dock.tall - dial else 0
        val tuck = tuck()
        val slides = Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU
        dialWindow.frame(
            (x - room + if (slides) tuck else 0f).roundToInt(),
            (y - room).roundToInt(),
            side,
            side + long,
        )
        if (sheet.root.isVisible) placeSheet(x, y)
        for (panel in listOf(base, sheet)) panel.follow(x, y)
        face.translationX = base.fromX - face.side / 2f + if (slides) 0f else tuck
        face.translationY = base.fromY - face.side / 2f
        if (!slides) dialWindow.takesTouchesOn(if (state == State.SLIVER) face else null)
        for (group in groups) group.follow()
        face.invalidate()
    }

    // The sliver is the dial slid under the edge of the screen, so it takes no more touches than it
    // shows. Before Android 13 a window could only do that by moving.
    private fun tuck(): Float {
        val slide =
            if (spot.side == OverlaySide.RIGHT) maxOf(0f, left.value.toFloat() + half)
            else minOf(0f, right.value.toFloat() - half)
        return slide * TUCKED
    }

    private fun reachesDown(): Boolean =
        state == State.DOCK || dock.seen || (!base.bare && bottom.value > half + 1)

    private fun placeSheet(x: Float, y: Float) {
        val room = half + pad
        val wide = maxOf(card.wide, palette.wide, notice.wide) + 2 * pad
        val above = if (rises) card.tall - dial else 0
        val below = maxOf(bottom.value, bottom.target).toFloat() + pad
        sheetWindow.frame(
            (if (spot.side == OverlaySide.RIGHT) x + room - wide else x - room).roundToInt(),
            (y - room).roundToInt() - above,
            wide.roundToInt(),
            (room + below).roundToInt() + above,
        )
    }

    private fun openSheet() {
        closing = false
        sheet.empty = false
        if (sheet.root.isVisible) {
            rises = rises || opensUp
            base.bare = true
            return
        }
        rises = opensUp
        sheet.root.visibility = View.VISIBLE
        sync()
        sheet.onceDrawn {
            if (sheet.root.isVisible && !closing) {
                base.bare = true
                unready = false
                sync()
            }
        }
    }

    private fun closeSheet() {
        if (closing || !sheet.root.isVisible) return
        closing = true
        base.bare = false
        sync()
        base.onceDrawn {
            if (closing) {
                closing = false
                dropSheet()
            }
        }
    }

    private fun dropSheet() {
        if (clearing == null) sheet.root.visibility = View.GONE
        else if (sheet.root.isVisible && !sheet.empty) wipeSheet(MOST_QUEUED_PICTURES)
    }

    // Android shows a window's pictures one after another and lets only a few wait. Once this many
    // empty ones have been handed over, the last one with the countdown on it is off the screen.
    private fun wipeSheet(pictures: Int) {
        sheet.empty = true
        sheet.onceDrawn {
            if (!sheet.empty) return@onceDrawn cleared()
            if (pictures > 1) return@onceDrawn wipeSheet(pictures - 1)
            sheet.root.visibility = View.GONE
            sheet.empty = false
            cleared()
        }
    }

    private fun beat() {
        beats++
        actions.beat()
        if (state == State.COUNT) count()
        val heard = live.level
        val listening = state == State.CARD && microphone == true
        level += (heard - level) * if (heard > level) LEVEL_RISE else LEVEL_FALL
        if (!paused && (state != State.SLIVER || beats % SLIVER_BEATS == 0)) face.invalidate()
        if (listening) microphoneKey.level = level
        main.postDelayed(pulse, if (listening) QUICK_BEAT else SLOW_BEAT)
    }

    private fun describe() {
        stopKey.label = context.getString(R.string.overlay_stop_label)
        stopKey.contentDescription = context.getString(R.string.overlay_stop)
        pauseKey.icon(if (paused) CapIcons.Play else CapIcons.Pause)
        pauseKey.tint = if (paused) style.accent else null
        pauseKey.label =
            context.getString(
                if (paused) R.string.overlay_resume_label else R.string.overlay_pause_label
            )
        pauseKey.contentDescription =
            context.getString(if (paused) R.string.overlay_resume else R.string.overlay_pause)
        drawKey.label = context.getString(R.string.overlay_draw_label)
        drawKey.tint = if (drawing) style.accent else null
        drawKey.contentDescription =
            context.getString(if (drawing) R.string.overlay_draw_done else R.string.overlay_draw)
        val withCamera = camera
        cameraKey.visibility = if (withCamera == null) View.GONE else View.VISIBLE
        cameraKey.on = withCamera
        cameraKey.icon(if (withCamera == false) CapIcons.CameraOff else CapIcons.Camera)
        cameraKey.label = context.getString(R.string.overlay_camera_label)
        cameraKey.contentDescription =
            context.getString(
                if (withCamera == true) R.string.overlay_camera_off else R.string.overlay_camera_on
            )
        val withMicrophone = microphone
        microphoneKey.visibility = if (withMicrophone == null) View.GONE else View.VISIBLE
        microphoneKey.on = withMicrophone
        if (withMicrophone != true) microphoneKey.level = 0f
        microphoneKey.icon(if (withMicrophone == false) CapIcons.MicOff else CapIcons.Mic)
        microphoneKey.label =
            context.getString(
                if (withMicrophone == false) R.string.overlay_mic_muted_label
                else R.string.overlay_mic_label
            )
        microphoneKey.contentDescription =
            context.getString(
                if (withMicrophone == true) R.string.overlay_mic_off else R.string.overlay_mic_on
            )
        describeInk()
        fit()
        arrange()
    }

    private fun describeInk() {
        toolKey.icon(choice.tool.icon)
        toolKey.tint = if (choice.tool == InkTool.SPOTLIGHT) null else choice.colour.argb
        toolKey.contentDescription =
            context.getString(R.string.ink_tool, context.getString(choice.tool.spoken))
        dockUndo.contentDescription = context.getString(R.string.ink_undo)
        dockDone.contentDescription = context.getString(R.string.overlay_draw_done)
        paletteDone.label = context.getString(R.string.ink_done)
        paletteDone.contentDescription = context.getString(R.string.overlay_draw_done)
        for ((tool, key) in tools) {
            val chosen = tool == choice.tool
            key.label = context.getString(tool.spoken)
            key.contentDescription = context.getString(tool.spoken)
            key.on = chosen
            key.tint =
                when {
                    !chosen -> style.secondary
                    tool == InkTool.SPOTLIGHT -> style.ink
                    else -> choice.colour.argb
                }
        }
        for ((colour, key) in colours) {
            key.tint = colour.argb
            key.on = colour == choice.colour
            key.isEnabled = choice.tool != InkTool.SPOTLIGHT
            key.contentDescription = context.getString(colour.spoken)
        }
        paletteUndo.contentDescription = context.getString(R.string.ink_undo)
        paletteClear.contentDescription = context.getString(R.string.ink_clear)
        fades.label = context.getString(R.string.ink_fades)
        fades.contentDescription = fades.label
        fades.on = choice.fades
    }

    private fun fit() {
        val across = area.width / style.density - 2 * DockLayout.MARGIN.toFloat()
        val cells = cells().size
        val oneRow = across >= CARD_ROW + MOST_CELLS * CELL_WIDTH && style.textScale <= ROOMY_TEXT
        if (oneRow) card.size(CARD_ROW + cells * CELL_WIDTH, DIAL)
        else card.size(CARD_BLOCK, DIAL + TALL_CELL + EDGE)
        dock.size(DIAL, DIAL + 3 * TARGET + EDGE)
        palette.size(PALETTE_WIDTH.coerceAtMost(across), DIAL + 2 * TARGET + EDGE)
        notice.size(NOTICE_WIDTH, DIAL)
    }

    private fun cells() =
        listOf(pauseKey, drawKey, cameraKey, microphoneKey).filter { it.visibility != View.GONE }

    private fun arrange() {
        val beside = (DIAL - KEY_HEIGHT) / 2
        if (card.tall == dial) {
            card.at(stopKey, EDGE, beside, STOP_WIDTH, KEY_HEIGHT)
            card.row(cells(), EDGE + STOP_WIDTH + CELL_GAP, 0f, CELL_WIDTH, DIAL)
        } else {
            card.at(stopKey, EDGE, beside, CARD_BLOCK - DIAL - 2 * EDGE, KEY_HEIGHT)
            val cells = cells()
            card.row(cells, EDGE, DIAL, (CARD_BLOCK - 2 * EDGE) / cells.size, TALL_CELL)
        }
        listOf(toolKey, dockUndo, dockDone).forEachIndexed { index, key ->
            dock.at(key, (DIAL - TARGET) / 2, DIAL + index * TARGET, TARGET, TARGET)
        }
        val wide = palette.wide / style.density
        val inks = colours.values + paletteUndo + paletteClear
        val done = DIAL + TARGET + (TARGET - KEY_HEIGHT) / 2
        palette.row(tools.values, EDGE, 0f, (wide - DIAL - EDGE) / tools.size, DIAL)
        palette.row(inks, EDGE, DIAL, (wide - 2 * EDGE) / inks.size, TARGET)
        palette.at(paletteDone, wide - EDGE - DONE_WIDTH, done, DONE_WIDTH, KEY_HEIGHT)
        palette.at(
            fades,
            TEXT_INSET,
            DIAL + TARGET,
            wide - EDGE - DONE_WIDTH - 2 * TEXT_INSET,
            TARGET,
        )
        val said = EDGE + NOTICE_KEY_WIDTH + TEXT_GAP
        notice.at(noticeKey, EDGE, beside, NOTICE_KEY_WIDTH, KEY_HEIGHT)
        notice.at(noticeText, said, 0f, NOTICE_WIDTH - said - DIAL - TEXT_GAP, DIAL)
        noticeText.textAlignment =
            if (spot.side == OverlaySide.RIGHT) View.TEXT_ALIGNMENT_VIEW_END
            else View.TEXT_ALIGNMENT_VIEW_START
    }

    private fun label(size: Float) =
        TextView(context).apply {
            typeface = style.labelFont
            setTextSize(TypedValue.COMPLEX_UNIT_PX, style.sp(size))
            gravity = Gravity.CENTER_VERTICAL
            includeFontPadding = false
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        }

    private fun key(look: OverlayKey.Look, icon: Int, action: () -> Unit) =
        OverlayKey(context, style, look).apply {
            if (icon != 0) icon(icon)
            setOnClickListener {
                performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                action()
                rest()
            }
        }

    private inner class Root(private val panel: Panel) : FrameLayout(context) {
        init {
            clipChildren = false
            addView(panel, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        }

        override fun onInterceptTouchEvent(event: MotionEvent): Boolean {
            if (event.actionMasked == MotionEvent.ACTION_DOWN) main.removeCallbacks(fold)
            return false
        }

        // Android hides these windows from some of its own screens, and then there are no more
        // pictures of them to wait for.
        override fun onWindowVisibilityChanged(visibility: Int) {
            super.onWindowVisibilityChanged(visibility)
            if (panel === sheet && visibility != VISIBLE) {
                cleared()
                arrived()
            }
        }

        @SuppressLint("ClickableViewAccessibility")
        override fun onTouchEvent(event: MotionEvent): Boolean {
            if (event.actionMasked != MotionEvent.ACTION_UP) return true
            if (panel.shape.contains(event.x, event.y)) rest() else go(home())
            return true
        }
    }

    /** One window's share of the control: the same shape, seen from that window's corner. */
    private inner class Panel : FrameLayout(context) {
        val shape = RectF()
        val root = Root(this)
        var fromX = 0f
            private set

        var fromY = 0f
            private set

        /** The other window draws the shape, so this one only draws what lies on it. */
        var bare = false
            set(value) {
                if (field == value) return
                field = value
                clipToOutline = !value
                restyle()
            }

        var empty = false
            set(value) {
                field = value
                if (value) alpha = 0f
            }

        private val edge = Paint(Paint.ANTI_ALIAS_FLAG).apply { this.style = Paint.Style.STROKE }

        init {
            clipToOutline = true
            outlineProvider =
                object : ViewOutlineProvider() {
                    override fun getOutline(view: View, outline: Outline) {
                        if (bare) return outline.setEmpty()
                        outline.setRoundRect(
                            shape.left.roundToInt(),
                            shape.top.roundToInt(),
                            shape.right.roundToInt(),
                            shape.bottom.roundToInt(),
                            radius.value.toFloat(),
                        )
                        outline.alpha = 1f
                    }
                }
        }

        fun restyle() {
            setBackgroundColor(
                if (bare) Color.TRANSPARENT else this@RecordingControls.style.surface
            )
            invalidate()
        }

        fun follow(x: Float, y: Float) {
            val window = if (this === base) dialWindow else sheetWindow
            fromX = x - window.params.x
            fromY = y - window.params.y
            shape.set(
                fromX + this@RecordingControls.left.value.toFloat(),
                fromY + this@RecordingControls.top.value.toFloat(),
                fromX + this@RecordingControls.right.value.toFloat(),
                fromY + this@RecordingControls.bottom.value.toFloat(),
            )
            alpha = if (empty) 0f else shown.value.toFloat().coerceIn(0f, 1f)
            elevation =
                this@RecordingControls.style.dp(
                    mixed(8f, 2f, thin.value.toFloat().coerceIn(0f, 1f))
                )
            invalidateOutline()
            invalidate()
        }

        fun onceDrawn(action: () -> Unit) {
            viewTreeObserver.registerFrameCommitCallback { main.post(action) }
            invalidate()
        }

        override fun dispatchDraw(canvas: Canvas) {
            super.dispatchDraw(canvas)
            if (bare) return
            edge.color = this@RecordingControls.style.hairline
            edge.strokeWidth = this@RecordingControls.style.dp(1f)
            val inset = edge.strokeWidth / 2
            canvas.drawRoundRect(
                shape.left + inset,
                shape.top + inset,
                shape.right - inset,
                shape.bottom - inset,
                radius.value.toFloat(),
                radius.value.toFloat(),
                edge,
            )
        }
    }

    private inner class Face : View(context), ThrowGesture.Hand {
        val side = style.dp(DialPainter.RADIUS.toInt() * 2 + 2 * DockLayout.MARGIN.toInt())
        val gesture = ThrowGesture(context, this)
        private val bar = RectF()
        private var startX = 0.0
        private var startY = 0.0

        init {
            isClickable = true
            systemGestureExclusionRects = listOf(Rect(0, 0, side, side))
        }

        @SuppressLint("ClickableViewAccessibility")
        override fun onTouchEvent(event: MotionEvent): Boolean = gesture.follow(event)

        override fun performClick(): Boolean {
            super.performClick()
            performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            go(
                when (state) {
                    State.COUNT -> home()
                    State.SLIVER,
                    State.DIAL,
                    State.DOCK,
                    State.NOTICE -> if (counting) home() else State.CARD
                    State.CARD,
                    State.PALETTE -> home()
                }
            )
            return true
        }

        override fun tapped() {
            performClick()
        }

        override fun let() = rest()

        override fun grabbed() {
            performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
            go(home())
            startX = centreX.value
            startY = centreY.value
            centreX.snapTo(startX)
            centreY.snapTo(startY)
            pulled = false
            tell(OverlayBounds(area.left, area.top, area.right, area.bottom))
            actions.lifted()
        }

        override fun dragged(byX: Float, byY: Float) {
            var x = startX + byX
            var y = startY + byY
            val pull = actions.pull(x.toFloat(), y.toFloat(), half)
            if ((pull != null) != pulled) {
                pulled = pull != null
                performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
            }
            if (pull != null) {
                x += (pull.x - x) * PULL
                y = minOf(y + (pull.y - y) * PULL, pull.y.toDouble())
            }
            centreX.snapTo(x.coerceIn(area.left.toDouble(), area.right.toDouble()))
            centreY.snapTo(y.coerceIn(area.top.toDouble(), area.bottom.toDouble()))
            sync()
        }

        override fun thrown(velocityX: Float, velocityY: Float) {
            if (pulled) {
                pulled = false
                hide()
                actions.putAway()
                return
            }
            spot =
                DockLayout.land(
                    centreX.value - dial / 2.0,
                    centreY.value - dial / 2.0,
                    dial,
                    velocityX.toDouble(),
                    velocityY.toDouble(),
                    area,
                )
            actions.landed(spot)
            settle(velocityX.toDouble(), velocityY.toDouble())
        }

        override fun onDraw(canvas: Canvas) {
            val elapsed = live.elapsedMillis()
            if (elapsed / 1_000 != second) {
                second = elapsed / 1_000
                time = recordingClock(second)
            }
            // Winds up to the twelve while it counts down, and runs on from there.
            val hand = if (counting) 60_000 - startsIn % 60_000 else elapsed % 60_000
            val seconds = hand / 1_000f
            val told = if (counting) clock.value.toFloat().coerceIn(0f, 1f) else 1f
            painter.face(canvas, side / 2f, side / 2f, time, told, seconds, paused, uncovered())
            bar.set(base.shape)
            bar.offset(-translationX, -translationY)
            val slim = this@RecordingControls.style.dp(SLIVER_WIDTH)
            painter.sliver(canvas, bar, seconds, (2 - bar.width() / slim).coerceIn(0f, 1f))
        }
    }

    // Nothing may cut the dial, so it is only there once the shape is big enough for all of it.
    private fun uncovered(): Float {
        val across = minOf(-left.value, right.value)
        val along = minOf(-top.value, bottom.value)
        val share = (minOf(across, along) / half).toFloat()
        return ((share - NEARLY_WHOLE) / (1 - NEARLY_WHOLE)).coerceIn(0f, 1f)
    }

    /**
     * What lies on the shape in one state. It goes before the shape changes, and each part of the
     * next arrives once the shape reaches all of it.
     */
    private inner class Group(val host: Panel) : FrameLayout(context) {
        var wide = 0
            private set

        var tall = 0
            private set

        private var live = false
        private var arrived = FloatArray(0)

        val seen
            get() = arrived.any { it > 0f }

        val leaving
            get() = !live && seen

        val settled
            get() = if (live) arrived.all { it == 1f } else !seen

        init {
            visibility = INVISIBLE
            host.addView(this, LayoutParams(0, 0))
        }

        override fun onViewAdded(child: View) {
            super.onViewAdded(child)
            child.transitionAlpha = 0f
            arrived = FloatArray(childCount)
        }

        fun size(width: Float, height: Float) {
            wide = this@RecordingControls.style.dp(width).roundToInt()
            tall = this@RecordingControls.style.dp(height).roundToInt()
            resize(this, wide, tall)
        }

        fun live(live: Boolean) {
            this.live = live
            importantForAccessibility =
                if (live) IMPORTANT_FOR_ACCESSIBILITY_AUTO
                else IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
        }

        fun step(seconds: Double, clear: Boolean) {
            val pace = if (ValueAnimator.areAnimatorsEnabled()) seconds.toFloat() else 1f
            for (index in arrived.indices) {
                val view = getChildAt(index)
                val before = arrived[index]
                val now =
                    when {
                        !live -> before - pace / LEAVES_SECONDS
                        before > 0f || (clear && reaches(view)) -> before + pace / ARRIVES_SECONDS
                        else -> 0f
                    }.coerceIn(0f, 1f)
                if (now == before) continue
                arrived[index] = now
                view.transitionAlpha = now
            }
            visibility = if (seen) VISIBLE else INVISIBLE
        }

        private fun reaches(view: View): Boolean {
            if (view.isGone) return true
            val x = translationX + view.translationX
            val y = translationY + view.translationY
            return view.width > 0 &&
                x >= host.shape.left - 1 &&
                y >= host.shape.top - 1 &&
                x + view.width <= host.shape.right + 1 &&
                y + view.height <= host.shape.bottom + 1
        }

        fun follow() {
            translationX =
                if (spot.side == OverlaySide.RIGHT) host.fromX + half - wide else host.fromX - half
            translationY = if (opensUp) host.fromY + half - tall else host.fromY - half
        }

        override fun onInterceptTouchEvent(event: MotionEvent): Boolean = !live

        /** Measured from the corner across from the dial, so the dial's side only says it once. */
        fun at(view: View, x: Float, y: Float, width: Float, height: Float) {
            val look = this@RecordingControls.style
            resize(view, look.dp(width).roundToInt(), look.dp(height).roundToInt())
            val from = look.dp(x)
            val down = look.dp(y)
            view.translationX =
                if (spot.side == OverlaySide.RIGHT) from else wide - from - look.dp(width)
            view.translationY = if (opensUp) tall - down - look.dp(height) else down
        }

        /** Keeps its order on both sides, because it is read from left to right. */
        fun row(views: Collection<View>, x: Float, y: Float, width: Float, height: Float) {
            val onRight = spot.side == OverlaySide.RIGHT
            views.forEachIndexed { index, view ->
                at(
                    view,
                    x + (if (onRight) index else views.size - 1 - index) * width,
                    y,
                    width,
                    height,
                )
            }
        }

        private fun resize(view: View, width: Int, height: Int) {
            val params = view.layoutParams
            if (params.width == width && params.height == height) return
            params.width = width
            params.height = height
            view.layoutParams = params
        }
    }

    private companion object {
        const val TITLE = "Cap recording controls"
        const val SHEET_TITLE = "Cap recording sheet"
        const val FINE = 0.002
        const val DIAL = 56f
        const val TARGET = 48f
        const val EDGE = 6f
        const val STOP_WIDTH = 80f
        const val KEY_HEIGHT = 44f
        const val CELL_WIDTH = 49f
        const val TALL_CELL = 66f
        const val CELL_GAP = 2f
        const val MOST_CELLS = 4
        const val CARD_ROW = EDGE + STOP_WIDTH + 2 * CELL_GAP + DIAL
        const val CARD_BLOCK = 272f
        const val ROOMY_TEXT = 1.15f
        const val PALETTE_WIDTH = 344f
        const val DONE_WIDTH = 92f
        const val NOTICE_WIDTH = 284f
        const val NOTICE_KEY_WIDTH = 108f
        const val TEXT_GAP = 10f
        const val TEXT_INSET = 14f
        const val NEARLY_WHOLE = 0.85f
        const val SHRUNK = 0.4
        const val LEAVES_SECONDS = 0.06f
        const val ARRIVES_SECONDS = 0.09f
        const val SLIVER_WIDTH = 6f
        const val SLIVER_HEIGHT = 46f
        const val SLIVER_GAP = 3f
        const val TUCKED = 0.95f
        const val SHADOW_ROOM = 12f
        const val WHILE_AWAY = 0.7
        const val WHILE_INKING = 0.4
        const val PULL = 0.72
        const val LEVEL_RISE = 0.65f
        const val LEVEL_FALL = 0.22f
        const val QUICK_BEAT = 50L
        const val SLOW_BEAT = 100L
        const val SLIVER_BEATS = 5
        const val STOP_GUARD_MILLIS = 250L
        const val MOST_QUEUED_PICTURES = 8
    }
}

private val InkTool.icon: Int
    get() =
        when (this) {
            InkTool.PEN -> CapIcons.Pen
            InkTool.ARROW -> CapIcons.Arrow
            InkTool.SHAPE -> R.drawable.ic_ink_shape
            InkTool.MARKER -> CapIcons.Highlight
            InkTool.SPOTLIGHT -> R.drawable.ic_ink_spotlight
        }

private val InkTool.spoken: Int
    get() =
        when (this) {
            InkTool.PEN -> R.string.ink_pen
            InkTool.ARROW -> R.string.ink_arrow
            InkTool.SHAPE -> R.string.ink_shape
            InkTool.MARKER -> R.string.ink_marker
            InkTool.SPOTLIGHT -> R.string.ink_spotlight
        }

private val InkColour.spoken: Int
    get() =
        when (this) {
            InkColour.BLUE -> R.string.ink_blue
            InkColour.ORANGE -> R.string.ink_orange
            InkColour.GREEN -> R.string.ink_green
            InkColour.VIOLET -> R.string.ink_violet
        }
