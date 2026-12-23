package so.cap.mobile.services.overlay

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Outline
import android.graphics.Paint
import android.graphics.PointF
import android.graphics.Rect
import android.graphics.RectF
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
import androidx.core.view.isVisible
import kotlin.math.roundToInt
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

        fun pull(x: Float, y: Float): PointF?

        fun landed(spot: DockSpot)

        fun putAway()
    }

    private enum class State {
        SLIVER,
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
    private val left = SpringValue(-half.toDouble(), SpringSpec.SMOOTH)
    private val top = SpringValue(-half.toDouble(), SpringSpec.SMOOTH)
    private val right = SpringValue(half.toDouble(), SpringSpec.SMOOTH)
    private val bottom = SpringValue(half.toDouble(), SpringSpec.SMOOTH)
    private val radius = SpringValue(half.toDouble(), SpringSpec.SMOOTH)
    private val thin = SpringValue(0.0, SpringSpec.SMOOTH, FINE)
    private val shown = SpringValue(0.0, SpringSpec.STILL, FINE)
    private val extents = listOf(left, top, right, bottom, radius, thin)
    private val springs = extents + listOf(centreX, centreY, shown)
    private val loop = FrameLoop(::step)
    private val fold = Runnable { foldAway() }
    private val pulse = Runnable { beat() }

    /** Out of the way while a screen with the same controls is in front. */
    var tucked = false
        set(value) {
            if (field == value) return
            field = value
            if (value && state == State.DIAL) go(State.SLIVER)
            if (!value && state == State.SLIVER) go(State.DIAL)
        }

    private var state = State.DIAL
    private var area = OverlayArea(0, 0, 1, 1, style.density.toDouble())
    private var avoid: OverlayBounds? = null
    private var spot = DockSpot.DEFAULT
    private var opensUp = false
    private var closing = false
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

    private val paused
        get() = live.stage == RecordingStage.PAUSED

    var hidden = false
        private set

    val canSpeak
        get() = !hidden && !face.gesture.dragging && state != State.CARD && state != State.PALETTE

    private val status = label(15f)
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
    private val paletteTitle = label(15f)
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
        card.fill(CARD_WIDTH, CARD_HEIGHT)
        card.put(status, 0, DIAL)
        card.put(stopKey, STOP_WIDTH, STOP_HEIGHT)
        for (cell in listOf(pauseKey, drawKey, cameraKey, microphoneKey)) {
            card.put(cell, CELL_WIDTH, CELL_HEIGHT)
        }
        dock.fill(DIAL, DOCK_HEIGHT)
        for (item in listOf(toolKey, dockUndo, dockDone)) dock.put(item, TARGET, TARGET)
        palette.fill(PALETTE_WIDTH, PALETTE_HEIGHT)
        palette.put(paletteTitle, 0, DIAL)
        palette.put(paletteDone, STOP_WIDTH, STOP_HEIGHT)
        tools.values.forEach { palette.put(it, TOOL_WIDTH, CELL_HEIGHT) }
        colours.values.forEach { palette.put(it, TARGET, TARGET) }
        palette.put(paletteUndo, TARGET, TARGET)
        palette.put(paletteClear, TARGET, TARGET)
        palette.put(fades, PALETTE_WIDTH - 2 * TEXT_INSET, TARGET)
        notice.fill(NOTICE_WIDTH, DIAL)
        notice.put(noticeText, 0, DIAL)
        notice.put(noticeKey, NOTICE_KEY_WIDTH, STOP_HEIGHT)
        base.addView(face, FrameLayout.LayoutParams(face.side, face.side))
        sheet.root.visibility = View.GONE
        restyle()
        describe()
    }

    fun show(spot: DockSpot, area: OverlayArea, avoid: OverlayBounds?): Boolean {
        this.spot = spot
        this.area = area
        this.avoid = avoid
        val placed = place()
        val outside = if (spot.side == OverlaySide.LEFT) -dial * 0.6 else dial * 0.6
        centreX.snapTo(placed.x + outside)
        centreY.snapTo(placed.y)
        sync()
        if (!sheetWindow.add() || !dialWindow.add()) return false
        go(if (tucked) State.SLIVER else State.DIAL)
        main.post(pulse)
        return true
    }

    fun remove() {
        main.removeCallbacks(fold)
        main.removeCallbacks(pulse)
        loop.stop()
        dialWindow.remove()
        sheetWindow.remove()
        actions.shown(null, open = false)
    }

    fun relayout(area: OverlayArea, avoid: OverlayBounds?) {
        this.area = area
        this.avoid = avoid
        if (!face.gesture.dragging && !hidden) settle()
    }

    fun restyle() {
        base.restyle()
        sheet.restyle()
        for (text in listOf(status, paletteTitle, noticeText)) text.setTextColor(style.ink)
        groups.forEach { group ->
            for (index in 0 until group.childCount) group.getChildAt(index).invalidate()
        }
    }

    fun recording(microphone: Boolean?, camera: Boolean?) {
        this.microphone = microphone
        this.camera = camera
        describe()
        if (paused && state == State.SLIVER) go(State.DIAL) else rest()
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
        noticeKey.label = action
        noticeKey.contentDescription = action
        noticeKey.icon(icon)
        noticeAction = onAction
        go(State.NOTICE)
    }

    fun hide() {
        hidden = true
        main.removeCallbacks(fold)
        shown.moveTo(0.0)
        for (edge in listOf(left, top)) edge.moveTo(-half * 0.4)
        for (edge in listOf(right, bottom)) edge.moveTo(half * 0.4)
        loop.start()
    }

    fun bringBack() {
        if (!hidden) return
        hidden = false
        base.root.visibility = View.VISIBLE
        go(home())
    }

    private fun home() = if (drawing) State.DOCK else State.DIAL

    private fun stopIfMeant() {
        if (SystemClock.uptimeMillis() - openedAt >= STOP_GUARD_MILLIS) actions.stop()
    }

    private fun go(next: State) {
        if (hidden) return
        if (next == State.CARD && state != State.CARD) openedAt = SystemClock.uptimeMillis()
        state = next
        for (group in groups) group.live(group === groupOf(next))
        face.contentDescription =
            context.getString(
                if (next == State.CARD || next == State.PALETTE) R.string.overlay_close_controls
                else R.string.overlay_show_controls
            )
        settle()
        if (groupOf(next)?.host === sheet) openSheet()
        rest()
    }

    private fun groupOf(state: State): Group? =
        when (state) {
            State.CARD -> card
            State.DOCK -> dock
            State.PALETTE -> palette
            State.NOTICE -> notice
            State.SLIVER,
            State.DIAL -> null
        }

    private fun place(): Placed {
        val placed = DockLayout.place(spot, dial, area, avoid)
        // The dial must not move between the drawing tools' two sizes, and the small one has to
        // open downwards.
        val tall = if (drawing) palette.tall else groupOf(state)?.tall ?: dial
        val up = !drawing && DockLayout.opensUp(placed.y, dial, tall, area)
        val lowest = area.floor - style.dp(DockLayout.MARGIN.toInt()) - tall
        val y = if (up) placed.y else minOf(placed.y, maxOf(area.top, lowest))
        return Placed(placed.x + dial / 2.0, y + dial / 2.0, up)
    }

    private class Placed(val x: Double, val y: Double, val up: Boolean)

    private fun settle(velocityX: Double = centreX.velocity, velocityY: Double = centreY.velocity) {
        val placed = place()
        opensUp = placed.up
        centreX.moveTo(placed.x, velocityX)
        centreY.moveTo(placed.y, velocityY)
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
        if (group != null) arrange(onRight)
        dim()
        loop.start()
    }

    private fun dim() {
        if (hidden) return
        shown.moveTo(
            when {
                inking -> WHILE_INKING
                state == State.SLIVER -> WHILE_AWAY
                else -> 1.0
            }
        )
        loop.start()
    }

    private fun rest() {
        main.removeCallbacks(fold)
        if (face.gesture.dragging || hidden) return
        val folds =
            state == State.CARD ||
                state == State.NOTICE ||
                (state == State.DIAL && (!paused || tucked))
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
            State.DIAL -> if (!paused || tucked) go(State.SLIVER)
            State.SLIVER,
            State.DOCK,
            State.PALETTE -> Unit
        }
    }

    private fun step(seconds: Double): Boolean {
        springs.forEach { it.step(seconds) }
        groups.forEach { it.appear.step(seconds) }
        sync()
        val moving = springs.any { !it.settled } || groups.any { !it.appear.settled }
        val still = extents.all { it.settled }
        if (still && groupOf(state)?.host !== sheet) closeSheet()
        if (!moving && hidden) {
            base.root.visibility = View.GONE
            sheet.root.visibility = View.GONE
        }
        if (!moving && !face.gesture.dragging) tell(outline { it.value }.takeUnless { hidden })
        return moving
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
        dialWindow.frame(
            (x - room + tuck()).roundToInt(),
            (y - room).roundToInt(),
            side,
            side + long,
        )
        if (sheet.root.isVisible) placeSheet(x, y)
        for (panel in listOf(base, sheet)) panel.follow(x, y)
        face.translationX = base.fromX - face.side / 2f
        face.translationY = base.fromY - face.side / 2f
        for (group in groups) group.follow()
        face.invalidate()
    }

    // The sliver is the dial slid under the edge of the screen: its visible edge stays where it is
    // in the window, and the window moves.
    private fun tuck(): Float {
        val slide =
            if (spot.side == OverlaySide.RIGHT) maxOf(0f, left.value.toFloat() + half)
            else minOf(0f, right.value.toFloat() - half)
        return slide * TUCKED
    }

    private fun reachesDown(): Boolean =
        state == State.DOCK || (!base.bare && bottom.value > half + 1)

    private fun placeSheet(x: Float, y: Float) {
        val room = half + pad
        val wide = palette.wide + 2 * pad
        val tall =
            if (opensUp) (if (state == State.NOTICE) notice.tall else palette.tall).toFloat()
            else maxOf(bottom.value, bottom.target).toFloat() + half
        val high = (tall + 2 * pad).roundToInt()
        sheetWindow.frame(
            (if (spot.side == OverlaySide.RIGHT) x + room - wide else x - room).roundToInt(),
            (if (opensUp) y + room - high else y - room).roundToInt(),
            wide.roundToInt(),
            high,
        )
    }

    private fun openSheet() {
        closing = false
        if (sheet.root.isVisible) {
            base.bare = true
            return
        }
        sheet.root.visibility = View.VISIBLE
        sync()
        sheet.onceDrawn {
            if (sheet.root.isVisible && !closing) {
                base.bare = true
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
                sheet.root.visibility = View.GONE
            }
        }
    }

    private fun beat() {
        beats++
        actions.beat()
        val heard = live.level
        level += (heard - level) * if (heard > level) LEVEL_RISE else LEVEL_FALL
        val open = state != State.SLIVER
        if (!paused && (open || beats % SLIVER_BEATS == 0)) face.invalidate()
        if (state == State.CARD) microphoneKey.level = if (microphone == true) level else 0f
        main.postDelayed(pulse, if (open && microphone == true) QUICK_BEAT else SLOW_BEAT)
    }

    private fun describe() {
        status.setText(if (paused) R.string.overlay_paused else R.string.overlay_recording)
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
        arrange(spot.side == OverlaySide.RIGHT)
    }

    private fun describeInk() {
        toolKey.icon(choice.tool.icon)
        toolKey.tint = if (choice.tool == InkTool.SPOTLIGHT) null else choice.colour.argb
        toolKey.contentDescription =
            context.getString(R.string.ink_tool, context.getString(choice.tool.spoken))
        dockUndo.contentDescription = context.getString(R.string.ink_undo)
        dockDone.contentDescription = context.getString(R.string.overlay_draw_done)
        paletteTitle.setText(R.string.ink_title)
        paletteDone.label = context.getString(R.string.ink_done)
        paletteDone.contentDescription = context.getString(R.string.overlay_draw_done)
        for ((tool, key) in tools) {
            val chosen = tool == choice.tool
            key.label = context.getString(tool.short)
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

    private fun arrange(onRight: Boolean) {
        card.header(status, stopKey, onRight)
        val cells = listOf(pauseKey, drawKey, cameraKey, microphoneKey).filter { it.isVisible }
        card.row(cells, DIAL, CELL_HEIGHT)
        listOf(toolKey, dockUndo, dockDone).forEachIndexed { index, item ->
            dock.at(item, (DIAL - TARGET) / 2, DIAL + index * TARGET, TARGET)
        }
        palette.header(paletteTitle, paletteDone, onRight)
        palette.row(tools.values.toList(), DIAL, CELL_HEIGHT)
        palette.row(
            colours.values.toList() + paletteUndo + paletteClear,
            DIAL + CELL_HEIGHT,
            TARGET,
        )
        palette.at(fades, TEXT_INSET, DIAL + CELL_HEIGHT + TARGET, TARGET)
        notice.header(noticeText, noticeKey, onRight)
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
            alpha = shown.value.toFloat().coerceIn(0f, 1f)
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
                    State.SLIVER,
                    State.DIAL,
                    State.DOCK,
                    State.NOTICE -> State.CARD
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
            val pull = actions.pull(x.toFloat(), y.toFloat())
            if ((pull != null) != pulled) {
                pulled = pull != null
                performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
            }
            if (pull != null) {
                x += (pull.x - x) * PULL
                y += (pull.y - y) * PULL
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
            val seconds = elapsed % 60_000 / 1_000f
            val away = thin.value.toFloat().coerceIn(0f, 1f)
            painter.face(
                canvas,
                side / 2f,
                side / 2f,
                time,
                seconds,
                paused,
                microphone,
                level,
                (1f - away * 1.6f).coerceIn(0f, 1f),
            )
            bar.set(base.shape)
            bar.offset(-translationX, -translationY)
            val slim = this@RecordingControls.style.dp(SLIVER_WIDTH)
            if (bar.width() > slim) {
                if (spot.side == OverlaySide.RIGHT) bar.right = bar.left + slim
                else bar.left = bar.right - slim
            }
            painter.sliver(canvas, bar, seconds, (away * 2 - 1).coerceIn(0f, 1f))
        }
    }

    private inner class Group(val host: Panel) : FrameLayout(context) {
        val appear = SpringValue(0.0, SpringSpec.STILL, FINE)
        var wide = 0
            private set

        var tall = 0
            private set

        private var live = false

        fun fill(width: Int, height: Int) {
            wide = this@RecordingControls.style.dp(width)
            tall = this@RecordingControls.style.dp(height)
            visibility = INVISIBLE
            host.addView(this, LayoutParams(wide, tall))
        }

        fun put(view: View, width: Int, height: Int) {
            addView(
                view,
                LayoutParams(
                    this@RecordingControls.style.dp(width),
                    this@RecordingControls.style.dp(height),
                ),
            )
        }

        fun live(live: Boolean) {
            this.live = live
            importantForAccessibility =
                if (live) IMPORTANT_FOR_ACCESSIBILITY_AUTO
                else IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
            appear.moveTo(if (live) 1.0 else 0.0)
        }

        fun follow() {
            translationX =
                if (spot.side == OverlaySide.RIGHT) host.fromX + half - wide else host.fromX - half
            translationY = if (opensUp) host.fromY + half - tall else host.fromY - half
            alpha = appear.value.toFloat().coerceIn(0f, 1f)
            visibility = if (alpha > 0f) VISIBLE else INVISIBLE
        }

        override fun onInterceptTouchEvent(event: MotionEvent): Boolean = !live

        fun at(view: View, x: Int, y: Int, height: Int) {
            view.translationX = this@RecordingControls.style.dp(x.toFloat())
            val top = this@RecordingControls.style.dp(y.toFloat())
            view.translationY =
                if (opensUp) tall - top - this@RecordingControls.style.dp(height) else top
        }

        fun row(views: List<View>, y: Int, height: Int) {
            val inset = this@RecordingControls.style.dp(ROW_INSET)
            val cell = (wide - 2 * inset) / views.size.coerceAtLeast(1)
            views.forEachIndexed { index, view ->
                if (view.layoutParams.width != cell.toInt()) {
                    view.layoutParams = view.layoutParams.apply { width = cell.toInt() }
                }
                at(view, 0, y, height)
                view.translationX = inset + index * cell
            }
        }

        @SuppressLint("RtlHardcoded")
        fun header(text: TextView, key: View, onRight: Boolean) {
            val inset = this@RecordingControls.style.dp(TEXT_INSET)
            val keyWidth = key.layoutParams.width
            val room = wide - dial - keyWidth - inset - this@RecordingControls.style.dp(KEY_GAP)
            if (text.layoutParams.width != room) {
                text.layoutParams = text.layoutParams.apply { width = room }
            }
            at(text, 0, 0, DIAL)
            at(key, 0, (DIAL - STOP_HEIGHT) / 2, STOP_HEIGHT)
            val keyInset = this@RecordingControls.style.dp((DIAL - STOP_HEIGHT) / 2f)
            if (onRight) {
                key.translationX = keyInset
                text.translationX =
                    keyInset + keyWidth + this@RecordingControls.style.dp(KEY_GAP.toFloat())
                text.gravity = Gravity.CENTER_VERTICAL or Gravity.RIGHT
            } else {
                key.translationX = wide - keyWidth - keyInset
                text.translationX = dial + this@RecordingControls.style.dp(2f)
                text.gravity = Gravity.CENTER_VERTICAL or Gravity.LEFT
            }
        }
    }

    private companion object {
        const val TITLE = "Cap recording controls"
        const val SHEET_TITLE = "Cap recording sheet"
        const val FINE = 0.002
        const val DIAL = 56
        const val TARGET = 48
        const val CARD_WIDTH = 272
        const val CELL_WIDTH = 64
        const val CELL_HEIGHT = 68
        const val CARD_HEIGHT = DIAL + CELL_HEIGHT + 4
        const val DOCK_HEIGHT = DIAL + 3 * TARGET + 4
        const val PALETTE_WIDTH = 284
        const val TOOL_WIDTH = 54
        const val PALETTE_HEIGHT = DIAL + CELL_HEIGHT + 2 * TARGET + 6
        const val NOTICE_WIDTH = 284
        const val NOTICE_KEY_WIDTH = 108
        const val STOP_WIDTH = 100
        const val STOP_HEIGHT = 44
        const val KEY_GAP = 10
        const val TEXT_INSET = 18
        const val ROW_INSET = 8f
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

private val InkTool.short: Int
    get() = if (this == InkTool.SPOTLIGHT) R.string.ink_spotlight else spoken

private val InkTool.spoken: Int
    get() =
        when (this) {
            InkTool.PEN -> R.string.ink_pen
            InkTool.ARROW -> R.string.ink_arrow
            InkTool.SHAPE -> R.string.ink_shape
            InkTool.MARKER -> R.string.ink_marker
            InkTool.SPOTLIGHT -> R.string.ink_spotlight_long
        }

private val InkColour.spoken: Int
    get() =
        when (this) {
            InkColour.BLUE -> R.string.ink_blue
            InkColour.ORANGE -> R.string.ink_orange
            InkColour.GREEN -> R.string.ink_green
            InkColour.VIOLET -> R.string.ink_violet
        }
