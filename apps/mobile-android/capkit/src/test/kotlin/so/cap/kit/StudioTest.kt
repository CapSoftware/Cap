package so.cap.kit

import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class StudioTest {
    private val project =
        StudioProject(
            id = "p1",
            title = "Studio Recording",
            createdAt = 0,
            recording =
                StudioRecording(
                    duration = 20.0,
                    screen = StudioTrack(1080, 2340),
                    camera = StudioTrack(720, 1280),
                    microphone = true,
                ),
        )

    @Test
    fun startsWithTheWholeRecordingAndDesktopDefaults() {
        assertEquals(listOf(EditRange(0.0, 20.0)), project.clips)
        assertEquals(AspectRatio.AUTO, project.aspectRatio)
        assertEquals(
            CameraPosition(CameraXPosition.RIGHT, CameraYPosition.BOTTOM),
            project.camera.position,
        )
        assertEquals(CameraShape.SQUARE, project.camera.shape)
        assertEquals(100.0, project.camera.rounding, 0.0)
        assertTrue(project.showsCamera)
        assertTrue(project.zoomSegments.isEmpty())
    }

    @Test
    fun roundTripsThroughJsonWithTypedBackgrounds() {
        val edited =
            project.copy(
                background =
                    BackgroundConfiguration(
                        source = BackgroundSource.Wallpaper("blue/1"),
                        padding = 20.0,
                    ),
                zoomSegments = listOf(ZoomSegment(2.0, 4.0, 2.0, 0.25, 0.75)),
            )
        val text = CapJson.json.encodeToString(StudioProject.serializer(), edited)
        val background = CapJson.json.parseToJsonElement(text).jsonObject["background"]!!.jsonObject
        assertEquals("wallpaper", background["source"]!!.jsonObject["type"]!!.jsonPrimitive.content)
        assertEquals(edited, CapJson.json.decodeFromString(StudioProject.serializer(), text))
    }

    @Test
    fun addsAZoomAtThePlayheadThatStopsAtTheNextOne() {
        val first = project.addingZoom(at = 5.0)!!
        assertEquals(listOf(ZoomSegment(5.0, 7.0)), first.zoomSegments)
        val second = first.addingZoom(at = 4.0)!!
        assertEquals(listOf(ZoomSegment(4.0, 5.0), ZoomSegment(5.0, 7.0)), second.zoomSegments)
        assertNull(second.addingZoom(at = 6.0))
        assertNull(second.addingZoom(at = 4.8))
    }

    @Test
    fun addsAZoomNearTheEndInsideTheVideo() {
        val zoomed = project.addingZoom(at = 19.9)!!
        assertEquals(listOf(ZoomSegment(19.5, 20.0)), zoomed.zoomSegments)
    }

    @Test
    fun movesAZoomWithoutCrossingItsNeighbours() {
        val zoomed = project.addingZoom(at = 2.0)!!.addingZoom(at = 10.0)!!
        val moved = zoomed.movingZoom(0, start = 1.0, end = 11.0)
        assertEquals(ZoomSegment(1.0, 10.0), moved.zoomSegments[0])
        val tooShort = zoomed.movingZoom(1, start = 11.9, end = 12.0)
        assertEquals(ZoomSegment(11.9, 12.4), tooShort.zoomSegments[1])
    }

    @Test
    fun clampsAZoomsAmountAndFocus() {
        val zoomed = project.addingZoom(at = 2.0)!!
        val changed =
            zoomed.replacingZoom(0, ZoomSegment(2.0, 4.0, amount = 9.0, x = -1.0, y = 2.0))
        assertEquals(ZoomSegment(2.0, 4.0, 4.5, 0.0, 1.0), changed.zoomSegments[0])
        assertTrue(changed.deletingZoom(0).zoomSegments.isEmpty())
    }

    @Test
    fun suggestionsLandOnTheEditedTimelineAndSkipWhatWasCut() {
        val cut = project.copy(clips = listOf(EditRange(0.0, 5.0), EditRange(8.0, 20.0)))
        val suggested =
            cut.suggestingZooms(
                listOf(
                    ZoomSegment(2.0, 4.0, 2.0, 0.3, 0.4, suggested = true),
                    ZoomSegment(5.5, 7.5, suggested = true),
                    ZoomSegment(9.0, 12.0, suggested = true),
                    ZoomSegment(3.0, 10.0, suggested = true),
                )
            )
        assertEquals(
            listOf(
                ZoomSegment(2.0, 4.0, 2.0, 0.3, 0.4, suggested = true),
                ZoomSegment(6.0, 9.0, suggested = true),
            ),
            suggested.zoomSegments,
        )
    }

    @Test
    fun splittingWhileAnalysisRunsKeepsTheWholeZoom() {
        val split = project.editing(project.timeline.splitting(5.0)!!)
        val moment = ZoomSegment(4.0, 6.0, 2.0, 0.3, 0.4, suggested = true, cause = ZoomCause.TAP)

        assertEquals(listOf(moment), split.suggestingZooms(listOf(moment)).zoomSegments)
    }

    @Test
    fun suggestingAfterACutKeepsBothSidesOfTheMoment() {
        val cut = project.copy(clips = listOf(EditRange(0.0, 5.0), EditRange(6.0, 20.0)))
        val moment = ZoomSegment(4.0, 8.0, 2.0, 0.3, 0.4, suggested = true)

        assertEquals(
            listOf(moment.copy(end = 7.0)),
            cut.suggestingZooms(listOf(moment)).zoomSegments,
        )
    }

    @Test
    fun suggestingAgainReplacesOnlySuggestionsThatWereNotKept() {
        val edited =
            project.copy(
                zoomSegments =
                    listOf(
                        ZoomSegment(0.0, 2.0),
                        ZoomSegment(5.0, 7.0, suggested = true),
                        ZoomSegment(10.0, 12.0),
                    )
            )
        val again =
            edited.suggestingZooms(
                listOf(
                    ZoomSegment(1.0, 3.0, suggested = true),
                    ZoomSegment(6.0, 8.0, suggested = true),
                    ZoomSegment(11.0, 13.0, suggested = true),
                    ZoomSegment(14.0, 16.0, suggested = true),
                )
            )
        assertEquals(
            listOf(
                ZoomSegment(0.0, 2.0),
                ZoomSegment(6.0, 8.0, suggested = true),
                ZoomSegment(10.0, 12.0),
                ZoomSegment(14.0, 16.0, suggested = true),
            ),
            again.zoomSegments,
        )
    }

    @Test
    fun keepingOrEditingASuggestionMakesItAnOrdinaryZoom() {
        val suggested =
            project.copy(
                zoomSegments =
                    listOf(
                        ZoomSegment(1.0, 3.0, suggested = true),
                        ZoomSegment(5.0, 7.0, suggested = true),
                    )
            )
        assertEquals(ZoomSegment(1.0, 3.0), suggested.keepingZoom(0).zoomSegments[0])
        assertTrue(suggested.keepingZoom(0).zoomSegments[1].suggested)
        val edited = suggested.replacingZoom(1, suggested.zoomSegments[1].copy(amount = 2.0))
        assertEquals(ZoomSegment(5.0, 7.0, amount = 2.0), edited.zoomSegments[1])
        assertEquals(ZoomSegment(5.5, 7.0), suggested.movingZoom(1, 5.5, 7.0).zoomSegments[1])
    }

    @Test
    fun trimmingTheTimelineDropsZoomsPastTheNewEnd() {
        val zoomed = project.addingZoom(at = 2.0)!!.addingZoom(at = 14.0)!!.addingZoom(at = 17.0)!!
        val trimmed = zoomed.editing(zoomed.timeline.trimmingEnd(0, 15.0))
        assertEquals(listOf(ZoomSegment(2.0, 4.0), ZoomSegment(14.0, 15.0)), trimmed.zoomSegments)
        assertEquals(listOf(EditRange(0.0, 15.0)), trimmed.clips)
    }

    @Test
    fun cuttingEarlierFootageMovesZoomsWithTheirFootage() {
        val tap = ZoomSegment(10.0, 12.0, 2.0, 0.3, 0.4, suggested = true, cause = ZoomCause.TAP)
        val zoomed =
            project.copy(zoomSegments = listOf(ZoomSegment(2.0, 4.0), tap, ZoomSegment(15.0, 17.0)))

        val trimmed = zoomed.editing(zoomed.timeline.trimmingStart(0, 5.0))

        assertEquals(
            listOf(tap.copy(start = 5.0, end = 7.0), ZoomSegment(10.0, 12.0)),
            trimmed.zoomSegments,
        )
    }

    @Test
    fun cuttingFootageUnderAZoomShrinksItOrRemovesIt() {
        val zoomed =
            project.copy(zoomSegments = listOf(ZoomSegment(4.0, 6.0), ZoomSegment(15.0, 17.0)))
        val cut =
            zoomed.timeline
                .splitting(3.0)!!
                .splitting(7.0)!!
                .deleting(1)!!
                .splitting(11.5)!!
                .splitting(12.5)!!
                .deleting(2)!!

        val edited = zoomed.editing(cut)

        assertEquals(listOf(ZoomSegment(11.0, 12.0)), edited.zoomSegments)
    }

    @Test
    fun splittingAClipLeavesZoomsWhereTheyAre() {
        val zoomed = project.copy(zoomSegments = listOf(ZoomSegment(4.0, 6.0)))

        assertEquals(
            zoomed.zoomSegments,
            zoomed.editing(zoomed.timeline.splitting(5.0)!!).zoomSegments,
        )
    }

    @Test
    fun aCameraDurationRoundTripsAndIsAbsentInOlderProjects() {
        val withDuration = project.copy(recording = project.recording.copy(cameraDuration = 12.0))
        val encoded = CapJson.json.encodeToString(StudioProject.serializer(), withDuration)
        assertEquals(
            withDuration,
            CapJson.json.decodeFromString(StudioProject.serializer(), encoded),
        )

        val older =
            """{"id":"p1","title":"Studio Recording","createdAt":0,""" +
                """"recording":{"duration":20.0,"screen":{"width":1080,"height":2340},""" +
                """"camera":{"width":720,"height":1280}}}"""

        assertNull(
            CapJson.json
                .decodeFromString(StudioProject.serializer(), older)
                .recording
                .cameraDuration
        )
    }

    @Test
    fun hidesTheCameraWhenThereIsNoneOrItIsHidden() {
        assertTrue(!project.copy(camera = project.camera.copy(hide = true)).showsCamera)
        assertTrue(!project.copy(recording = project.recording.copy(camera = null)).showsCamera)
    }

    @Test
    fun startsWithTheGeneratedSkyWallpaperAndOffersTheSixDesignChoices() {
        assertEquals(BackgroundSource.Wallpaper("design/sky"), Studio.DEFAULT_BACKGROUND)
        assertEquals(Studio.DEFAULT_BACKGROUND, project.background.source)
        assertEquals(
            listOf(
                "design/sky",
                "design/dusk",
                "design/paper",
                "design/ink",
                "design/mint",
                "design/sand",
            ),
            Studio.WALLPAPER_PRESETS.map { it.id },
        )
    }

    @Test
    fun aProjectWithoutAStoredBackgroundMigratesToSky() {
        val encoded =
            CapJson.json.encodeToJsonElement(StudioProject.serializer(), project).jsonObject
        val withoutBackground = JsonObject(encoded - "background")

        val decoded =
            CapJson.json.decodeFromJsonElement(StudioProject.serializer(), withoutBackground)

        assertEquals(BackgroundSource.Wallpaper("design/sky"), decoded.background.source)
    }

    @Test
    fun mirrorsDesktopsGradientPresetsAndColours() {
        assertEquals(18, Studio.GRADIENT_PRESETS.size)
        assertEquals(Rgb(15, 52, 67), Studio.GRADIENT_PRESETS.first().from)
        assertEquals(16, Studio.COLORS.size)
        assertEquals(0xFF4785FF.toInt(), Rgb(0x47, 0x85, 0xFF).argb)
    }

    @Test
    fun aNoneBackgroundRoundTrips() {
        val transparent =
            project.copy(background = project.background.copy(source = BackgroundSource.None))
        val encoded = CapJson.json.encodeToJsonElement(StudioProject.serializer(), transparent)

        val decoded = CapJson.json.decodeFromJsonElement(StudioProject.serializer(), encoded)

        assertEquals(BackgroundSource.None, decoded.background.source)
    }

    @Test
    fun aZoomStaysOnItsFootageWhenTheSpeedChanges() {
        val zoomed =
            project.copy(zoomSegments = listOf(ZoomSegment(4.0, 8.0), ZoomSegment(10.0, 12.0)))
        val fast = zoomed.changingSpeed(2.0)
        assertEquals(listOf(ZoomSegment(2.0, 4.0), ZoomSegment(5.0, 6.0)), fast.zoomSegments)
        assertEquals(zoomed, fast.changingSpeed(1.0))
    }

    @Test
    fun speedingUpTheQuietPartsKeepsEverySecondOfFootage() {
        val quiet = listOf(EditRange(4.0, 8.0), EditRange(9.0, 9.3), EditRange(12.0, 14.0))
        val zoomed = project.copy(zoomSegments = listOf(ZoomSegment(3.0, 10.0)))
        val fast = zoomed.speedingUpQuietParts(quiet)
        assertEquals(
            listOf(
                EditRange(0.0, 4.0),
                EditRange(4.0, 8.0, 4.0),
                EditRange(8.0, 12.0),
                EditRange(12.0, 14.0, 4.0),
                EditRange(14.0, 20.0),
            ),
            fast.clips,
        )
        assertEquals(4.5, zoomed.quietSecondsSaved(quiet), 1e-9)
        assertEquals(15.5, fast.timeline.outputDuration, 1e-9)
        assertEquals(listOf(ZoomSegment(3.0, 7.0)), fast.zoomSegments)
        assertEquals(0.0, fast.quietSecondsSaved(quiet), 1e-9)
    }

    @Test
    fun cuttingAFastClipKeepsItsSpeed() {
        val fast = project.changingSpeed(2.0).cutting(listOf(EditRange(5.0, 7.0)))
        assertEquals(listOf(EditRange(0.0, 5.0, 2.0), EditRange(7.0, 20.0, 2.0)), fast.clips)
    }

    private fun cutProject(vararg clips: EditRange) =
        StudioProject(
            "id",
            "Title",
            0,
            StudioRecording(20.0, StudioTrack(1080, 2340)),
            clips = clips.toList(),
        )

    @Test
    fun bringingBackACutJoinsTheClipsItWasBetween() {
        val project = cutProject(EditRange(0.0, 4.0), EditRange(6.0, 10.0), EditRange(12.0, 20.0))

        assertEquals(
            listOf(EditRange(0.0, 10.0), EditRange(12.0, 20.0)),
            project.restoring(EditRange(3.0, 7.0)).clips,
        )
        assertEquals(project, project.restoring(EditRange(1.0, 3.0)))
    }

    @Test
    fun bringingBackTheEndsReachesTheEnds() {
        val project = cutProject(EditRange(2.0, 8.0))

        assertEquals(listOf(EditRange(0.0, 8.0)), project.restoring(EditRange(0.0, 3.0)).clips)
        assertEquals(listOf(EditRange(2.0, 20.0)), project.restoring(EditRange(8.0, 30.0)).clips)
    }

    @Test
    fun whatComesBackPlaysAsFastAsTheClipBeforeIt() {
        val project = cutProject(EditRange(0.0, 4.0, 2.0), EditRange(6.0, 20.0))

        assertEquals(
            listOf(EditRange(0.0, 6.0, 2.0), EditRange(6.0, 20.0)),
            project.restoring(EditRange(4.0, 6.0)).clips,
        )
    }

    @Test
    fun whatComesBackGrowsTheClipItTouches() {
        val project = cutProject(EditRange(10.0, 20.0), EditRange(0.0, 4.0))

        assertEquals(
            setOf(EditRange(10.0, 20.0), EditRange(0.0, 10.0)),
            project.restoring(EditRange(4.0, 10.0)).clips.toSet(),
        )
        assertEquals(
            setOf(EditRange(6.0, 7.0), EditRange(10.0, 20.0), EditRange(0.0, 4.0)),
            project.restoring(EditRange(6.0, 7.0)).clips.toSet(),
        )
    }

    private fun stoppedFrom(closing: Double) =
        project.copy(
            recording = project.recording.copy(cap = CapInPicture(listOf(EditRange(closing, 20.0))))
        )

    @Test
    fun theWayToStopIsLeftOutOnceAndCanComeBack() {
        val left = stoppedFrom(18.4).leavingOutTheEnd()
        assertEquals(listOf(EditRange(0.0, 18.4)), left.clips)
        assertEquals(20.0, left.recording.duration, 0.0)

        val back = left.bringingBackTheEnd()
        assertEquals(listOf(EditRange(0.0, 20.0)), back.clips)
        assertEquals(back, back.leavingOutTheEnd())
    }

    @Test
    fun theEndStaysWhenItIsMoreThanTheWayToStopOrTheEditHasBegun() {
        assertEquals(project.clips, project.leavingOutTheEnd().clips)
        assertEquals(project.clips, stoppedFrom(6.0).leavingOutTheEnd().clips)
        val begun = stoppedFrom(18.4).cutting(listOf(EditRange(2.0, 3.0)))
        assertEquals(begun.clips, begun.leavingOutTheEnd().clips)
    }
}
