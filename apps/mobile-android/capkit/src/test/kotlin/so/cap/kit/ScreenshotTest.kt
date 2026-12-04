package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenshotTest {
    private val project = ScreenshotProject("s1", 1000, 2000)

    @Test
    fun aDrawingIsBoundedByItsPointsAndOtherShapesByTheirBox() {
        val drawing =
            Annotation(
                "d",
                AnnotationType.DRAW,
                0.0,
                0.0,
                0.0,
                0.0,
                points = listOf(AnnotationPoint(10.0, 40.0), AnnotationPoint(30.0, 20.0)),
            )
        val arrow = Annotation("a", AnnotationType.ARROW, 100.0, 100.0, -60.0, 40.0)

        assertEquals(ScreenshotRect(10.0, 20.0, 20.0, 20.0), drawing.bounds)
        assertEquals(ScreenshotRect(40.0, 100.0, 60.0, 40.0), arrow.bounds)
    }

    @Test
    fun movingADrawingCarriesEveryPoint() {
        val drawing =
            Annotation(
                "d",
                AnnotationType.DRAW,
                0.0,
                0.0,
                0.0,
                0.0,
                points = listOf(AnnotationPoint(10.0, 40.0), AnnotationPoint(30.0, 20.0)),
            )

        val moved = drawing.moved(5.0, -10.0)

        assertEquals(
            listOf(AnnotationPoint(15.0, 30.0), AnnotationPoint(35.0, 10.0)),
            moved.points,
        )
        assertEquals(ScreenshotRect(15.0, 10.0, 20.0, 20.0), moved.bounds)
    }

    @Test
    fun theTopmostHitIsTheLastAnnotationDrawnWithinTheSlop() {
        val below = Annotation("below", AnnotationType.RECTANGLE, 0.0, 0.0, 200.0, 200.0)
        val above = Annotation("above", AnnotationType.CIRCLE, 100.0, 100.0, 200.0, 200.0)
        val marked = project.adding(below).adding(above)

        assertEquals("above", marked.topmost(AnnotationPoint(150.0, 150.0), 0.0)?.id)
        assertEquals("below", marked.topmost(AnnotationPoint(50.0, 50.0), 0.0)?.id)
        assertEquals("above", marked.topmost(AnnotationPoint(305.0, 150.0), 8.0)?.id)
        assertNull(marked.topmost(AnnotationPoint(305.0, 150.0), 2.0))
    }

    @Test
    fun replacingAndRemovingKeepTheOrderOfTheRest() {
        val first = Annotation("1", AnnotationType.ARROW, 0.0, 0.0, 10.0, 10.0)
        val second = Annotation("2", AnnotationType.TEXT, 5.0, 5.0, 0.0, 0.0, text = "Hi")
        val marked = project.adding(first).adding(second)

        val recoloured = marked.replacing(first.copy(strokeColor = Screenshots.HIGHLIGHT_COLOR))

        assertEquals(listOf("1", "2"), recoloured.annotations.map { it.id })
        assertEquals(Screenshots.HIGHLIGHT_COLOR, recoloured.annotations[0].strokeColor)
        assertEquals(listOf(second), recoloured.removing("1").annotations)
    }

    @Test
    fun aCropIsClampedToTheImageAndDroppedWhenItCoversEverything() {
        assertEquals(
            ScreenshotRect(0.0, 100.0, 400.0, 1900.0),
            project.cropping(ScreenshotRect(-50.0, 100.0, 400.0, 5000.0)).crop,
        )
        assertEquals(
            ScreenshotRect(968.0, 10.0, 32.0, 32.0),
            project.cropping(ScreenshotRect(990.0, 10.0, 5.0, 5.0)).crop,
        )
        assertNull(project.cropping(ScreenshotRect(0.0, 0.0, 1000.0, 2000.0)).crop)
        assertNull(project.cropping(ScreenshotRect(0.0, 100.0, 400.0, 900.0)).cropping(null).crop)
    }

    @Test
    fun theVisibleTrackFollowsTheCrop() {
        assertEquals(StudioTrack(1000, 2000), project.visibleTrack)
        assertEquals(
            StudioTrack(400, 900),
            project.cropping(ScreenshotRect(0.0, 100.0, 400.0, 900.0)).visibleTrack,
        )
    }

    @Test
    fun startsWithTheSharedSkyWallpaperAndDesignedGeometry() {
        assertEquals(Studio.SKY_WALLPAPER, project.background.source)
        assertEquals(10.0, project.background.padding, 0.0)
        assertEquals(10.0, project.background.rounding, 0.0)
        assertEquals(60.0, project.background.shadow, 0.0)
    }

    @Test
    fun roundTripsThroughJsonWithDesktopNames() {
        val marked =
            project
                .adding(
                    Annotation(
                        "m",
                        AnnotationType.MASK,
                        10.0,
                        20.0,
                        30.0,
                        40.0,
                        maskType = MaskType.PIXELATE,
                    )
                )
                .cropping(ScreenshotRect(0.0, 0.0, 500.0, 500.0))

        val json = CapJson.json.encodeToString(marked)

        assertEquals(marked, CapJson.json.decodeFromString<ScreenshotProject>(json))
        assertTrue(json, "\"type\":\"mask\"" in json)
        assertTrue(json, "\"maskType\":\"pixelate\"" in json)
    }
}
