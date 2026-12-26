package so.cap.kit

import kotlin.math.abs
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.double
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class EditingTest {
    private val cut: EditTimeline
        get() = EditTimeline(60.0).splitting(10.0)!!.splitting(30.0)!!.deleting(1)!!

    @Test
    fun startsAsTheWholeVideo() {
        val timeline = EditTimeline(60.0)
        assertEquals(listOf(EditRange(0.0, 60.0)), timeline.clips)
        assertTrue(timeline.isUnchanged)
        assertEquals(60.0, timeline.outputDuration, 0.0)
    }

    @Test
    fun splitsAtThePlayheadAndRefusesSlivers() {
        val timeline = EditTimeline(60.0)
        val split = timeline.splitting(atOutput = 20.0)!!
        assertEquals(listOf(EditRange(0.0, 20.0), EditRange(20.0, 60.0)), split.clips)
        assertEquals(60.0, split.outputDuration, 0.0)
        assertNull(timeline.splitting(atOutput = 0.05))
        assertNull(timeline.splitting(atOutput = 59.95))
        assertNull(split.splitting(atOutput = 20.05))
    }

    @Test
    fun deletesAClipButNeverTheLastOne() {
        val split = EditTimeline(60.0).splitting(atOutput = 20.0)!!
        val deleted = split.deleting(clipAt = 0)!!
        assertEquals(listOf(EditRange(20.0, 60.0)), deleted.clips)
        assertEquals(40.0, deleted.outputDuration, 0.0)
        assertFalse(deleted.isUnchanged)
        assertNull(deleted.deleting(clipAt = 0))
        assertNull(split.deleting(clipAt = 5))
    }

    @Test
    fun mapsOutputAndSourceTimeAcrossCuts() {
        val timeline = cut
        assertEquals(listOf(EditRange(0.0, 10.0), EditRange(30.0, 60.0)), timeline.clips)
        assertEquals(40.0, timeline.outputDuration, 0.0)
        assertEquals(5.0, timeline.sourceTime(forOutput = 5.0), 0.0)
        assertEquals(35.0, timeline.sourceTime(forOutput = 15.0), 0.0)
        assertEquals(60.0, timeline.sourceTime(forOutput = 100.0), 0.0)
        assertEquals(15.0, timeline.outputTime(forSource = 35.0), 0.0)
        assertEquals(10.0, timeline.outputTime(forSource = 20.0), 0.0)
        assertEquals(listOf(0.0, 10.0), timeline.outputStarts)
        assertEquals(1, timeline.clipIndex(containingSource = 35.0))
        assertNull(timeline.clipIndex(containingSource = 20.0))
        assertEquals(listOf(EditRange(10.0, 30.0)), timeline.removedRanges)
        assertTrue(EditTimeline(60.0).removedRanges.isEmpty())
        assertEquals(
            listOf(EditRange(10.0, 30.0), EditRange(50.0, 60.0)),
            timeline.trimmingEnd(clipAt = 1, end = 50.0).removedRanges,
        )
    }

    @Test
    fun trimsStayInsideTheirNeighboursAndKeepAMinimumLength() {
        val timeline = cut
        assertEquals(10.0, timeline.trimmingStart(clipAt = 1, start = 2.0).clips[1].start, 0.0)
        assertEquals(25.0, timeline.trimmingStart(clipAt = 1, start = 25.0).clips[1].start, 0.0)
        assertEquals(30.0, timeline.trimmingEnd(clipAt = 0, end = 50.0).clips[0].end, 0.0)
        val squeezed = timeline.trimmingEnd(clipAt = 0, end = 0.0)
        assertTrue(abs(squeezed.clips[0].duration - EditTimeline.MINIMUM_CLIP) < 1e-9)
        assertEquals(60.0, timeline.trimmingEnd(clipAt = 1, end = 999.0).clips[1].end, 0.0)
        assertEquals(10.0, timeline.earliestStart(ofClipAt = 1), 0.0)
        assertEquals(30.0, timeline.latestEnd(ofClipAt = 0), 0.0)
    }

    @Test
    fun knowsWhenAnEditPlaysTheSame() {
        val whole = EditTimeline(60.0)
        val split = whole.splitting(atOutput = 20.0)!!.splitting(atOutput = 40.0)!!
        assertTrue(split.playsSame(whole))
        val deleted = split.deleting(clipAt = 1)!!
        assertFalse(deleted.playsSame(whole))
        assertFalse(split.trimmingEnd(clipAt = 0, end = 19.0).playsSame(whole))
    }

    @Test
    fun normalizesRangesFromAnywhere() {
        val timeline =
            EditTimeline(
                sourceDuration = 30.0,
                clips =
                    listOf(
                        EditRange(20.0, 40.0),
                        EditRange(-5.0, 5.0),
                        EditRange(4.0, 8.0),
                        EditRange(10.0, 10.05),
                    ),
            )
        assertEquals(listOf(EditRange(0.0, 8.0), EditRange(20.0, 30.0)), timeline.clips)
    }

    @Serializable private class Body(val sourceDuration: Double, val keepRanges: List<EditRange>)

    @Test
    fun encodesTheBodyTheServerExpects() {
        val timeline = EditTimeline(12.5).splitting(atOutput = 2.5)!!.deleting(clipAt = 0)!!
        val body = Body(timeline.sourceDuration, timeline.keepRanges)
        val expected = buildJsonObject {
            put("sourceDuration", 12.5)
            put(
                "keepRanges",
                buildJsonArray {
                    add(
                        buildJsonObject {
                            put("start", 2.5)
                            put("end", 12.5)
                        }
                    )
                },
            )
        }
        assertEquals(expected, json(CapJson.json.encodeToString(Body.serializer(), body)))
    }

    @Test
    fun decodesEditStateAndUnknownStatuses() {
        val state =
            CapJson.json.decodeFromString<CapEditState>(
                """{"status":"pro_required","duration":61.2,"hasEdits":true}"""
            )
        assertEquals(CapEditState.Status.PRO_REQUIRED, state.status)
        assertEquals(61.2, state.duration, 0.0)
        assertTrue(state.hasEdits)
        val unknown =
            CapJson.json.decodeFromString<CapEditState>(
                """{"status":"later","duration":1,"hasEdits":false}"""
            )
        assertEquals(CapEditState.Status.NOT_EDITABLE, unknown.status)
    }

    @Test
    fun decodesEveryStatusTheServerSendsAndRefusesLooseTypes() {
        val statuses =
            mapOf(
                "available" to CapEditState.Status.AVAILABLE,
                "pro_required" to CapEditState.Status.PRO_REQUIRED,
                "not_editable" to CapEditState.Status.NOT_EDITABLE,
                "busy" to CapEditState.Status.BUSY,
            )
        for ((raw, status) in statuses) {
            val text = """{"status":"$raw","duration":0,"hasEdits":false}"""
            val state = CapJson.json.decodeFromString<CapEditState>(text)
            assertEquals(CapEditState(status, 0.0, false), state)
        }
        assertEquals(statuses.keys.toList(), CapEditState.Status.entries.map { it.rawValue })
        val loose =
            listOf(
                """{"status":"busy","duration":"61.2","hasEdits":true}""",
                """{"status":"busy","duration":61.2,"hasEdits":"true"}""",
                """{"status":"busy","duration":null,"hasEdits":true}""",
                """{"status":"busy","hasEdits":true}""",
                """{"status":"busy","duration":61.2}""",
                """{"duration":61.2,"hasEdits":true}""",
                """{"status":7,"duration":61.2,"hasEdits":true}""",
            )
        for (text in loose) {
            assertThrows(text, SerializationException::class.java) {
                CapJson.json.decodeFromString<CapEditState>(text)
            }
        }
    }

    @Test
    fun rangesEncodeAsStartThenEndAndDecodeBack() {
        val range = EditRange(2.5, 12.5)
        val text = CapJson.json.encodeToString(EditRange.serializer(), range)
        assertEquals("""{"start":2.5,"end":12.5}""", text)
        assertEquals(range, CapJson.json.decodeFromString<EditRange>(text))
        assertEquals(10.0, range.duration, 0.0)
        val whole = CapJson.json.encodeToString(EditRange.serializer(), EditRange(0.0, 60.0))
        val decoded = json(whole)
        assertEquals(0.0, decoded.jsonObject["start"]!!.jsonPrimitive.double, 0.0)
        assertEquals(60.0, decoded.jsonObject["end"]!!.jsonPrimitive.double, 0.0)
    }

    @Test
    fun aSourceWithNoLengthHasNoClips() {
        for (duration in listOf(0.0, -0.0, -5.0, Double.NaN, Double.NEGATIVE_INFINITY)) {
            val timeline = EditTimeline(duration)
            val label = duration.toString()
            assertEquals(label, 0.0, timeline.sourceDuration, 0.0)
            assertTrue(label, timeline.clips.isEmpty())
            assertFalse(label, timeline.isUnchanged)
            assertEquals(label, 0.0, timeline.outputDuration, 0.0)
            assertNull(label, timeline.locate(output = 0.0))
            assertEquals(label, 0.0, timeline.sourceTime(forOutput = 3.0), 0.0)
            assertEquals(label, 0.0, timeline.outputTime(forSource = 3.0), 0.0)
            assertNull(label, timeline.splitting(atOutput = 0.0))
            assertNull(label, timeline.deleting(clipAt = 0))
            assertSame(label, timeline, timeline.trimmingStart(clipAt = 0, start = 1.0))
            assertSame(label, timeline, timeline.trimmingEnd(clipAt = 0, end = 1.0))
            assertTrue(label, timeline.removedRanges.isEmpty())
            assertTrue(label, timeline.outputStarts.isEmpty())
            assertTrue(label, EditTimeline(duration, listOf(EditRange(0.0, 5.0))).clips.isEmpty())
        }
    }

    @Test
    fun splitsExactlyAtTheMinimumAndRefusesAnythingUnderIt() {
        val minute = EditTimeline(60.0)
        assertEquals(
            listOf(EditRange(0.0, 0.1), EditRange(0.1, 60.0)),
            minute.splitting(atOutput = 0.1)!!.clips,
        )
        assertNull(minute.splitting(atOutput = Math.nextDown(0.1)))
        assertEquals(
            listOf(EditRange(0.0, 59.9), EditRange(59.9, 60.0)),
            minute.splitting(atOutput = 59.9)!!.clips,
        )
        assertNull(minute.splitting(atOutput = Math.nextUp(59.9)))
        assertEquals(
            listOf(EditRange(0.0, 0.1), EditRange(0.1, 0.2)),
            EditTimeline(0.2).splitting(atOutput = 0.1)!!.clips,
        )
        assertTrue(0.3 - 0.2 < EditTimeline.MINIMUM_CLIP)
        assertNull(EditTimeline(0.3).splitting(atOutput = 0.2))
        assertEquals(
            listOf(EditRange(0.0, 0.1), EditRange(0.1, 0.3)),
            EditTimeline(0.3).splitting(atOutput = 0.1)!!.clips,
        )
        assertNull(minute.splitting(atOutput = 0.0))
        assertNull(minute.splitting(atOutput = 60.0))
        assertNull(minute.splitting(atOutput = -3.0))
        assertNull(minute.splitting(atOutput = 300.0))
        assertNull(minute.splitting(atOutput = Double.NaN))
    }

    @Test
    fun splitsTheClipUnderThePlayheadAndKeepsTheOthers() {
        val split = cut.splitting(atOutput = 25.0)!!
        assertEquals(
            listOf(EditRange(0.0, 10.0), EditRange(30.0, 45.0), EditRange(45.0, 60.0)),
            split.clips,
        )
        assertEquals(60.0, split.sourceDuration, 0.0)
        assertEquals(
            listOf(EditRange(0.0, 4.0), EditRange(4.0, 10.0), EditRange(30.0, 60.0)),
            cut.splitting(atOutput = 4.0)!!.clips,
        )
        assertNull(cut.splitting(atOutput = 10.0))
        assertNull(cut.splitting(atOutput = 9.95))
        assertNull(cut.splitting(atOutput = 10.05))
    }

    @Test
    fun deletesOnlyTheClipAsked() {
        val three = EditTimeline(60.0).splitting(atOutput = 10.0)!!.splitting(atOutput = 30.0)!!
        assertEquals(
            listOf(EditRange(10.0, 30.0), EditRange(30.0, 60.0)),
            three.deleting(clipAt = 0)!!.clips,
        )
        assertEquals(
            listOf(EditRange(0.0, 10.0), EditRange(10.0, 30.0)),
            three.deleting(clipAt = 2)!!.clips,
        )
        assertEquals(60.0, three.deleting(clipAt = 2)!!.sourceDuration, 0.0)
        assertNull(three.deleting(clipAt = 3))
        assertNull(three.deleting(clipAt = -1))
        assertNull(EditTimeline(60.0).deleting(clipAt = 0))
    }

    @Test
    fun locatesOutputTimesOnClipBoundaries() {
        val timeline = cut
        assertEquals(EditTimeline.Location(0, 0.0), timeline.locate(output = -4.0))
        assertEquals(EditTimeline.Location(0, 0.0), timeline.locate(output = Double.NaN))
        assertEquals(
            EditTimeline.Location(0, Math.nextDown(10.0)),
            timeline.locate(Math.nextDown(10.0)),
        )
        assertEquals(EditTimeline.Location(1, 0.0), timeline.locate(output = 10.0))
        assertEquals(30.0, timeline.sourceTime(forOutput = 10.0), 0.0)
        assertEquals(EditTimeline.Location(1, 30.0), timeline.locate(output = 40.0))
        assertEquals(EditTimeline.Location(1, 30.0), timeline.locate(output = 41.0))
        assertEquals(
            EditTimeline.Location(1, 30.0),
            timeline.locate(output = Double.POSITIVE_INFINITY),
        )
        assertEquals(0.0, timeline.sourceTime(forOutput = -4.0), 0.0)
        assertEquals(EditTimeline.Location(0, 60.0), EditTimeline(60.0).locate(output = 60.0))
    }

    @Test
    fun mapsSourceTimesOutsideTheKeptClips() {
        val timeline = EditTimeline(60.0, listOf(EditRange(5.0, 10.0), EditRange(30.0, 50.0)))
        assertEquals(0.0, timeline.outputTime(forSource = 2.0), 0.0)
        assertEquals(0.0, timeline.outputTime(forSource = 5.0), 0.0)
        assertEquals(5.0, timeline.outputTime(forSource = 10.0), 0.0)
        assertEquals(5.0, timeline.outputTime(forSource = 29.0), 0.0)
        assertEquals(5.0, timeline.outputTime(forSource = 30.0), 0.0)
        assertEquals(25.0, timeline.outputTime(forSource = 50.0), 0.0)
        assertEquals(25.0, timeline.outputTime(forSource = 55.0), 0.0)
        assertEquals(25.0, timeline.outputTime(forSource = Double.NaN), 0.0)
        assertEquals(listOf(0.0, 5.0), timeline.outputStarts)
        assertEquals(0, timeline.clipIndex(containingSource = 5.0))
        assertEquals(0, timeline.clipIndex(containingSource = 10.0))
        assertEquals(1, timeline.clipIndex(containingSource = 50.0))
        assertNull(timeline.clipIndex(containingSource = Math.nextUp(50.0)))
        assertNull(timeline.clipIndex(containingSource = Math.nextDown(5.0)))
        assertNull(timeline.clipIndex(containingSource = Double.NaN))
        val adjoining = EditTimeline(60.0).splitting(atOutput = 20.0)!!
        assertEquals(0, adjoining.clipIndex(containingSource = 20.0))
        assertEquals(20.0, adjoining.outputTime(forSource = 20.0), 0.0)
        assertEquals(
            listOf(EditRange(0.0, 5.0), EditRange(10.0, 30.0), EditRange(50.0, 60.0)),
            timeline.removedRanges,
        )
    }

    @Test
    fun addsOutputAndSourceInTheOrderIOSDoes() {
        val timeline = EditTimeline(60.0, listOf(EditRange(0.0, 0.1), EditRange(0.2, 60.0)))
        assertEquals(listOf(0.0, 0.1), timeline.outputStarts)
        assertEquals(0.8, timeline.outputTime(forSource = 0.9), 0.0)
        assertNotEquals(0.1 + (0.9 - 0.2), timeline.outputTime(forSource = 0.9), 0.0)
        assertEquals(0.10000000000000003, timeline.outputTime(forSource = 0.2), 0.0)
        assertEquals(0.1, timeline.outputTime(forSource = Math.nextDown(0.2)), 0.0)
        val ending = EditTimeline(60.0, listOf(EditRange(0.0, 0.1), EditRange(0.2, 0.9)))
        assertEquals(0.8, ending.outputTime(forSource = 0.9), 0.0)
        assertEquals(0.7999999999999999, ending.outputDuration, 0.0)
        assertEquals(0.7999999999999999, ending.outputTime(forSource = 1.0), 0.0)
    }

    @Test
    fun locatesAPlayheadPastTheEndWithTheRoundingIOSHas() {
        val short = EditTimeline(60.0, listOf(EditRange(0.0, 0.1), EditRange(0.4, 0.6)))
        assertEquals(0.29999999999999993, short.outputDuration, 0.0)
        assertEquals(0.19999999999999996, short.clips[1].duration, 0.0)
        assertEquals(EditTimeline.Location(1, 0.19999999999999993), short.locate(output = 1000.0))
        val long = EditTimeline(60.0, listOf(EditRange(0.0, 0.1), EditRange(0.2, 0.4)))
        assertEquals(0.30000000000000004, long.outputDuration, 0.0)
        assertEquals(EditTimeline.Location(1, 0.2), long.locate(output = 1000.0))
        assertEquals(0.4, long.sourceTime(forOutput = 1000.0), 0.0)
    }

    @Test
    fun aSplitMeasuresTheSecondPieceFromTheClipsLength() {
        val split = EditTimeline(60.0, listOf(EditRange(0.1, 0.4))).splitting(atOutput = 0.2)!!
        assertEquals(
            listOf(EditRange(0.1, 0.30000000000000004), EditRange(0.30000000000000004, 0.4)),
            split.clips,
        )
        assertEquals(0.09999999999999998, split.clips[1].duration, 0.0)
    }

    @Test
    fun aGapCountsAsRemovedOnlyAboveAMicrosecond() {
        val hairline = EditTimeline(60.0, listOf(EditRange(0.0, 10.0), EditRange(10.0000005, 60.0)))
        assertTrue(hairline.removedRanges.isEmpty())
        val visible = EditTimeline(60.0, listOf(EditRange(0.0, 10.0), EditRange(10.000002, 60.0)))
        assertEquals(listOf(EditRange(10.0, 10.000002)), visible.removedRanges)
        val tail = EditTimeline(60.0, listOf(EditRange(0.0000005, 59.9999995)))
        assertTrue(tail.removedRanges.isEmpty())
        assertFalse(tail.isUnchanged)
        val short = EditTimeline(60.0, listOf(EditRange(0.000005, 59.999995)))
        assertEquals(
            listOf(EditRange(0.0, 0.000005), EditRange(59.999995, 60.0)),
            short.removedRanges,
        )
    }

    @Test
    fun trimsAtTheEdgesOfWhatIsAllowed() {
        val timeline = cut
        assertEquals(0.0, timeline.trimmingStart(clipAt = 0, start = -3.0).clips[0].start, 0.0)
        assertEquals(9.9, timeline.trimmingStart(clipAt = 0, start = 9.95).clips[0].start, 0.0)
        assertEquals(9.9, timeline.trimmingStart(clipAt = 0, start = 500.0).clips[0].start, 0.0)
        assertEquals(59.9, timeline.trimmingStart(clipAt = 1, start = 60.0).clips[1].start, 0.0)
        assertEquals(30.1, timeline.trimmingEnd(clipAt = 1, end = 30.0).clips[1].end, 0.0)
        assertEquals(30.1, timeline.trimmingEnd(clipAt = 1, end = -8.0).clips[1].end, 0.0)
        assertEquals(22.0, timeline.trimmingEnd(clipAt = 0, end = 22.0).clips[0].end, 0.0)
        assertEquals(timeline.clips[1], timeline.trimmingEnd(clipAt = 0, end = 22.0).clips[1])
        assertEquals(timeline.clips[0], timeline.trimmingStart(clipAt = 1, start = 25.0).clips[0])
        assertEquals(0.0, timeline.earliestStart(ofClipAt = 0), 0.0)
        assertEquals(60.0, timeline.latestEnd(ofClipAt = 1), 0.0)
        assertSame(timeline, timeline.trimmingStart(clipAt = 2, start = 1.0))
        assertSame(timeline, timeline.trimmingStart(clipAt = -1, start = 1.0))
        assertSame(timeline, timeline.trimmingEnd(clipAt = 2, end = 1.0))
        assertSame(timeline, timeline.trimmingEnd(clipAt = -1, end = 1.0))
        assertEquals(60.0, timeline.trimmingStart(clipAt = 1, start = 25.0).sourceDuration, 0.0)
        assertFalse(EditTimeline(60.0).trimmingEnd(clipAt = 0, end = 45.0).isUnchanged)
        assertFalse(EditTimeline(60.0).trimmingStart(clipAt = 0, start = 15.0).isUnchanged)
    }

    @Test
    fun aClipTrimmedToTheMinimumCanBeAHairUnderIt() {
        val timeline = EditTimeline(60.0, listOf(EditRange(0.0, 10.1), EditRange(30.0, 60.0)))
        val squeezed = timeline.trimmingStart(clipAt = 0, start = 50.0)
        assertEquals(EditRange(10.0, 10.1), squeezed.clips[0])
        assertEquals(0.09999999999999964, squeezed.clips[0].duration, 0.0)
        assertTrue(squeezed.clips[0].duration < EditTimeline.MINIMUM_CLIP)
        assertEquals(2, squeezed.clips.size)
        assertTrue(EditTimeline(60.0, squeezed.clips).clips == listOf(EditRange(30.0, 60.0)))
    }

    @Test
    fun aTrimThatIsNotANumberLeavesTheEdgeAtItsLimit() {
        val timeline = cut
        assertEquals(
            10.0,
            timeline.trimmingStart(clipAt = 1, start = Double.NaN).clips[1].start,
            0.0,
        )
        assertEquals(30.0, timeline.trimmingEnd(clipAt = 0, end = Double.NaN).clips[0].end, 0.0)
        assertEquals(
            59.9,
            timeline.trimmingStart(clipAt = 1, start = Double.POSITIVE_INFINITY).clips[1].start,
            0.0,
        )
        assertEquals(
            0.1,
            timeline.trimmingEnd(clipAt = 0, end = Double.NEGATIVE_INFINITY).clips[0].end,
            0.0,
        )
        val ranges = listOf(EditRange(Double.NaN, 5.0), EditRange(20.0, Double.NaN))
        assertEquals(listOf(EditRange(0.0, 5.0)), EditTimeline(30.0, ranges).clips)
    }

    @Test
    fun negativeZeroIsTheStartOfTheVideo() {
        val trimmed = EditTimeline(60.0).trimmingStart(clipAt = 0, start = -0.0)
        assertEquals((-0.0).toRawBits(), trimmed.clips[0].start.toRawBits())
        assertTrue(trimmed.isUnchanged)
        assertEquals(EditTimeline(60.0), trimmed)
        assertEquals(EditTimeline(60.0).hashCode(), trimmed.hashCode())
        assertEquals(EditRange(0.0, 1.0), EditRange(-0.0, 1.0))
        assertEquals(EditRange(0.0, 1.0).hashCode(), EditRange(-0.0, 1.0).hashCode())
        assertEquals(EditRange(Double.NaN, 1.0), EditRange(Double.NaN, 1.0))
        val shortest = EditTimeline(0.1).trimmingStart(clipAt = 0, start = -0.0)
        assertEquals((-0.0).toRawBits(), shortest.clips[0].start.toRawBits())
        assertEquals((-0.0).toRawBits(), EditTimeline(-0.0).sourceDuration.toRawBits())
        assertEquals(EditTimeline(0.0), EditTimeline(-0.0))
        assertEquals(EditTimeline(0.0).hashCode(), EditTimeline(-0.0).hashCode())
        val zeros = listOf(EditRange(0.0, 5.0), EditRange(-0.0, 3.0))
        assertEquals(0.0.toRawBits(), EditTimeline(30.0, zeros).clips.single().start.toRawBits())
        assertEquals(
            (-0.0).toRawBits(),
            EditTimeline(30.0, zeros.reversed()).clips.single().start.toRawBits(),
        )
        assertNotEquals(EditRange(0.0, 1.0), EditRange(0.0, Math.nextUp(1.0)))
        assertNotEquals(EditRange(0.0, 1.0), EditRange(Math.nextUp(0.0), 1.0))
    }

    @Test
    fun timelinesCompareByLengthAndClips() {
        val split = EditTimeline(60.0).splitting(atOutput = 20.0)!!
        assertEquals(split, EditTimeline(60.0).splitting(atOutput = 20.0))
        assertEquals(split.hashCode(), EditTimeline(60.0).splitting(atOutput = 20.0).hashCode())
        assertNotEquals(split, EditTimeline(60.0))
        assertNotEquals(EditTimeline(60.0), EditTimeline(61.0))
        assertNotEquals(
            EditTimeline(60.0, listOf(EditRange(0.0, 30.0))),
            EditTimeline(61.0, listOf(EditRange(0.0, 30.0))),
        )
        assertFalse(EditTimeline(60.0).equals(EditRange(0.0, 60.0)))
        assertFalse(EditRange(0.0, 60.0).equals(EditTimeline(60.0)))
    }

    @Test
    fun playsTheSameOnlyWhenTheJoinedClipsMatch() {
        val whole = EditTimeline(60.0)
        val nudged =
            EditTimeline(60.0, listOf(EditRange(0.0, 20.0), EditRange(20.0000000001, 60.0)))
        assertTrue(nudged.playsSame(whole))
        assertTrue(whole.playsSame(nudged))
        val apart = EditTimeline(60.0, listOf(EditRange(0.0, 20.0), EditRange(20.00000001, 60.0)))
        assertFalse(apart.playsSame(whole))
        assertTrue(cut.playsSame(cut.splitting(atOutput = 5.0)!!.splitting(atOutput = 20.0)!!))
        assertFalse(cut.playsSame(cut.trimmingStart(clipAt = 1, start = 31.0)))
        assertTrue(EditTimeline(0.0).playsSame(EditTimeline(0.0)))
        assertFalse(EditTimeline(0.0).playsSame(whole))
    }

    @Test
    fun clipsThatOverlapPastTheToleranceDoNotPlayAsOne() {
        val year = EditTimeline(67108864.0)
        val short =
            year.splitting(atOutput = 33554431.999999996)!!.trimmingEnd(clipAt = 1, end = 0.0)
        assertEquals(EditRange(33554431.999999996, 33554432.099999994), short.clips[1])
        val overlapping = short.trimmingStart(clipAt = 1, start = 67108864.0)
        assertEquals(
            listOf(
                EditRange(0.0, 33554431.999999996),
                EditRange(33554431.999999993, 33554432.099999994),
            ),
            overlapping.clips,
        )
        val joined = year.trimmingEnd(clipAt = 0, end = 33554432.099999994)
        assertEquals(listOf(EditRange(0.0, 33554432.099999994)), joined.clips)
        assertFalse(overlapping.playsSame(joined))
        assertFalse(joined.playsSame(overlapping))
    }

    @Test
    fun normalizingKeepsAdjoiningClipsApartAndMergesOverlaps() {
        fun clips(vararg ranges: EditRange) = EditTimeline(30.0, ranges.toList()).clips
        assertEquals(
            listOf(EditRange(0.0, 5.0), EditRange(5.0, 10.0)),
            clips(EditRange(5.0, 10.0), EditRange(0.0, 5.0)),
        )
        assertEquals(
            listOf(EditRange(0.0, 10.0)),
            clips(EditRange(0.0, 5.0), EditRange(Math.nextDown(5.0), 10.0)),
        )
        assertEquals(listOf(EditRange(0.0, 10.0)), clips(EditRange(2.0, 5.0), EditRange(0.0, 10.0)))
        assertEquals(
            listOf(EditRange(1.0, 9.0)),
            clips(EditRange(1.0, 3.0), EditRange(1.0, 9.0), EditRange(1.0, 6.0)),
        )
        assertEquals(listOf(EditRange(0.0, 30.0)), clips(EditRange(-10.0, 100.0)))
        assertTrue(clips(EditRange(8.0, 2.0)).isEmpty())
        assertTrue(clips(EditRange(40.0, 50.0)).isEmpty())
        assertTrue(clips().isEmpty())
        assertEquals(30.0, EditTimeline(30.0, emptyList()).sourceDuration, 0.0)
        assertFalse(EditTimeline(30.0, emptyList()).isUnchanged)
        assertTrue(EditTimeline(30.0, listOf(EditRange(0.0, 30.0))).isUnchanged)
    }

    @Test
    fun normalizingMeasuresTheMinimumInBinary() {
        fun clips(vararg ranges: EditRange) = EditTimeline(30.0, ranges.toList()).clips
        assertEquals(listOf(EditRange(0.0, 0.1)), clips(EditRange(0.0, 0.1)))
        assertTrue(10.1 - 10.0 < EditTimeline.MINIMUM_CLIP)
        assertTrue(clips(EditRange(10.0, 10.1)).isEmpty())
        assertTrue(0.6 - 0.5 < EditTimeline.MINIMUM_CLIP)
        assertTrue(clips(EditRange(0.5, 0.6)).isEmpty())
        assertEquals(listOf(EditRange(0.1, 0.2)), clips(EditRange(0.1, 0.2)))
        assertTrue(clips(EditRange(0.2, 0.3)).isEmpty())
        assertEquals(listOf(EditRange(29.9, 30.0)), clips(EditRange(29.9, 31.0)))
        assertTrue(clips(EditRange(29.95, 31.0)).isEmpty())
    }

    @Test
    fun historyStepsBackAndForwardThroughWholeTimelines() {
        val whole = EditTimeline(60.0)
        val split = whole.splitting(atOutput = 20.0)!!
        val deleted = split.deleting(clipAt = 0)!!
        val start = EditHistory(whole)
        assertSame(whole, start.timeline)
        assertFalse(start.canUndo)
        assertFalse(start.canRedo)
        assertNull(start.undone())
        assertNull(start.redone())

        val edited = start.applying(split).applying(deleted)
        assertSame(deleted, edited.timeline)
        assertTrue(edited.canUndo)
        assertFalse(edited.canRedo)
        assertNull(edited.redone())

        val once = edited.undone()!!
        assertSame(split, once.timeline)
        assertTrue(once.canUndo)
        assertTrue(once.canRedo)
        val twice = once.undone()!!
        assertSame(whole, twice.timeline)
        assertFalse(twice.canUndo)
        assertNull(twice.undone())

        val forward = twice.redone()!!
        assertSame(split, forward.timeline)
        assertTrue(forward.canUndo)
        assertTrue(forward.canRedo)
        val back = forward.redone()!!
        assertSame(deleted, back.timeline)
        assertFalse(back.canRedo)
        assertSame(split, back.undone()!!.timeline)
        assertSame(start.timeline, start.applying(split).undone()!!.timeline)
    }

    @Test
    fun aNewEditClearsWhatCouldBeRedone() {
        val whole = EditTimeline(60.0)
        val split = whole.splitting(atOutput = 20.0)!!
        val trimmed = whole.trimmingEnd(clipAt = 0, end = 45.0)
        val branched = EditHistory(whole).applying(split).undone()!!.applying(trimmed)
        assertSame(trimmed, branched.timeline)
        assertFalse(branched.canRedo)
        assertNull(branched.redone())
        assertSame(whole, branched.undone()!!.timeline)
        assertSame(trimmed, branched.undone()!!.redone()!!.timeline)
        val repeated = EditHistory(whole).applying(whole)
        assertTrue(repeated.canUndo)
        assertSame(whole, repeated.undone()!!.timeline)
    }

    @Test
    fun speedChangesHowLongAClipPlaysButNotItsFootage() {
        val timeline = cut.settingSpeed(clipAt = 1, speed = 2.0)
        assertEquals(
            listOf(EditRange(0.0, 10.0), EditRange(30.0, 60.0, 2.0)),
            timeline.clips,
        )
        assertEquals(25.0, timeline.outputDuration, 1e-9)
        assertEquals(listOf(0.0, 10.0), timeline.outputStarts)
        assertEquals(EditTimeline.Location(1, 10.0), timeline.locate(15.0))
        assertEquals(40.0, timeline.sourceTime(15.0), 1e-9)
        assertEquals(15.0, timeline.outputTime(40.0), 1e-9)
        assertEquals(2.0, timeline.speed(atOutput = 15.0), 0.0)
        assertEquals(1.0, timeline.speed(atOutput = 5.0), 0.0)
    }

    @Test
    fun everyOutputTimeMapsBackToItselfWhateverTheSpeeds() {
        val timeline =
            EditTimeline(
                60.0,
                listOf(EditRange(0.0, 7.3, 0.5), EditRange(12.0, 31.7, 4.0), EditRange(31.7, 60.0)),
            )
        var output = 0.0
        while (output < timeline.outputDuration) {
            assertEquals(output, timeline.outputTime(timeline.sourceTime(output)), 1e-9)
            output += 0.137
        }
    }

    @Test
    fun speedStaysBetweenHalfAndFour() {
        val timeline = EditTimeline(60.0)
        assertEquals(4.0, timeline.settingSpeed(0, 9.0).clips.single().speed, 0.0)
        assertEquals(0.5, timeline.settingSpeed(0, 0.1).clips.single().speed, 0.0)
        assertEquals(1.0, timeline.settingSpeed(0, Double.NaN).clips.single().speed, 0.0)
        assertFalse(timeline.settingSpeed(0, 2.0).isUnchanged)
        assertTrue(timeline.settingSpeed(0, 2.0).settingSpeed(1.0).isUnchanged)
    }

    @Test
    fun splittingAndTrimmingKeepTheSpeed() {
        val fast = EditTimeline(60.0).settingSpeed(2.0)
        val split = fast.splitting(atOutput = 10.0)!!
        assertEquals(listOf(EditRange(0.0, 20.0, 2.0), EditRange(20.0, 60.0, 2.0)), split.clips)
        assertTrue(split.playsSame(fast))
        assertEquals(EditRange(5.0, 20.0, 2.0), split.trimmingStart(0, 5.0).clips[0])
        assertEquals(EditRange(20.0, 50.0, 2.0), split.trimmingEnd(1, 50.0).clips[1])
        assertFalse(split.settingSpeed(1, 1.0).playsSame(split))
    }

    @Test
    fun speedingUpSplitsClipsAroundTheRangesAndLosesNothing() {
        val timeline = EditTimeline(20.0).splitting(10.0)!!.settingSpeed(1, 0.5)
        val faster = timeline.speedingUp(listOf(EditRange(4.0, 6.0), EditRange(9.0, 12.0)), 4.0)
        assertEquals(
            listOf(
                EditRange(0.0, 4.0),
                EditRange(4.0, 6.0, 4.0),
                EditRange(6.0, 9.0),
                EditRange(9.0, 10.0, 4.0),
                EditRange(10.0, 12.0, 4.0),
                EditRange(12.0, 20.0, 0.5),
            ),
            faster.clips,
        )
        assertEquals(20.0, faster.clips.sumOf { it.duration }, 1e-9)
        assertEquals(emptyList<EditRange>(), faster.removedRanges)
    }

    @Test
    fun speedingUpTakesInSliversAndLeavesFasterClips() {
        val timeline = EditTimeline(10.0)
        val whole = listOf(EditRange(0.0, 10.0, 2.0))
        assertEquals(whole, timeline.speedingUp(listOf(EditRange(0.05, 9.95)), 2.0).clips)
        val fast = timeline.settingSpeed(4.0)
        assertEquals(fast, fast.speedingUp(listOf(EditRange(2.0, 5.0)), 2.0))
        assertEquals(timeline, timeline.speedingUp(listOf(EditRange(2.0, 2.05)), 2.0))
    }

    @Test
    fun speedIsLeftOutOfTheJsonWhenItIsOne() {
        val plain = CapJson.json.encodeToString(EditRange(1.0, 2.0))
        assertEquals("""{"start":1.0,"end":2.0}""", plain)
        assertEquals(EditRange(1.0, 2.0), CapJson.json.decodeFromString<EditRange>(plain))
        val fast = EditRange(1.0, 2.0, 4.0)
        assertEquals(
            fast,
            CapJson.json.decodeFromString<EditRange>(CapJson.json.encodeToString(fast)),
        )
    }

    @Test
    fun overlappingClipsWithDifferentSpeedsPlayTheirFootageOnce() {
        val timeline = EditTimeline(10.0, listOf(EditRange(0.0, 5.0), EditRange(4.0, 8.0, 2.0)))
        assertEquals(listOf(EditRange(0.0, 5.0), EditRange(5.0, 8.0, 2.0)), timeline.clips)
    }
}
