package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class UndoHistoryTest {
    @Test
    fun undoesAndRedoesInOrder() {
        val history = UndoHistory(1).applying(2).applying(3)
        val undone = history.undone()!!
        assertEquals(2, undone.current)
        assertTrue(undone.canRedo)
        assertEquals(3, undone.redone()!!.current)
        assertEquals(1, undone.undone()!!.current)
        assertNull(UndoHistory(1).undone())
        assertNull(UndoHistory(1).redone())
    }

    @Test
    fun aNewChangeClearsRedo() {
        val history = UndoHistory(1).applying(2).undone()!!.applying(5)
        assertFalse(history.canRedo)
        assertEquals(1, history.undone()!!.current)
    }

    @Test
    fun ignoresAChangeThatChangesNothing() {
        val history = UndoHistory(1)
        assertSame(history, history.applying(1))
    }

    @Test
    fun keepsTheLastHundredSteps() {
        var history = UndoHistory(0)
        for (step in 1..150) history = history.applying(step)
        var undone = 0
        while (true) {
            history = history.undone() ?: break
            undone++
        }
        assertEquals(100, undone)
        assertEquals(50, history.current)
    }
}
