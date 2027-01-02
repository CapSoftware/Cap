package so.cap.mobile.app

import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.CapApiError
import so.cap.mobile.designsystem.CapIcons

@OptIn(ExperimentalCoroutinesApi::class)
class ToastCenterTest {
    @Test
    fun showDefaultsToASuccessToastWithACheckmark() = runTest {
        val center = ToastCenter(backgroundScope)

        center.show("Link copied")

        val toast = center.current.value
        assertEquals("Link copied", toast?.message)
        assertEquals(Toast.Style.Success, toast?.style)
        assertEquals(CapIcons.CheckCircle, toast?.icon)
    }

    @Test
    fun aToastDismissesItselfAfterTwoPointFourSeconds() = runTest {
        val center = ToastCenter(backgroundScope)
        center.show("Link copied")

        advanceTimeBy(2399.milliseconds)
        runCurrent()
        assertEquals("Link copied", center.current.value?.message)

        advanceTimeBy(1.milliseconds)
        runCurrent()
        assertNull(center.current.value)
    }

    @Test
    fun anErrorToastStaysForFourSeconds() = runTest {
        val center = ToastCenter(backgroundScope)
        center.show("Something went wrong.", style = Toast.Style.Error)

        advanceTimeBy(3999.milliseconds)
        runCurrent()
        assertEquals("Something went wrong.", center.current.value?.message)

        advanceTimeBy(1.milliseconds)
        runCurrent()
        assertNull(center.current.value)
    }

    @Test
    fun aMessageThatTakesTwoLinesStaysForFourSecondsToo() = runTest {
        val center = ToastCenter(backgroundScope)
        val long = "Cap closed while you were recording, so it ends at 0:14. It's saved."
        center.show(long, style = Toast.Style.Info)

        advanceTimeBy(3999.milliseconds)
        runCurrent()
        assertEquals(long, center.current.value?.message)

        advanceTimeBy(1.milliseconds)
        runCurrent()
        assertNull(center.current.value)
    }

    @Test
    fun anApiErrorShowsItsDescriptionAsAnErrorToast() = runTest {
        val center = ToastCenter(backgroundScope)

        center.show(CapApiError.Offline)

        val toast = center.current.value
        assertEquals("You're offline. Check your connection and try again.", toast?.message)
        assertEquals(Toast.Style.Error, toast?.style)
        assertEquals(CapIcons.Warning, toast?.icon)
    }

    @Test
    fun aCancelledApiErrorShowsNothing() = runTest {
        val center = ToastCenter(backgroundScope)

        center.show(CapApiError.Cancelled)

        assertNull(center.current.value)
    }

    @Test
    fun aNewToastReplacesTheCurrentOneAndRestartsTheTimer() = runTest {
        val center = ToastCenter(backgroundScope)
        center.show("First")
        advanceTimeBy(2000.milliseconds)

        center.show("Second")
        assertEquals("Second", center.current.value?.message)

        advanceTimeBy(2399.milliseconds)
        runCurrent()
        assertEquals("Second", center.current.value?.message)

        advanceTimeBy(1.milliseconds)
        runCurrent()
        assertNull(center.current.value)
    }

    @Test
    fun oneThatStaysComesBackAfterAShorterOneAndGoesWhenItIsDismissed() = runTest {
        val center = ToastCenter(backgroundScope)
        val staying = center.show("Your edit didn't save", stays = true)
        advanceTimeBy(60_000.milliseconds)
        assertEquals("Your edit didn't save", center.current.value?.message)

        center.show("Link copied")
        assertEquals("Link copied", center.current.value?.message)
        advanceTimeBy(2400.milliseconds)
        runCurrent()
        assertEquals("Your edit didn't save", center.current.value?.message)

        center.dismiss(staying)
        assertNull(center.current.value)
    }

    @Test
    fun dismissClearsTheCurrentToast() = runTest {
        val center = ToastCenter(backgroundScope)
        center.show("Link copied")

        center.dismiss(checkNotNull(center.current.value).id)

        assertNull(center.current.value)
    }

    @Test
    fun dismissIgnoresAToastThatWasAlreadyReplaced() = runTest {
        val center = ToastCenter(backgroundScope)
        center.show("First")
        val first = checkNotNull(center.current.value).id
        center.show("Second")

        center.dismiss(first)

        assertEquals("Second", center.current.value?.message)
    }
}
