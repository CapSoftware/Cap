package so.cap.mobile.services

import org.junit.Assert.assertEquals
import org.junit.Test

class WidgetShapeTest {
    @Test
    fun aSingleCellIsOneButton() {
        assertEquals(WidgetLayout.Button, widgetShape(57f, 90f).layout)
        assertEquals(WidgetLayout.Button, widgetShape(140f, 90f).layout)
    }

    @Test
    fun aNarrowTallWidgetStacksTheThreeStarts() {
        assertEquals(WidgetShape(WidgetLayout.Column, starts = 3), widgetShape(150f, 200f))
    }

    @Test
    fun aRowDropsTheThirdStartAndTheDetailBeforeItSqueezesThem() {
        assertEquals(WidgetShape(WidgetLayout.Row, starts = 2), widgetShape(220f, 50f))
        assertEquals(
            WidgetShape(WidgetLayout.Row, starts = 3, details = true),
            widgetShape(340f, 90f),
        )
    }

    @Test
    fun aTallerWidgetShowsOnlyWholeRowsAndNeverMoreThanFive() {
        assertEquals(1, widgetShape(340f, 140f).caps)
        assertEquals(2, widgetShape(340f, 190f).caps)
        assertEquals(2, widgetShape(340f, 230f).caps)
        assertEquals(5, widgetShape(340f, 900f).caps)
    }
}
