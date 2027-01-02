package so.cap.mobile

import androidx.activity.compose.setContent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.features.settings.LoadWhenOnline

class LoadWhenOnlineTest {
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    private var online by mutableStateOf(true)
    private var failed by mutableStateOf(true)
    private var loads = 0

    private fun show() = compose.runOnUiThread {
        compose.activity.setContent { LoadWhenOnline(failed, online) { loads++ } }
    }

    private fun after(change: () -> Unit): Int {
        compose.runOnIdle(change)
        return compose.runOnIdle { loads }
    }

    @Test
    fun aPageThatFailedWithoutANetworkLoadsOnceWhenItReturns() {
        online = false
        show()
        assertEquals(0, after {})
        assertEquals(1, after { online = true })
        assertEquals(1, after { failed = false })
    }

    @Test
    fun aFailureWithANetworkWaitsForThePerson() {
        show()
        assertEquals(0, after {})
        assertEquals(0, after { online = false })
        assertEquals(1, after { online = true })
    }

    @Test
    fun aFailureThatArrivesAfterTheNetworkCameBackLoadsToo() {
        failed = false
        online = false
        show()
        assertEquals(0, after { online = true })
        assertEquals(1, after { failed = true })
    }

    @Test
    fun aPageThatLoadedWhileOfflineIsLeftAlone() {
        failed = false
        online = false
        show()
        assertEquals(0, after { online = true })
    }
}
