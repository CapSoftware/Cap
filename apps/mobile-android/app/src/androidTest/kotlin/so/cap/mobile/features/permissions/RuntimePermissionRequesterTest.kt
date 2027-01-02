package so.cap.mobile.features.permissions

import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TestTimeSource
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.PermissionMemory
import so.cap.mobile.DebugCapApplication
import so.cap.mobile.FreshAppState

@RunWith(AndroidJUnit4::class)
class RuntimePermissionRequesterTest {
    @get:Rule val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<DebugCapApplication>()
    private val firstRun = app.services.firstRun
    private val clock = TestTimeSource()
    private val allowed = mutableSetOf<RuntimeAppPermission>()
    private val refusedOnce = mutableSetOf<RuntimeAppPermission>()
    private val askedAndroid = mutableListOf<RuntimeAppPermission>()
    private val openedSettings = mutableListOf<RuntimeAppPermission>()
    private val outcomes = mutableListOf<PermissionOutcome>()
    private val requester =
        RuntimePermissionRequester(
            preferences = firstRun,
            isGranted = allowed::contains,
            shouldShowRationale = refusedOnce::contains,
            launch = askedAndroid::add,
            openSettings = openedSettings::add,
            timeSource = clock,
        )

    private fun eachPermission(check: (RuntimeAppPermission) -> Unit) {
        for (permission in RuntimeAppPermission.entries.filter { it.required() }) {
            firstRun.reset()
            allowed.clear()
            refusedOnce.clear()
            askedAndroid.clear()
            openedSettings.clear()
            outcomes.clear()
            check(permission)
        }
    }

    private fun goToSettings(permission: RuntimeAppPermission) {
        firstRun.setPermissionMemory(permission.manifestPermission, PermissionMemory.Blocked)
        requester.ask(permission, outcomes::add)
        requester.allow()
        assertEquals(listOf(permission), openedSettings)
    }

    private fun androidAnswers(permission: RuntimeAppPermission, after: Duration) {
        clock += after
        requester.result(mapOf(permission.manifestPermission to (permission in allowed)))
    }

    @Test
    fun allowedInSettingsCarriesOn() = eachPermission { permission ->
        goToSettings(permission)

        allowed += permission
        requester.resumed()

        assertEquals(listOf(PermissionOutcome.Granted), outcomes)
        assertNull(requester.prime)
    }

    @Test
    fun stillOffAfterSettingsKeepsTheWayBackToThem() = eachPermission { permission ->
        goToSettings(permission)

        requester.resumed()
        assertEquals(PermissionPrime(permission, permanentlyDenied = true), requester.prime)
        androidAnswers(permission, after = 40.milliseconds)

        assertEquals(PermissionPrime(permission, permanentlyDenied = true), requester.prime)
        assertEquals(emptyList<PermissionOutcome>(), outcomes)
        requester.allow()
        assertEquals(listOf(permission, permission), openedSettings)
    }

    @Test
    fun aSlowPhoneThatStaysSilentKeepsTheWayBackToo() = eachPermission { permission ->
        goToSettings(permission)

        requester.resumed()
        androidAnswers(permission, after = 2.seconds)

        assertEquals(PermissionPrime(permission, permanentlyDenied = true), requester.prime)
        assertEquals(emptyList<PermissionOutcome>(), outcomes)
    }

    @Test
    fun notNowAfterSettingsCarriesOnWithout() = eachPermission { permission ->
        goToSettings(permission)
        requester.resumed()
        androidAnswers(permission, after = 40.milliseconds)

        requester.notNow()

        assertEquals(listOf(PermissionOutcome.Denied), outcomes)
        requester.ask(permission, outcomes::add)
        assertEquals(PermissionPrime(permission, permanentlyDenied = true), requester.prime)
    }

    @Test
    fun askEveryTimeInSettingsBringsAndroidsQuestionStraightAway() = eachPermission { permission ->
        goToSettings(permission)

        requester.resumed()
        assertEquals(listOf(permission), askedAndroid)
        allowed += permission
        androidAnswers(permission, after = 2.seconds)

        assertEquals(listOf(PermissionOutcome.Granted), outcomes)
    }

    @Test
    fun aNoToThatQuestionIsANoAndNotABlock() = eachPermission { permission ->
        goToSettings(permission)

        requester.resumed()
        refusedOnce += permission
        androidAnswers(permission, after = 2.seconds)

        assertEquals(listOf(PermissionOutcome.Denied), outcomes)
        requester.ask(permission, outcomes::add)
        assertEquals(PermissionPrime(permission, permanentlyDenied = false), requester.prime)
    }

    @Test
    fun aLateAnswerDoesNotSettleTheNextQuestion() {
        goToSettings(RuntimeAppPermission.Microphone)
        requester.resumed()
        requester.notNow()

        requester.ask(RuntimeAppPermission.Camera, outcomes::add)
        androidAnswers(RuntimeAppPermission.Microphone, after = 40.milliseconds)

        assertEquals(RuntimeAppPermission.Camera, requester.prime?.permission)
        assertEquals(listOf(PermissionOutcome.Denied), outcomes)
    }
}
