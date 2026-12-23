package so.cap.mobile.features.cap

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ComposerRowsTest {
    @Test
    fun aPinOrReplyRowNeedsAFullTouchTargetAboveTheField() {
        assertFalse(canStackComposerRows(103.dp))
        assertTrue(canStackComposerRows(104.dp))
    }
}
