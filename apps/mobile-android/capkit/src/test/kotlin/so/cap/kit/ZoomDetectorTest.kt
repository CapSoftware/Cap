package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ZoomDetectorTest {
    private class Screen(val width: Int = 90, val height: Int = 200) {
        val pixels = ByteArray(width * height) { 235.toByte() }

        init {
            fill(0, 0, width, 18, 60)
            fill(10, 60, 70, 14, 250)
            for (line in 0 until 6) fill(10, 90 + line * 12, 30 + line * 7 % 40, 6, 120)
        }

        fun fill(x: Int, y: Int, w: Int, h: Int, luma: Int) {
            for (row in y until y + h) for (col in x until x + w) pixels[row * width + col] =
                luma.toByte()
        }

        fun frame(time: Double) = LumaFrame(time, width, height, pixels.copyOf())
    }

    private fun times(from: Double, until: Double) =
        generateSequence(from) { it + STEP }.takeWhile { it < until - 1e-9 }

    private fun ZoomDetector.hold(screen: Screen, from: Double, until: Double) =
        times(from, until).forEach { add(screen.frame(it)) }

    private fun ZoomDetector.type(
        screen: Screen,
        from: Double,
        characters: Int,
        x: Int,
        y: Int,
        keyboard: Boolean = false,
    ): Double {
        var time = from
        repeat(characters) { index ->
            screen.fill(x + index * 6, y, 4, 8, 30)
            if (keyboard) {
                val key = KEYS[index % KEYS.size]
                screen.fill(KEY_LEFT + key.first * 9, KEY_TOP + key.second * 20, 7, 16, 200)
            }
            add(screen.frame(time))
            if (keyboard) {
                val key = KEYS[index % KEYS.size]
                screen.fill(KEY_LEFT + key.first * 9, KEY_TOP + key.second * 20, 7, 16, 110)
            }
            time += STEP
        }
        return time
    }

    private fun ZoomDetector.openKeyboard(screen: Screen, from: Double): Double {
        var time = from
        for (step in 1..3) {
            val top = screen.height - (screen.height - KEYBOARD_TOP) * step / 3
            screen.fill(0, top, screen.width, screen.height - top, 70)
            for (row in 0 until 4) for (column in 0 until 9) {
                val y = KEY_TOP + row * 20 - (KEYBOARD_TOP - top)
                if (y >= top && y + 16 <= screen.height)
                    screen.fill(KEY_LEFT + column * 9, y, 7, 16, 110)
            }
            add(screen.frame(time))
            time += STEP
        }
        return time
    }

    private fun ZoomSegment.focusesOn(x: Int, y: Int, w: Int, h: Int, screen: Screen) {
        assertTrue("x ${this.x}", this.x * screen.width in x.toDouble()..(x + w).toDouble())
        assertTrue("y ${this.y}", this.y * screen.height in y.toDouble()..(y + h).toDouble())
    }

    @Test
    fun typingInOneFieldSuggestsOneZoomOnTheField() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        val typed = detector.type(screen, 1.0, 10, 12, 63)
        detector.hold(screen, typed, 6.0)

        val suggestions = detector.suggestions(6.0)

        assertEquals(1, suggestions.size)
        val zoom = suggestions.single()
        assertTrue(zoom.suggested)
        assertTrue("${zoom.start}", zoom.start <= 1.0 - STEP && zoom.start >= 0.0)
        assertTrue("${zoom.end}", zoom.end >= typed && zoom.end <= 6.0)
        assertTrue("${zoom.amount}", zoom.amount > 1.2 && zoom.amount <= Studio.MAX_ZOOM_AMOUNT)
        zoom.focusesOn(10, 60, 70, 14, screen)
    }

    @Test
    fun aScrollSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        var time = 0.0
        for (offset in 0 until 20) {
            for (row in 96 until 176) {
                val line = (row + offset * 12) / 10
                val inked = (row + offset * 12) % 10 in 2..7
                screen.fill(0, row, screen.width, 1, 235)
                if (inked) screen.fill(8, row, 12 + line * 37 % 30, 1, 40 + line * 53 % 150)
            }
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 6.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(6.0))
    }

    @Test
    fun theKeyboardOpeningAloneSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        val opened = detector.openKeyboard(screen, 1.0)
        detector.hold(screen, opened, 5.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(5.0))
    }

    @Test
    fun typingWithTheKeyboardOpenZoomsOnTheFieldAndNotTheKeys() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 0.6)
        val opened = detector.openKeyboard(screen, 0.6)
        detector.hold(screen, opened, opened + 2 * STEP)
        val typed = detector.type(screen, opened + 2 * STEP, 8, 12, 63, keyboard = true)
        detector.hold(screen, typed, 6.0)

        val suggestions = detector.suggestions(6.0)

        assertEquals(1, suggestions.size)
        val zoom = suggestions.single()
        assertTrue("${zoom.start}", zoom.start >= opened - STEP - 1e-9)
        assertTrue("${zoom.end}", zoom.end >= typed)
        zoom.focusesOn(10, 60, 70, 14, screen)
    }

    @Test
    fun keyPressesAreIgnoredWhenTheKeyboardWasAlreadyOpen() {
        val screen = Screen()
        screen.fill(0, KEYBOARD_TOP, screen.width, screen.height - KEYBOARD_TOP, 70)
        for (row in 0 until 4) for (column in 0 until 9) {
            screen.fill(KEY_LEFT + column * 9, KEY_TOP + row * 20, 7, 16, 110)
        }
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        val typed = detector.type(screen, 1.0, 8, 12, 63, keyboard = true)
        detector.hold(screen, typed, 6.0)

        val suggestions = detector.suggestions(6.0)

        assertEquals(1, suggestions.size)
        suggestions.single().focusesOn(10, 60, 70, 14, screen)
    }

    @Test
    fun aBlinkingCursorSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        var time = 0.0
        repeat(30) { step ->
            screen.fill(40, 62, 2, 10, if (step / 2 % 2 == 0) 30 else 250)
            detector.add(screen.frame(time))
            time += STEP
        }

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(time))
    }

    @Test
    fun activityAcrossTheWholeWidthSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        var time = 1.0
        repeat(10) { step ->
            screen.fill(9, 90 + step * 8, 72, 6, 40)
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 6.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(6.0))
    }

    @Test
    fun aStaticScreenSuggestsNothing() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 2.0)
        screen.fill(70, 4, 6, 8, 230)
        detector.hold(screen, 2.0, 8.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(8.0))
    }

    @Test
    fun aTickingClockSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        var time = 0.0
        for (second in 0 until 12) {
            screen.fill(20, 100, 12, 10, if (second % 2 == 0) 30 else 235)
            screen.fill(34, 100, 12, 10, if (second % 3 == 0) 30 else 235)
            detector.add(screen.frame(time))
            detector.hold(screen, time + STEP, time + 1.0)
            time += 1.0
        }

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(time))
    }

    @Test
    fun aWholeScreenTransitionEndsAZoomAndStartsAFreshOne() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        val typed = detector.type(screen, 1.0, 8, 12, 63)
        detector.hold(screen, typed, 3.0)
        screen.fill(0, 0, screen.width, screen.height, 20)
        screen.fill(10, 150, 70, 14, 90)
        detector.hold(screen, 3.0, 3.2)
        val second = detector.type(screen, 3.2, 8, 12, 153)
        detector.hold(screen, second, 7.0)

        val suggestions = detector.suggestions(7.0)

        assertEquals(2, suggestions.size)
        val (first, last) = suggestions
        assertTrue("${first.end}", first.end <= 3.0 - STEP + 1e-9)
        assertTrue("${last.start}", last.start >= 3.0 - 1e-9)
        first.focusesOn(10, 60, 70, 14, screen)
        last.focusesOn(10, 150, 70, 14, screen)
    }

    @Test
    fun aWholeScreenTransitionAloneSuggestsNothing() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 2.0)
        screen.fill(0, 0, screen.width, screen.height, 20)
        detector.hold(screen, 2.0, 5.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(5.0))
    }

    private companion object {
        const val STEP = 0.2
        const val KEYBOARD_TOP = 120
        const val KEY_TOP = 122
        const val KEY_LEFT = 4
        val KEYS = listOf(3 to 0, 6 to 1, 1 to 2, 8 to 0, 4 to 3, 2 to 1, 7 to 2, 0 to 0)
    }
}
