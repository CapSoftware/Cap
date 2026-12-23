package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class SharedNameTest {
    @Test
    fun namesACameraOrAnAppMadeUpAreNotTitles() {
        for (name in
            listOf(
                "VID_20261223_141502",
                "PXL_20261223_141502123",
                "IMG_4021",
                "Screenshot_20261223-141502",
                "Screenshot_20261223-141502.com.android.chrome",
                "Screen_Recording_20261223_141502",
                "WhatsApp Video 2026-12-23 at 14.15.02",
                "1000004312",
                "8f14e45f-ceea-467a-9b36-34a9f1c0d1aa",
                " ",
                null,
            )) {
            assertNull(name, SharedName.readable(name))
        }
    }

    @Test
    fun aNameSomeoneWroteIsKept() {
        assertEquals("Checkout bug repro", SharedName.readable("Checkout_bug_repro"))
        assertEquals("Q4 plan", SharedName.readable("Q4 plan"))
        assertEquals("Demo 2", SharedName.readable("Demo 2"))
        assertEquals("Video for Sam", SharedName.readable("Video for Sam"))
    }
}
