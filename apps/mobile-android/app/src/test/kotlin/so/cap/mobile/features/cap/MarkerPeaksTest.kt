package so.cap.mobile.features.cap

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.TimelineMarker

class MarkerPeaksTest {
    private fun marker(id: String, position: Double, count: Int) =
        TimelineMarker(id, position * 100, position, listOf(id), emptyList(), emptyList(), count, 0)

    @Test
    fun peaksAreTheBusiestMomentsFarEnoughApartInTimeOrder() {
        val markers =
            listOf(
                marker("a", 0.10, 4),
                marker("b", 0.12, 9),
                marker("c", 0.50, 2),
                marker("d", 0.80, 9),
                marker("e", 0.90, 1),
            )

        assertEquals(listOf("b", "c", "d"), markerPeaks(markers, 300f, 3).map { it.id })
        assertEquals(listOf("b", "d"), markerPeaks(markers, 300f, 2).map { it.id })
        assertEquals(listOf("b"), markerPeaks(markers, 30f, 3).map { it.id })
    }

    @Test
    fun equalPeaksPreferTheEarlierMoment() {
        val markers = listOf(marker("late", 0.6, 3), marker("early", 0.59, 3))

        assertEquals(listOf("early"), markerPeaks(markers, 300f, 3).map { it.id })
    }
}
