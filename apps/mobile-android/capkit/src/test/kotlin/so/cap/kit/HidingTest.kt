package so.cap.kit

import kotlin.math.roundToLong
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class HidingTest {
    private val box = HideBox(0.1, 0.4, 0.8, 0.05)
    private val project =
        StudioProject(
            id = "p1",
            title = "Studio Recording",
            createdAt = 0,
            recording = StudioRecording(20.0, StudioTrack(1080, 2400)),
        )

    private fun area(vararg keys: HideKey, start: Double = 0.0, end: Double = 20.0) =
        HiddenArea("a", start, end, keys.toList())

    private fun placed(time: Double, y: Double) = HideKey(time, box.copy(y = y), placed = true)

    private fun found(time: Double, y: Double) = HideKey(time, box.copy(y = y))

    private val samples =
        SampleTimes(LongArray(4_001) { it * 5_000L }, BooleanArray(4_001) { true })

    /** What an export covers on the recorded picture it shows at [output]. */
    private fun StudioProject.boxesAt(output: Double): List<HideBox> {
        val shown =
            ExportPlan(timeline, samples).frames().last {
                it.outputUs <= (output * 1_000_000).roundToLong()
            }
        val time = samples.times[shown.screen] / 1_000_000.0
        return Hiding.covers(hidden, time, time).map { it.box }
    }

    @Test
    fun aProjectSavedBeforeHidingExistedOpensWithNothingHidden() {
        val text = CapJson.json.encodeToString(StudioProject.serializer(), project)
        val old = text.replace(",\"hidden\":[]", "")
        assertFalse("hidden" in old)
        assertEquals(project, CapJson.json.decodeFromString(StudioProject.serializer(), old))
    }

    @Test
    fun roundTripsThroughJson() {
        val hidden =
            project.hiding(
                area(placed(2.0, 0.4), found(3.0, 0.2))
                    .copy(
                        style = HideStyle.SOLID,
                        color = Rgb(1, 2, 3),
                        followed = EditRange(2.0, 20.0),
                        lost = listOf(EditRange(5.0, 6.0)),
                    )
            )
        val text = CapJson.json.encodeToString(StudioProject.serializer(), hidden)
        assertEquals(hidden, CapJson.json.decodeFromString(StudioProject.serializer(), text))
    }

    @Test
    fun movesInAStraightLineBetweenKeysAndHoldsOutsideThem() {
        val area = area(placed(2.0, 0.4), found(4.0, 0.2))
        assertEquals(0.4, area.boxAt(0.0).y, 1e-9)
        assertEquals(0.4, area.boxAt(2.0).y, 1e-9)
        assertEquals(0.3, area.boxAt(3.0).y, 1e-9)
        assertEquals(0.2, area.boxAt(4.0).y, 1e-9)
        assertEquals(0.2, area.boxAt(19.0).y, 1e-9)
    }

    @Test
    fun aCoverSpansEverythingTheAreaTouchesInTheMeantime() {
        val area = area(placed(2.0, 0.4), found(2.1, 0.1), found(2.2, 0.4))
        val cover = area.coverOver(1.9, 2.3)!!
        assertEquals(0.1, cover.y, 1e-9)
        assertEquals(0.45, cover.bottom, 1e-9)
    }

    @Test
    fun nothingIsHiddenBeforeTheStartOrAfterTheEnd() {
        val hidden = project.hiding(area(placed(5.0, 0.4), start = 5.0, end = 8.0))
        assertTrue(hidden.boxesAt(4.9).isEmpty())
        assertEquals(1, hidden.boxesAt(5.0).size)
        assertEquals(1, hidden.boxesAt(8.0).size)
        assertTrue(hidden.boxesAt(8.1).isEmpty())
    }

    @Test
    fun anAreaStaysOnTheSameFramesWhenAnEarlierPartIsCutOut() {
        val hidden =
            project
                .hiding(area(placed(10.0, 0.4), found(12.0, 0.2), start = 10.0, end = 12.0))
                .cutting(listOf(EditRange(2.0, 7.0)))
        assertTrue(hidden.boxesAt(4.9).isEmpty())
        assertEquals(0.3, hidden.boxesAt(6.0).single().y, 0.001)
        assertTrue(hidden.boxesAt(7.1).isEmpty())
    }

    @Test
    fun anAreaAcrossACutJumpsWithTheContentOnTheFirstFrameAfterTheJoin() {
        val hidden =
            project
                .hiding(area(placed(4.0, 0.8), found(10.0, 0.2)))
                .cutting(listOf(EditRange(5.0, 9.0)))
        assertEquals(0.71, hidden.boxesAt(4.9).single().y, 0.001)
        assertEquals(0.29, hidden.boxesAt(5.1).single().y, 0.001)
        assertEquals(0.7, hidden.boxesAt(4.999999).single().y, 0.001)
        assertEquals(0.3, hidden.boxesAt(5.0).single().y, 0.001)
    }

    @Test
    fun aThingHiddenOnOneSideOfACutIsHiddenOnExactlyThatSide() {
        val hidden =
            project
                .hiding(area(placed(2.0, 0.4), start = 2.0, end = 5.0))
                .cutting(listOf(EditRange(5.0, 9.0)))
        assertEquals(1, hidden.boxesAt(4.999999).size)
        assertTrue(hidden.boxesAt(5.0).isEmpty())
    }

    @Test
    fun aRecordingWithSomethingHiddenIsNeverCopiedAsItIs() {
        val plain =
            project.copy(
                background = BackgroundConfiguration(padding = 0.0, rounding = 0.0),
                zoomSegments = emptyList(),
            )
        assertTrue(plain.leavesPictureAlone)
        assertFalse(plain.hiding(area(placed(2.0, 0.4))).leavesPictureAlone)
    }

    @Test
    fun manyCutsOffTheMillisecondGridStillLandOnTheRecordedFrame() {
        val clips = List(40) { EditRange(it * 0.5 + 0.00033, it * 0.5 + 0.20077) }
        val hidden = project.copy(clips = clips).hiding(area(placed(0.0, 0.0), found(20.0, 1.0)))
        hidden.timeline.outputStarts.forEachIndexed { index, start ->
            assertEquals(index * 0.025, hidden.boxesAt(start + 1e-6).single().y, 0.0001)
        }
    }

    @Test
    fun aBoxOffThePictureCoversNothingAndAPartlyVisibleOneStillCovers() {
        val gone = project.hiding(area(placed(0.0, -0.2)))
        val edge = project.hiding(area(placed(0.0, -0.03)))
        assertTrue(gone.boxesAt(1.0).isEmpty())
        assertEquals(-0.03, edge.boxesAt(1.0).single().y, 1e-9)
    }

    @Test
    fun placingTheBoxAtAnotherTimeDropsOnlyWhatWasFoundAfterIt() {
        val area =
            area(placed(1.0, 0.4), found(3.0, 0.3), found(6.0, 0.2), placed(9.0, 0.1))
                .copy(followed = EditRange(0.0, 20.0), lost = listOf(EditRange(5.0, 6.0)))
        val moved = area.placing(5.0, box.copy(y = 0.7))
        assertEquals(listOf(1.0, 3.0, 5.0, 9.0), moved.keys.map { it.time })
        assertTrue(moved.needsFollowing)
        assertTrue(moved.lost.isEmpty())
    }

    @Test
    fun placingTheBoxAgainAtTheSameMomentReplacesTheKey() {
        val moved = area(placed(1.0, 0.4)).placing(1.005, box.copy(y = 0.6))
        assertEquals(0.6, moved.keys.single().box.y, 1e-9)
    }

    @Test
    fun resizingChangesTheAreaEverywhereAndFollowsItAgain() {
        val area = area(placed(1.0, 0.4), found(3.0, 0.2)).copy(followed = EditRange(0.0, 20.0))
        val now = area.boxAt(2.0)
        val wider = area.resizing(2.0, HideBox.of(0.0, now.y - 0.02, now.right, now.bottom))
        assertEquals(0.0, wider.boxAt(1.0).x, 1e-9)
        assertEquals(0.38, wider.boxAt(1.0).y, 1e-9)
        assertEquals(0.18, wider.boxAt(3.0).y, 1e-9)
        assertEquals(0.25, wider.boxAt(3.0).bottom, 1e-9)
        assertTrue(wider.needsFollowing)
    }

    /** Followed under a header that ends at 0.3, seen whole at 1 s, half at 2 s and not at 3 s. */
    private val underAHeader =
        area(
            placed(1.0, 0.4),
            found(2.0, 0.28).copy(above = 0.3),
            found(3.0, 0.1).copy(above = 1.0, below = 0.0),
        )

    @Test
    fun onlyThePartThatIsNotUnderAHeaderIsCovered() {
        assertTrue(underAHeader.coverOver(1.0, 1.0)!!.covers(underAHeader.boxAt(1.0)))
        val half = underAHeader.coverOver(2.0, 2.0)!!
        assertEquals(0.3, half.y, 1e-9)
        assertEquals(underAHeader.boxAt(2.0).bottom, half.bottom, 1e-9)
        assertNull(underAHeader.coverOver(3.0, 3.0))
        assertTrue(underAHeader.coverOver(1.0, 3.0)!!.covers(underAHeader.boxAt(1.0)))
    }

    @Test
    fun movingOrResizingWhatIsHalfUnderAHeaderKeepsItsWholeSize() {
        val seen = underAHeader.coverOver(2.0, 2.0)!!
        val whole = underAHeader.boxAt(2.0)
        val moved = underAHeader.moving(2.0, seen.copy(y = seen.y + 0.2)).coverOver(2.0, 2.0)!!
        assertEquals(whole.height, moved.height, 1e-9)
        assertEquals(whole.y + 0.2, moved.y, 1e-9)

        val lower = seen.grown(HideInsets(0.0, 0.0, 0.0, 0.05))
        val resized = underAHeader.resizing(2.0, lower)
        assertEquals(whole.height + 0.05, resized.boxAt(1.0).height, 1e-9)
        assertTrue(resized.coverOver(2.0, 2.0)!!.covers(whole))
    }

    @Test
    fun stretchingAnAreaPastWhatWasFollowedAsksForMore() {
        val area =
            area(placed(4.0, 0.4), start = 4.0, end = 8.0).copy(followed = EditRange(4.0, 8.0))
        val hidden = project.hiding(area)
        assertFalse(hidden.trimmingHidden("a", 5.0, 7.0).hidden.single().needsFollowing)
        assertTrue(hidden.trimmingHidden("a", 3.0, 8.0).hidden.single().needsFollowing)
    }

    @Test
    fun anAreaCannotBeTrimmedAwayOrPastTheRecording() {
        val hidden = project.hiding(area(placed(4.0, 0.4), start = 4.0, end = 8.0))
        val short = hidden.trimmingHidden("a", 9.0, 8.0).hidden.single()
        assertEquals(Hiding.MIN_LENGTH, short.end - short.start, 1e-9)
        val long = hidden.trimmingHidden("a", -3.0, 90.0).hidden.single()
        assertEquals(0.0, long.start, 0.0)
        assertEquals(20.0, long.end, 0.0)
        val last = hidden.trimmingHidden("a", 30.0, 31.0).hidden.single()
        assertEquals(20.0, last.end, 1e-9)
    }

    @Test
    fun aBoxDraggedPastAnEdgeComesBackWhole() {
        assertEquals(HideBox(0.0, 0.95, 0.8, 0.05), box.copy(x = -0.3, y = 1.4).inside())
        assertEquals(0.0, HideBox(0.4, 0.2, 1.3, 0.1).inside().x, 0.0)
    }

    @Test
    fun followingKeepsHandPlacedKeysOverWhatItFoundThere() {
        val area = area(placed(1.0, 0.4))
        val path =
            HidePath(listOf(found(1.004, 0.41), found(2.0, 0.3)), listOf(EditRange(3.0, 4.0)))
        val next = area.following(EditRange(0.0, 20.0), path)
        assertEquals(listOf(1.0, 2.0), next.keys.map { it.time })
        assertTrue(next.keys.first().placed)
        assertEquals(1, next.lost.size)
    }

    @Test
    fun aPathForAnEarlierPlacementNoLongerFits() {
        val asked = area(placed(1.0, 0.4))
        assertTrue(asked.following(EditRange(0.0, 20.0), HidePath(emptyList())).matches(asked))
        assertFalse(asked.placing(6.0, box).matches(asked))
        assertNull(asked.coverOver(21.0, 22.0))
    }
}
