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
        assertEquals(ZoomCause.ACTIVITY, zoom.cause)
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
    fun aCaretBlinkingInTheFieldAfterTypingDoesNotHoldTheZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 0.6)
        val opened = detector.openKeyboard(screen, 0.6)
        detector.hold(screen, opened, opened + 2 * STEP)
        val typed = detector.type(screen, opened + 2 * STEP, 8, 12, 63, keyboard = true)
        times(typed, 12.0).forEach { time ->
            val shown = ((time - typed) / CARET_BLINK).toInt() % 2 == 0
            screen.fill(60, 63, 2, 8, if (shown) 30 else 250)
            detector.add(screen.frame(time))
        }

        val zoom = detector.suggestions(12.0).single()

        assertTrue("${zoom.end}", zoom.end < typed + 2.0)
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
    fun typingASearchZoomsOnTheFieldWhileTheResultsChangeBelow() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        var time = 1.0
        repeat(8) { index ->
            screen.fill(12 + index * 6, 63, 4, 8, 30)
            for (line in listOf(index % 6, (index + 3) % 6)) {
                screen.fill(2, 90 + line * 12, 86, 6, 235)
                screen.fill(4, 90 + line * 12, 20 + (index * 7 + line * 13) % 64, 6, 60)
            }
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 6.0)

        val suggestions = detector.suggestions(6.0)

        assertEquals(1, suggestions.size)
        suggestions.single().focusesOn(10, 60, 70, 14, screen)
    }

    @Test
    fun typingZoomsOnTheFieldRatherThanResultsRedrawnBelowIt() {
        val screen = Screen()
        val widths = listOf(70, 20, 45)
        fun results(index: Int) {
            for (line in 0 until 3) {
                val width = widths[(line + index) % 3]
                screen.fill(2, 90 + line * 12, 86, 6, 235)
                screen.fill(if (index % 2 == 0) 4 else 86 - width, 90 + line * 12, width, 6, 60)
            }
        }
        results(0)
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        var time = 1.0
        repeat(8) { index ->
            screen.fill(12 + index * 6, 63, 4, 8, 30)
            results(index + 1)
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 6.0)

        val suggestions = detector.suggestions(6.0)

        assertEquals(1, suggestions.size)
        suggestions.single().focusesOn(10, 60, 70, 14, screen)
    }

    @Test
    fun statusBarIconsChangingSuggestNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        var time = 1.0
        repeat(8) { index ->
            screen.fill(4 + index * 6, 2, 4, 6, 200)
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 6.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(6.0))
    }

    @Test
    fun aNewPageStillAnimatingAfterATransitionSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        screen.fill(0, 0, screen.width, screen.height, 20)
        detector.hold(screen, 1.0, 1.2)
        var time = 1.2
        repeat(6) { index ->
            screen.fill(36 + index * 3, 90, 3, 12, 200)
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 6.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(6.0))
    }

    @Test
    fun theSuggestionStripOfAKeyboardWithGapsBetweenItsKeysSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        for (column in 0 until 9) {
            screen.fill(1 + column * 9, 106, 8, 6, 110)
            for (row in 0 until 4) screen.fill(1 + column * 9, KEY_TOP + row * 20, 8, 16, 110)
        }
        detector.hold(screen, 1.0, 2.0)
        var time = 2.0
        repeat(8) { index ->
            screen.fill(30 + index * 5, 107, 4, 4, 30)
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 7.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(7.0))
    }

    @Test
    fun aPageRedrawnAcrossTheScreenSettlesBeforeAZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        for (y in
            listOf(
                20,
                31,
                41,
                52,
                62,
                73,
                83,
                94,
                104,
                115,
                125,
                136,
                146,
                157,
                167,
                178,
                188,
            )) screen.fill(4, y, 82, 2, 120)
        detector.hold(screen, 1.0, 1.2)
        var time = 1.2
        repeat(6) { index ->
            screen.fill(12 + index * 6, 64, 4, 8, 30)
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 6.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(6.0))
    }

    @Test
    fun resultsRedrawnThinlyAcrossTheScreenDoNotInterruptTyping() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        var time = 1.0
        repeat(10) { index ->
            screen.fill(12 + index * 6, 63, 4, 8, 30)
            if (index == 4) {
                listOf(20, 31, 41, 52, 83, 94, 104, 115, 125, 136, 146, 157, 167, 178, 188)
                    .forEachIndexed { line, y ->
                        screen.fill(if (line % 2 == 0) 4 else 46, y, 40, 1, 120)
                    }
            }
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 7.0)

        val suggestions = detector.suggestions(7.0)

        assertEquals(1, suggestions.size)
        assertTrue("${suggestions.single().end}", suggestions.single().end >= time)
    }

    @Test
    fun twoChangesAloneSuggestNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        screen.fill(12, 63, 4, 8, 30)
        detector.hold(screen, 1.0, 1.6)
        screen.fill(18, 63, 4, 8, 30)
        detector.hold(screen, 1.6, 6.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(6.0))
    }

    @Test
    fun typingThatReachesABriefChangeNearbyStaysWithTheField() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        var time = 1.0
        repeat(10) { index ->
            if (index < 4) screen.fill(50 + index * 8, 40, 8, 16, 30)
            screen.fill(12 + index * 6, 63, 4, 8, 30)
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 7.0)

        val suggestions = detector.suggestions(7.0)

        assertEquals(1, suggestions.size)
        suggestions.single().focusesOn(10, 60, 70, 14, screen)
    }

    @Test
    fun twoStripsMeetingAtACornerNeverZoomOnTheEmptySpaceBetween() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        var time = 1.0
        repeat(10) { index ->
            if (index % 2 == 0) screen.fill(80, 40 + index * 8, 3, 16, 30)
            else screen.fill(76 - index * 6, 120, 12, 3, 30)
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 7.0)

        for (suggestion in detector.suggestions(7.0)) {
            val onStrip =
                suggestion.x * screen.width in 78.0..86.0 ||
                    suggestion.y * screen.height in 116.0..126.0
            assertTrue("${suggestion.x},${suggestion.y}", onStrip)
        }
    }

    @Test
    fun changesHoppingAroundTheScreenSuggestNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        var time = 1.0
        for ((x, y) in listOf(10 to 40, 55 to 130, 15 to 100, 60 to 45, 20 to 135, 50 to 80)) {
            screen.fill(x, y, 12, 8, 30)
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 6.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(6.0))
    }

    @Test
    fun changesInManyPlacesAtOnceSuggestNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        var time = 1.0
        repeat(6) { index ->
            screen.fill(10 + index * 4, 30, 4, 10, 30)
            for ((x, y) in listOf(60 to 30, 10 to 100, 60 to 100, 10 to 170, 60 to 170)) {
                screen.fill(x + index * 4, y, 4, 4, 30)
            }
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 6.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(6.0))
    }

    @Test
    fun aMomentaryBreakWhileTypingKeepsOneZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 1.0)
        val typed = detector.type(screen, 1.0, 5, 12, 63)
        screen.fill(0, 80, screen.width, 120, 200)
        detector.add(screen.frame(typed))
        val resumed = detector.type(screen, typed + STEP, 5, 42, 63)
        detector.hold(screen, resumed, 7.0)

        val suggestions = detector.suggestions(7.0)

        assertEquals(1, suggestions.size)
        suggestions.single().focusesOn(10, 60, 70, 14, screen)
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
        detector.hold(screen, 3.0, 4.6)
        val second = detector.type(screen, 4.6, 8, 12, 153)
        detector.hold(screen, second, 9.0)

        val suggestions = detector.suggestions(9.0)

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

    private fun ZoomDetector.openPage(screen: Screen, from: Double, until: Double) {
        screen.fill(0, 0, screen.width, screen.height, 20)
        screen.fill(10, 150, 70, 14, 90)
        hold(screen, from, until)
    }

    @Test
    fun aTapThatOpensAPageZoomsOnWhatWasTapped() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 2.0)
        screen.fill(0, 88, screen.width, 14, 200)
        detector.hold(screen, 2.0, 2.4)
        detector.openPage(screen, 2.4, 6.0)

        val suggestions = detector.suggestions(6.0)

        assertEquals(1, suggestions.size)
        val zoom = suggestions.single()
        assertTrue(zoom.suggested)
        assertEquals(ZoomCause.TAP, zoom.cause)
        assertTrue("${zoom.start}", zoom.start <= 2.0 - StudioLayout.ZOOM_RAMP)
        assertTrue("${zoom.end}", zoom.end >= 2.4 && zoom.end <= 4.0)
        assertTrue("${zoom.amount}", zoom.amount in 1.5..2.0)
        zoom.focusesOn(0, 88, screen.width, 14, screen)
    }

    @Test
    fun aTapOnASmallButtonZoomsCloserThanATapOnARow() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 2.0)
        screen.fill(60, 30, 16, 16, 150)
        detector.hold(screen, 2.0, 2.2)
        detector.openPage(screen, 2.2, 6.0)

        val zoom = detector.suggestions(6.0).single()

        assertEquals(2.0, zoom.amount, 1e-9)
        zoom.focusesOn(60, 30, 16, 16, screen)
    }

    private fun zoomsAfterTapping(cap: CapInPicture): List<ZoomSegment> {
        val screen = Screen()
        val detector = ZoomDetector(cap, duration = 6.0)
        detector.hold(screen, 0.0, 2.0)
        screen.fill(60, 30, 16, 16, 150)
        detector.hold(screen, 2.0, 2.2)
        detector.openPage(screen, 2.2, 6.0)
        return detector.suggestions(6.0)
    }

    @Test
    fun aTapOnCapsOwnControlsSuggestsNoZoom() {
        val controls = PictureArea(0.6, 0.1, 1.0, 0.3)

        assertEquals(1, zoomsAfterTapping(CapInPicture()).size)
        assertTrue(
            zoomsAfterTapping(CapInPicture(controls = listOf(ControlsSpan(1.8, 2.1, controls))))
                .isEmpty()
        )
        assertEquals(
            1,
            zoomsAfterTapping(CapInPicture(controls = listOf(ControlsSpan(4.0, 6.0, controls))))
                .size,
        )
    }

    @Test
    fun aTapInCapItselfSuggestsNoZoomUnlessCapIsWhatIsBeingShown() {
        assertTrue(zoomsAfterTapping(CapInPicture(screens = listOf(EditRange(0.0, 2.3)))).isEmpty())
        assertEquals(
            1,
            zoomsAfterTapping(CapInPicture(screens = listOf(EditRange(0.0, 6.0)))).size,
        )
    }

    @Test
    fun typingBesideCapsControlsStillZooms() {
        val screen = Screen()
        val dial = ControlsSpan(0.0, 6.0, PictureArea(0.8, 0.8, 1.0, 0.95))
        val detector = ZoomDetector(CapInPicture(controls = listOf(dial)), duration = 6.0)
        detector.hold(screen, 0.0, 1.0)
        val end = detector.type(screen, 1.0, 12, 14, 62)
        detector.hold(screen, end, 6.0)

        assertEquals(1, detector.suggestions(6.0).size)
    }

    @Test
    fun aTimerTickingBeforeAPageChangeSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        var time = 0.0
        for (second in 0 until 5) {
            screen.fill(40, 170, 12, 8, if (second % 2 == 0) 30 else 235)
            detector.hold(screen, time, time + 1.0)
            time += 1.0
        }
        screen.fill(40, 170, 12, 8, 30)
        detector.hold(screen, time, time + 0.2)
        detector.openPage(screen, time + 0.2, time + 4.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(time + 4.0))
    }

    @Test
    fun aPressThatFadesWithoutAPageChangeSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 2.0)
        screen.fill(0, 88, screen.width, 14, 200)
        detector.hold(screen, 2.0, 2.4)
        screen.fill(0, 88, screen.width, 14, 235)
        for (line in 0 until 6) screen.fill(10, 90 + line * 12, 30 + line * 7 % 40, 6, 120)
        detector.hold(screen, 2.4, 6.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(6.0))
    }

    @Test
    fun anEdgeSwipeBackSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 2.0)
        screen.fill(screen.width - 6, 120, 6, 12, 120)
        detector.hold(screen, 2.0, 2.2)
        detector.openPage(screen, 2.2, 6.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(6.0))
    }

    @Test
    fun aTapStillZoomsWhenTheNextPageSlidesIn() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 2.0)
        screen.fill(0, 88, screen.width, 14, 200)
        detector.hold(screen, 2.0, 2.4)
        val shift = 24
        for (row in 0 until screen.height) {
            val start = row * screen.width
            System.arraycopy(
                screen.pixels,
                start,
                screen.pixels,
                start + shift,
                screen.width - shift,
            )
            screen.fill(0, row, shift, 1, 20)
        }
        detector.hold(screen, 2.4, 2.6)
        detector.openPage(screen, 2.6, 6.0)

        val zoom = detector.suggestions(6.0).single()

        zoom.focusesOn(0, 88, screen.width, 14, screen)
    }

    @Test
    fun aPressBeforeAScrollSuggestsNoZoom() {
        val screen = Screen()
        val detector = ZoomDetector()
        detector.hold(screen, 0.0, 2.0)
        screen.fill(0, 88, screen.width, 14, 200)
        var time = 2.0
        detector.add(screen.frame(time))
        time += STEP
        for (offset in 1 until 12) {
            for (row in 96 until 176) {
                val line = (row + offset * 12) / 10
                val inked = (row + offset * 12) % 10 in 2..7
                screen.fill(0, row, screen.width, 1, 235)
                if (inked) screen.fill(8, row, 12 + line * 37 % 30, 1, 40 + line * 53 % 150)
            }
            detector.add(screen.frame(time))
            time += STEP
        }
        detector.hold(screen, time, 7.0)

        assertEquals(emptyList<ZoomSegment>(), detector.suggestions(7.0))
    }

    private companion object {
        const val STEP = 0.2
        const val CARET_BLINK = 0.5
        const val KEYBOARD_TOP = 120
        const val KEY_TOP = 122
        const val KEY_LEFT = 4
        val KEYS = listOf(3 to 0, 6 to 1, 1 to 2, 8 to 0, 4 to 3, 2 to 1, 7 to 2, 0 to 0)
    }
}
