package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FilmFoldTest {
    private val whole = EditTimeline(60.0)
    private val cut = EditTimeline(60.0, listOf(EditRange(0.0, 10.0), EditRange(30.0, 60.0)))

    private fun FilmFold.starts(progress: Double): List<Double> =
        DoubleArray(size + 1).also { positions(progress, it) }.toList()

    @Test
    fun atRestTheFilmIsTheTimeline() {
        val film = FilmFold(cut, 25.0)
        assertEquals(listOf(0.0, 10.0, 40.0), film.starts(1.0))
        assertEquals(25.0, film.hand(1.0), 1e-9)
    }

    @Test
    fun aRemovedPartClosesUpAndTheHandStaysOnItsPicture() {
        val fold = FilmFold(whole, 45.0).towards(cut, cut.outputTime(45.0), 1.0)
        assertEquals(listOf(0.0, 10.0, 30.0, 60.0), fold.starts(0.0))
        assertEquals(listOf(0.0, 10.0, 20.0, 50.0), fold.starts(0.5))
        assertEquals(listOf(0.0, 10.0, 10.0, 40.0), fold.starts(1.0))
        assertEquals(45.0, fold.hand(0.0), 1e-9)
        assertEquals(35.0, fold.hand(0.5), 1e-9)
        assertEquals(25.0, fold.hand(1.0), 1e-9)
        assertEquals(-1, fold.piece(1).part)
        assertEquals(1, fold.piece(2).part)
    }

    @Test
    fun aPartThatComesBackGrowsFromItsSeam() {
        val fold = FilmFold(cut, 10.0).towards(whole, 10.0, 1.0)
        assertEquals(listOf(0.0, 10.0, 10.0, 40.0), fold.starts(0.0))
        assertEquals(listOf(0.0, 10.0, 30.0, 60.0), fold.starts(1.0))
        assertEquals(10.0, fold.hand(0.5), 1e-9)
    }

    @Test
    fun undoingHalfwayCarriesOnFromThere() {
        val closing = FilmFold(whole, 45.0).towards(cut, 25.0, 1.0)
        val opening = closing.towards(whole, 45.0, 0.5)
        assertEquals(closing.starts(0.5), opening.starts(0.0))
        assertEquals(closing.hand(0.5), opening.hand(0.0), 1e-9)
        assertEquals(45.0, opening.hand(1.0), 1e-9)
    }

    @Test
    fun aHandLeftOffTheFilmComesBackToIt() {
        val trimmed = EditTimeline(60.0, listOf(EditRange(5.0, 60.0)))
        val fold = FilmFold(trimmed, -5.0).towards(trimmed, 0.0, 1.0)
        assertEquals(-5.0, fold.hand(0.0), 1e-9)
        assertEquals(-2.5, fold.hand(0.5), 1e-9)
        assertEquals(0.0, fold.hand(1.0), 1e-9)
    }

    @Test
    fun aFilmThatWasMovedSinceStartsFromWhereItIs() {
        val split = checkNotNull(whole.splitting(20.0))
        val fold = FilmFold(whole, 0.0).towards(split, 20.0, 1.0, from = 20.0)
        assertEquals(20.0, fold.hand(0.0), 1e-9)
        assertEquals(20.0, fold.hand(0.5), 1e-9)
        assertEquals(20.0, fold.hand(1.0), 1e-9)
    }

    @Test
    fun theMarkOfARemovedPartStaysOnItWhileItCloses() {
        val removed = EditRange(10.0, 30.0)
        val fold = FilmFold(whole, 45.0).towards(cut, cut.outputTime(45.0), 1.0)

        assertEquals(10.0, fold.place(removed.start, 0.5), 1e-9)
        assertEquals(20.0, fold.place(removed.end, 0.5), 1e-9)
        assertEquals(10.0, fold.place(removed.end, 1.0), 1e-9)
        assertTrue(fold.isLeaving(removed))
        assertFalse(FilmFold(cut, 0.0).isLeaving(removed))
    }

    @Test
    fun aMarkThatWasThereIsNotLeavingAgain() {
        val more = EditTimeline(60.0, listOf(EditRange(0.0, 10.0), EditRange(30.0, 40.0)))
        val fold = FilmFold(cut, 0.0).towards(more, 0.0, 1.0)

        assertFalse(fold.isLeaving(EditRange(10.0, 30.0)))
        assertTrue(fold.isLeaving(EditRange(40.0, 60.0)))
    }

    @Test
    fun aFrameAroundTheFilmClosesWithIt() {
        val trimmed = EditTimeline(60.0, listOf(EditRange(20.0, 60.0)))
        val fold = FilmFold(whole, 20.0).towards(trimmed, 0.0, 1.0)
        assertEquals(0.0, fold.edge(0.0, 20.0, 0.0), 1e-9)
        assertEquals(fold.place(0.0, 0.5), fold.edge(0.0, 20.0, 0.5), 1e-9)
        assertEquals(60.0, fold.edge(60.0, 60.0, 0.0), 1e-9)
        assertEquals(50.0, fold.edge(60.0, 60.0, 0.5), 1e-9)
        assertEquals(50.0, fold.length(0.5), 1e-9)
    }

    @Test
    fun aFrameThatPicksOutAPartOfTheSameFilmTravelsToIt() {
        val split = EditTimeline(60.0, listOf(EditRange(0.0, 20.0), EditRange(20.0, 60.0)))
        val fold = FilmFold(whole, 20.0).towards(split, 20.0, 1.0)
        assertEquals(0.0, fold.edge(0.0, 20.0, 0.0), 1e-9)
        assertEquals(10.0, fold.edge(0.0, 20.0, 0.5), 1e-9)
        assertEquals(20.0, fold.edge(0.0, 20.0, 1.0), 1e-9)
    }
}
