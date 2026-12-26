package so.cap.mobile.features.settings

import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.sync.withLock
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.HeldReply
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples
import so.cap.mobile.app.SessionModel

class OrganizationSettingsModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private var server: ApiServer? = null
    private var switching: () -> Reply = {
        json(Samples.bootstrap(activeOrganizationId = "org_acme"))
    }
    private var stored = mapOf("org_cap" to organization("org_cap", "Cap"))

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun organization(
        id: String,
        name: String,
        domain: String? = null,
        icon: String? = "https://cap.so/icon.png",
    ): String {
        val allowed = domain?.let { "\"$it\"" } ?: "null"
        val iconUrl = icon?.let { "\"$it\"" } ?: "null"
        return """{"id":"$id","name":"$name","role":"owner","canManage":true,""" +
            """"iconUrl":$iconUrl,"allowedEmailDomain":$allowed,"customDomain":null,""" +
            """"domainVerified":false}"""
    }

    private fun session(handler: (RecordedRequest) -> Reply? = { null }): SessionModel {
        var active = "org_cap"
        val started = ApiServer { request ->
            handler(request)
                ?: when (request.path) {
                    "/api/mobile/bootstrap" ->
                        json(Samples.bootstrap(activeOrganizationId = active))
                    "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
                    "/api/mobile/user/active-organization" ->
                        switching().also { active = "org_acme" }
                    "/api/mobile/organization/settings" -> json(checkNotNull(stored[active]))
                    else -> json("{}", status = 404)
                }
        }
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        return SessionModel(api, SnapshotCache(folder.root), Samples.richie, clock.scope)
    }

    private suspend fun SessionModel.organizationModel(): OrganizationSettingsModel {
        start()?.join()
        return OrganizationSettingsModel(this).also { it.load() }
    }

    private fun saves() =
        checkNotNull(server).requests.filter {
            it.method == "PATCH" && it.path == "/api/mobile/organization/settings"
        }

    @Test
    fun aWorkspaceFromAnotherAccountContextCannotPopulateTheForm() = runBlocking {
        val session = session { request ->
            if (request.path == "/api/mobile/organization/settings") {
                json(organization("org_acme", "Acme Studio"))
            } else null
        }
        val model = session.organizationModel()
        assertNull(model.settings)
        assertTrue(model.name.text.isEmpty())
        assertFalse(model.canManage)
        model.name.setTextAndPlaceCursorAtEnd("Renamed")
        assertNull(model.save("Saved"))
        assertNull(model.changeIcon({ error("not sent") }, "Removed"))
        assertTrue(saves().isEmpty())
    }

    @Test
    fun aReadOnlyWorkspaceRejectsNameAndIconChanges() = runBlocking {
        val session = session { request ->
            if (request.path == "/api/mobile/organization/settings") {
                json(
                    organization("org_cap", "Cap")
                        .replace("\"canManage\":true", "\"canManage\":false")
                )
            } else null
        }
        val model = session.organizationModel()
        assertEquals("Cap", model.settings?.name)
        model.name.setTextAndPlaceCursorAtEnd("Renamed")
        assertFalse(model.canSave)
        assertNull(model.save("Saved"))
        assertNull(model.changeIcon({ error("not sent") }, "Removed"))
        assertTrue(saves().isEmpty())
    }

    @Test
    fun aSaveReachesTheAppEvenAfterTheScreenIsGone() = runBlocking {
        val held = HeldReply(json(organization("org_cap", "Renamed")))
        val session = session { request ->
            if (request.method == "PATCH" && request.path == "/api/mobile/organization/settings") {
                held.answer()
            } else {
                null
            }
        }
        val model = session.organizationModel()
        val bootstraps = checkNotNull(server).count("GET", "/api/mobile/bootstrap")
        model.name.setTextAndPlaceCursorAtEnd("Renamed")
        val screen = CoroutineScope(clock.scope.coroutineContext + Job())

        val started = CompletableDeferred<Job?>()
        screen.launch { started.complete(model.save("Saved")) }
        val work = checkNotNull(started.await())
        held.arrived.await()
        screen.cancel()
        held.release.complete(Unit)
        work.join()

        assertEquals(bootstraps + 1, checkNotNull(server).count("GET", "/api/mobile/bootstrap"))
        assertEquals("Saved", session.toasts.current.value?.message)
        assertFalse(model.isSaving)
    }

    @Test
    fun anIconChangeReachesTheAppEvenAfterTheScreenIsGone() = runBlocking {
        val held = HeldReply(json(organization("org_cap", "Cap", icon = null)))
        val session = session { if (it.method == "DELETE") held.answer() else null }
        val model = session.organizationModel()
        val bootstraps = checkNotNull(server).count("GET", "/api/mobile/bootstrap")
        val screen = CoroutineScope(clock.scope.coroutineContext + Job())

        val started = CompletableDeferred<Job?>()
        screen.launch {
            started.complete(model.changeIcon({ session.api.removeOrganizationIcon() }, "Removed"))
        }
        val work = checkNotNull(started.await())
        held.arrived.await()
        screen.cancel()
        held.release.complete(Unit)
        work.join()

        assertEquals(bootstraps + 1, checkNotNull(server).count("GET", "/api/mobile/bootstrap"))
        assertEquals("Removed", session.toasts.current.value?.message)
        assertFalse(model.isUpdatingIcon)
    }

    @Test
    fun aNameSavedWhileTheIconChangesIsNotUndoneByTheIconAnswer() = runBlocking {
        val icon = HeldReply(json(organization("org_cap", "Cap", icon = null)))
        val answered = CopyOnWriteArrayList<String>()
        val session = session { request ->
            when {
                request.method == "DELETE" -> icon.answer()
                request.method == "PATCH" && request.path == "/api/mobile/organization/settings" ->
                    json(organization("org_cap", "Renamed", icon = null))
                else -> null
            }?.also { answered += request.method }
        }
        val model = session.organizationModel()

        val removing =
            checkNotNull(model.changeIcon({ session.api.removeOrganizationIcon() }, "Removed"))
        icon.arrived.await()
        model.name.setTextAndPlaceCursorAtEnd("Renamed")
        val saving = checkNotNull(model.save("Saved"))
        session.api.plan()
        icon.release.complete(Unit)
        removing.join()
        saving.join()

        assertEquals(listOf("DELETE", "PATCH"), answered)
        assertEquals("Renamed", model.settings?.name)
        assertEquals("Renamed", model.name.text.toString())
    }

    @Test
    fun aSaveQueuedBehindAnIconChangeReachesItsOrganizationBeforeASwitch() = runBlocking {
        stored = stored + ("org_acme" to organization("org_acme", "Acme Studio"))
        val icon = HeldReply(json(organization("org_cap", "Cap", icon = null)))
        val session = session { request ->
            when {
                request.method == "DELETE" -> icon.answer()
                request.method == "PATCH" && request.path == "/api/mobile/organization/settings" ->
                    json(organization("org_cap", "Renamed", icon = null))
                else -> null
            }
        }
        val model = session.organizationModel()
        val acme = checkNotNull(session.bootstrap).organizations.first { it.id == "org_acme" }

        val removing =
            checkNotNull(model.changeIcon({ session.api.removeOrganizationIcon() }, "Removed"))
        icon.arrived.await()
        model.name.setTextAndPlaceCursorAtEnd("Renamed")
        val saving = checkNotNull(model.save("Saved"))
        val switch = checkNotNull(session.switchOrganization(acme))
        session.api.plan()
        icon.release.complete(Unit)
        removing.join()
        saving.join()
        switch.join()

        assertEquals(
            listOf(
                "DELETE /api/mobile/organization/settings/icon",
                "PATCH /api/mobile/organization/settings",
                "PATCH /api/mobile/user/active-organization",
            ),
            checkNotNull(server)
                .requests
                .filter { it.method != "GET" && it.path != "/api/desktop/plan" }
                .map { "${it.method} ${it.path}" },
        )
        assertEquals("org_acme", session.organizationId)
    }

    @Test
    fun aRefreshAskedForBeforeASaveDoesNotBringTheOldNameBack() = runBlocking {
        val read = HeldReply(json(organization("org_cap", "Cap")))
        val holding = AtomicBoolean(false)
        val session = session { request ->
            when {
                request.method == "GET" &&
                    request.path == "/api/mobile/organization/settings" &&
                    holding.get() -> read.answer()
                request.method == "PATCH" && request.path == "/api/mobile/organization/settings" ->
                    json(organization("org_cap", "Renamed"))
                else -> null
            }
        }
        val model = session.organizationModel()
        holding.set(true)

        val refresh = clock.scope.launch { model.load() }
        read.arrived.await()
        model.name.setTextAndPlaceCursorAtEnd("Renamed")
        checkNotNull(model.save("Saved")).join()
        read.release.complete(Unit)
        refresh.join()

        assertEquals("Renamed", model.settings?.name)
        assertEquals("Renamed", model.name.text.toString())
    }

    @Test
    fun changingTheIconOrRefreshingKeepsTheDrafts() = runBlocking {
        val session = session { request ->
            if (request.method == "DELETE") {
                json(organization("org_cap", "Cap", icon = null))
            } else {
                null
            }
        }
        val model = session.organizationModel()
        model.name.setTextAndPlaceCursorAtEnd("Draft name")
        model.domain.setTextAndPlaceCursorAtEnd("draft.so")

        checkNotNull(model.changeIcon({ session.api.removeOrganizationIcon() }, "Removed")).join()
        assertNull(model.settings?.iconUrl)
        assertEquals("Draft name", model.name.text.toString())
        assertEquals("draft.so", model.domain.text.toString())

        stored = mapOf("org_cap" to organization("org_cap", "Cap", domain = "cap.so"))
        model.name.setTextAndPlaceCursorAtEnd("Cap")
        model.load()
        assertEquals("Cap", model.name.text.toString())
        assertEquals("draft.so", model.domain.text.toString())
        assertTrue(model.canSave)
    }

    @Test
    fun aRefusedSaveGoesBackToTheSavedSettingsEverywhere() = runBlocking {
        val refusal = HeldReply(Reply(500))
        val session = session { request ->
            if (request.method == "PATCH" && request.path == "/api/mobile/organization/settings") {
                refusal.answer()
            } else null
        }
        val model = session.organizationModel()
        model.name.setTextAndPlaceCursorAtEnd("Renamed")

        val work = checkNotNull(model.save("Saved"))
        refusal.arrived.await()
        assertEquals("Renamed", model.settings?.name)
        assertEquals("Renamed", session.bootstrap?.organizations?.first()?.name)
        refusal.release.complete(Unit)
        work.join()

        assertEquals("Cap", model.settings?.name)
        assertEquals("Cap", model.name.text.toString())
        assertEquals("Cap", session.bootstrap?.organizations?.first()?.name)
        assertFalse(model.isSaving)
    }

    @Test
    fun theLastSettingsShowBeforeTheServerAnswersAndWhenItCannot() = runBlocking {
        var reachable = true
        val session = session { request ->
            if (request.path == "/api/mobile/organization/settings" && !reachable) Reply(500)
            else null
        }
        session.organizationModel()
        reachable = false

        val model = OrganizationSettingsModel(session)
        model.load()

        assertEquals("Cap", model.settings?.name)
        assertEquals(CapApiError.Server(500), model.loadError)

        reachable = true
        model.load()
        assertNull(model.loadError)
    }

    @Test
    fun undoGivesBackBothFieldsAndSaysNothing() = runBlocking {
        stored = mapOf("org_cap" to organization("org_cap", "Cap", domain = "cap.so"))
        val changed = organization("org_cap", "Cap Studio", domain = "cap.so, cap.com")
        val undone = HeldReply(json(stored.getValue("org_cap")))
        val session = session { request ->
            when {
                request.method != "PATCH" -> null
                "Cap Studio" in request.body -> json(changed)
                else -> undone.answer()
            }
        }
        val model = session.organizationModel()
        model.name.setTextAndPlaceCursorAtEnd("Cap Studio")
        model.domain.setTextAndPlaceCursorAtEnd("cap.so, cap.com")
        checkNotNull(model.save("Saved", undo = "Undo")).join()
        val toast = checkNotNull(session.toasts.current.value)
        assertEquals("Saved", toast.message)
        assertEquals("Cap Studio", model.settings?.name)

        session.toasts.dismiss(toast.id)
        checkNotNull(toast.action).run()
        undone.arrived.await()
        undone.release.complete(Unit)
        session.organizationWrites.withLock {}

        assertEquals(2, saves().size)
        assertEquals("Cap", model.settings?.name)
        assertEquals("cap.so", model.settings?.allowedEmailDomain)
        assertEquals("Cap", model.name.text.toString())
        assertEquals("cap.so", model.domain.text.toString())
        assertNull(session.toasts.current.value)
    }

    @Test
    fun theEmailRestrictionTakesTheEntriesTheServerAccepts() = runBlocking {
        stored =
            mapOf("org_cap" to organization("org_cap", "Cap", domain = "richie@cap.so, cap.so"))
        val session = session { request ->
            if (request.method == "PATCH" && request.path == "/api/mobile/organization/settings") {
                json(organization("org_cap", "Renamed", domain = "richie@cap.so, cap.so"))
            } else {
                null
            }
        }
        val model = session.organizationModel()
        assertTrue(model.domainIsValid)
        assertFalse(model.canSave)

        model.name.setTextAndPlaceCursorAtEnd("Renamed")
        assertTrue(model.canSave)
        checkNotNull(model.save("Saved")).join()
        assertEquals(
            """{"name":"Renamed","allowedEmailDomain":"richie@cap.so, cap.so"}""",
            saves().single().body,
        )

        model.domain.setTextAndPlaceCursorAtEnd(" Cap.so,Example.COM ")
        assertTrue(model.domainIsValid)
        assertEquals("cap.so, example.com", model.normalizedDomain)
        model.domain.setTextAndPlaceCursorAtEnd("cap.so, not a domain")
        assertFalse(model.domainIsValid)
        model.domain.setTextAndPlaceCursorAtEnd("cap.so,")
        assertFalse(model.domainIsValid)
        assertFalse(model.canSave)
    }

    @Test
    fun nothingIsSavedWhileTheOrganizationIsChangingAndTheFormFollowsTheNewOne() = runBlocking {
        stored = stored + ("org_acme" to organization("org_acme", "Acme Studio"))
        val held = HeldReply(json(Samples.bootstrap(activeOrganizationId = "org_acme")))
        switching = held::answer
        val session = session()
        val model = session.organizationModel()
        model.name.setTextAndPlaceCursorAtEnd("Renamed")
        assertTrue(model.canSave)
        val acme = checkNotNull(session.bootstrap).organizations.first { it.id == "org_acme" }

        val switch = checkNotNull(session.switchOrganization(acme))
        held.arrived.await()
        assertFalse(model.canSave)
        assertNull(model.save("Saved"))
        assertNull(model.changeIcon({ error("not sent") }, "Removed"))

        held.release.complete(Unit)
        switch.join()
        assertFalse(model.canSave)
        assertNull(model.save("Saved"))

        model.load()
        assertEquals("org_acme", model.settings?.id)
        assertEquals("Acme Studio", model.name.text.toString())
        assertTrue(saves().isEmpty())
    }
}
