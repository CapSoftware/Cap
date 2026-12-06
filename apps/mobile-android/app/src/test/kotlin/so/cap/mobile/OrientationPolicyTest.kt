package so.cap.mobile

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class OrientationPolicyTest {
    @Test
    fun aWindowThatShowsTwoPanesInLandscapeCanRotateWhenHeldUpright() {
        assertTrue(allowsRotation(widthDp = 540f, heightDp = 1212f))
        assertTrue(allowsRotation(widthDp = 1212f, heightDp = 540f))
    }

    @Test
    fun aPhoneStaysInPortraitWhicheverWayItIsHeld() {
        assertFalse(allowsRotation(widthDp = 411f, heightDp = 914f))
        assertFalse(allowsRotation(widthDp = 914f, heightDp = 411f))
    }

    @Test
    fun aTabletRotates() {
        assertTrue(allowsRotation(widthDp = 800f, heightDp = 1280f))
        assertTrue(allowsRotation(widthDp = 1280f, heightDp = 800f))
    }
}
