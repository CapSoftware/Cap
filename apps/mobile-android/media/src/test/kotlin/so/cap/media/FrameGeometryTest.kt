package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Test

class FrameGeometryTest {
    private class Corner(val x: Float, val y: Float)

    private val topLeft = Corner(0f, 1f)
    private val topRight = Corner(1f, 1f)
    private val bottomLeft = Corner(0f, 0f)
    private val bottomRight = Corner(1f, 0f)

    private fun assertMaps(transform: Affine, from: Corner, x: Float, y: Float) {
        assertEquals(x, transform.x(from.x, from.y), 1e-5f)
        assertEquals(y, transform.y(from.x, from.y), 1e-5f)
    }

    private fun assertSame(expected: Affine, actual: Affine) {
        val values = { it: Affine -> listOf(it.a, it.b, it.tx, it.c, it.d, it.ty) }
        values(expected).zip(values(actual)).forEach { (wanted, got) ->
            assertEquals(wanted, got, 1e-5f)
        }
    }

    @Test
    fun theTurnThatMakesAFrameUprightFollowsTheSensorTheFacingAndTheDisplay() {
        val back = false
        val front = true
        val cases =
            listOf(
                Triple(0, back, 0) to 0,
                Triple(90, back, 0) to 90,
                Triple(180, back, 0) to 180,
                Triple(270, back, 0) to 270,
                Triple(0, front, 0) to 0,
                Triple(90, front, 0) to 90,
                Triple(180, front, 0) to 180,
                Triple(270, front, 0) to 270,
                Triple(90, back, 90) to 0,
                Triple(90, back, 180) to 270,
                Triple(90, back, 270) to 180,
                Triple(270, front, 90) to 0,
                Triple(270, front, 180) to 90,
                Triple(270, front, 270) to 180,
                Triple(90, front, 90) to 180,
                Triple(90, front, 270) to 0,
                Triple(0, back, 90) to 270,
                Triple(0, front, 90) to 90,
                Triple(180, back, 270) to 270,
                Triple(180, front, 270) to 90,
            )
        for ((given, turn) in cases) {
            val (sensor, facing, display) = given
            assertEquals(
                "sensor $sensor front $facing display $display",
                turn,
                FrameGeometry.rotation(sensor, facing, display),
            )
        }
    }

    @Test
    fun eachTurnTakesTheUprightCornersFromTheRightSensorCorners() {
        val upright = listOf(topLeft, topRight, bottomRight, bottomLeft)
        val sensorCorners =
            mapOf(
                0 to listOf(topLeft, topRight, bottomRight, bottomLeft),
                90 to listOf(bottomLeft, topLeft, topRight, bottomRight),
                180 to listOf(bottomRight, bottomLeft, topLeft, topRight),
                270 to listOf(topRight, bottomRight, bottomLeft, topLeft),
            )
        for ((turn, corners) in sensorCorners) {
            val sideways = turn % 180 != 0
            val cover =
                FrameGeometry.cover(
                    1920,
                    1080,
                    turn,
                    if (sideways) 1080 else 1920,
                    if (sideways) 1920 else 1080,
                    mirrored = false,
                )
            upright.zip(corners).forEach { (output, sensor) ->
                assertMaps(cover, output, sensor.x, sensor.y)
            }
        }
    }

    @Test
    fun aFourByThreeSensorLosesAnEighthOfTheUprightWidthOnEachSide() {
        val cover = FrameGeometry.cover(1440, 1080, 90, 1080, 1920, mirrored = false)
        assertMaps(cover, bottomLeft, 1f, 0.125f)
        assertMaps(cover, topLeft, 0f, 0.125f)
        assertMaps(cover, bottomRight, 1f, 0.875f)
        assertMaps(cover, topRight, 0f, 0.875f)
    }

    @Test
    fun aSquareSensorKeepsNineSixteenthsOfItsWidthInAPortraitFrame() {
        val cover = FrameGeometry.cover(1080, 1080, 0, 1080, 1920, mirrored = false)
        assertMaps(cover, bottomLeft, 0.21875f, 0f)
        assertMaps(cover, topRight, 0.78125f, 1f)
    }

    @Test
    fun aSquareSensorKeepsNineSixteenthsOfItsHeightInALandscapeFrame() {
        val cover = FrameGeometry.cover(1080, 1080, 180, 1920, 1080, mirrored = false)
        assertMaps(cover, bottomLeft, 1f, 0.78125f)
        assertMaps(cover, topRight, 0f, 0.21875f)
    }

    @Test
    fun aSensorOfTheOutputShapeIsNotCropped() {
        val cover = FrameGeometry.cover(1280, 720, 270, 1080, 1920, mirrored = false)
        assertMaps(cover, bottomLeft, 0f, 1f)
        assertMaps(cover, topRight, 1f, 0f)
    }

    @Test
    fun aMirroredPictureSwapsLeftAndRightAndKeepsUpAndDown() {
        val plain = FrameGeometry.cover(1440, 1080, 90, 1080, 1920, mirrored = false)
        val mirrored = FrameGeometry.cover(1440, 1080, 90, 1080, 1920, mirrored = true)
        for ((corner, opposite) in
            listOf(
                topLeft to topRight,
                topRight to topLeft,
                bottomLeft to bottomRight,
                bottomRight to bottomLeft,
            )) {
            assertMaps(
                mirrored,
                corner,
                plain.x(opposite.x, opposite.y),
                plain.y(opposite.x, opposite.y),
            )
        }
    }

    @Test
    fun theBufferTransformTheProducerSetIsTakenOutOfTheSamplingMatrix() {
        val flipHorizontally = Affine(-1f, 0f, 1f, 0f, 1f, 0f)
        val flipVertically = Affine(1f, 0f, 0f, 0f, -1f, 1f)
        val quarterTurn = Affine(0f, -1f, 1f, 1f, 0f, 0f)
        val identity = Affine(1f, 0f, 0f, 0f, 1f, 0f)
        val crop = Affine(0.98f, 0f, 0.01f, 0f, 0.9f, 0.05f)
        val untransformed = flipVertically * crop
        for (horizontal in listOf(identity, flipHorizontally)) {
            for (vertical in listOf(identity, flipVertically)) {
                for (turn in listOf(identity, quarterTurn)) {
                    val bufferTransform = horizontal * vertical * turn
                    assertSame(
                        untransformed,
                        FrameGeometry.sensorSampling(untransformed * bufferTransform),
                    )
                }
            }
        }
    }

    @Test
    fun aMatrixIsReadFromAndWrittenInColumnOrder() {
        val read =
            Affine.fromColumnMajor(
                floatArrayOf(1f, 2f, 0f, 0f, 3f, 4f, 0f, 0f, 0f, 0f, 1f, 0f, 5f, 6f, 0f, 1f)
            )
        assertEquals(1f * 10 + 3f * 100 + 5f, read.x(10f, 100f), 0f)
        assertEquals(2f * 10 + 4f * 100 + 6f, read.y(10f, 100f), 0f)
        assertEquals(listOf(1f, 2f, 0f, 3f, 4f, 0f, 5f, 6f, 1f), read.columnMajor().toList())
    }
}
