package so.cap.mobile.features.cap

import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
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
import so.cap.kit.CapId
import so.cap.kit.ContentReportReason
import so.cap.kit.LinkAccess
import so.cap.kit.ShareTarget
import so.cap.kit.SharingAudience
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.HeldReply
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples
import so.cap.mobile.app.SessionModel
import so.cap.mobile.features.cap.CapDetailModelTest.Companion.detail

class CapManagementTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private var server: ApiServer? = null
    private lateinit var session: SessionModel

    @After
    fun stopTheServer() {
        server?.close()
    }

    private suspend fun loaded(
        cap: String = Samples.cap("cap_a"),
        capScope: CoroutineScope = clock.scope,
        handler: (RecordedRequest) -> Reply?,
    ): CapDetailModel {
        val started = ApiServer { request ->
            handler(request)
                ?: if (request.method == "GET" && request.path == "/api/mobile/caps/cap_a") {
                    json(detail(cap))
                } else {
                    json("{}", status = 404)
                }
        }
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        session = SessionModel(api, SnapshotCache(folder.root), Samples.richie, clock.scope)
        val model =
            CapDetailModel(
                ShareTarget(checkNotNull(CapId.parse("cap_a"))),
                api,
                OkHttpClient(),
                session,
                capScope,
            )
        model.load().join()
        return model
    }

    private fun sent(method: String, path: String) =
        checkNotNull(server).requests.filter { it.method == method && it.path == path }

    private val toast
        get() = session.toasts.current.value?.message

    private val CapDetailModel.cap
        get() = checkNotNull(detail).cap

    private fun withLink(cap: String, access: String, restricted: Boolean) =
        cap.dropLast(1) + ""","linkAccess":"$access","linkRestricted":$restricted}"""

    @Test
    fun makingACapPrivateShowsAtOnceAndSaysWhoCanView() = runBlocking {
        val held =
            HeldReply(json(Samples.cap("cap_a", isPublic = false, title = "From the server")))
        val model = loaded { if (it.path.endsWith("/sharing")) held.answer() else null }

        val change = checkNotNull(model.management.setPublic(false))
        held.arrived.await()
        assertFalse(model.cap.isPublic)
        assertTrue(model.management.updatingSharing)

        held.release.complete(Unit)
        change.join()
        assertEquals(
            """{"public":false}""",
            sent("PATCH", "/api/mobile/caps/cap_a/sharing").single().body,
        )
        assertEquals("Cap cap_a", model.cap.title)
        assertFalse(model.management.updatingSharing)
        assertEquals("Only you and your team can view", toast)
    }

    @Test
    fun makingACapPublicSaysAnyoneCanView() = runBlocking {
        val model =
            loaded(Samples.cap("cap_a", isPublic = false)) {
                if (it.path.endsWith("/sharing")) json(Samples.cap("cap_a")) else null
            }

        model.management.setPublic(true)?.join()

        assertTrue(model.cap.isPublic)
        assertEquals("Anyone with the link can view", toast)
    }

    @Test
    fun aRefusedSharingChangeKeepsARenameThatLandedMeanwhile() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val model =
            loaded(Samples.cap("cap_a", title = "Walkthrough")) {
                when {
                    it.path.endsWith("/sharing") -> held.answer()
                    it.path.endsWith("/title") -> json(Samples.cap("cap_a", title = "Renamed"))
                    else -> null
                }
            }

        val change = checkNotNull(model.management.setPublic(false))
        held.arrived.await()
        checkNotNull(model.management.rename("Renamed")).join()
        assertEquals("Renamed", model.cap.title)

        held.release.complete(Unit)
        change.join()
        assertEquals("Renamed", model.cap.title)
        assertTrue(model.cap.isPublic)
    }

    private suspend fun libraryOf(): LibraryModel {
        session.start()?.join()
        val library = session.library(checkNotNull(session.currentLibraryKey))
        library.loadIfNeeded().join()
        return library
    }

    private fun libraryRoutes(request: RecordedRequest, vararg caps: String): Reply? =
        when {
            request.path.startsWith("/api/mobile/caps?") -> json(Samples.page(caps.toList()))
            request.path == "/api/mobile/bootstrap" -> json(Samples.bootstrap())
            request.path == "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
            else -> null
        }

    @Test
    fun aRenameFinishesInTheLibraryAfterThePageIsGone() = runBlocking {
        val capScope = CoroutineScope(clock.scope.coroutineContext + SupervisorJob())
        val held = HeldReply(json(Samples.cap("cap_a", title = "Renamed")))
        val walkthrough = Samples.cap("cap_a", title = "Walkthrough")
        val model =
            loaded(walkthrough, capScope) {
                if (it.path.endsWith("/title")) held.answer() else libraryRoutes(it, walkthrough)
            }
        val library = libraryOf()

        val renaming = checkNotNull(model.management.rename("Renamed"))
        held.arrived.await()
        capScope.cancel()
        held.release.complete(Unit)

        assertNull(renaming.await())
        assertEquals(listOf("Renamed"), library.caps.map { it.title })
    }

    @Test
    fun aBlockFinishesInTheLibraryAfterThePageIsGone() = runBlocking {
        val capScope = CoroutineScope(clock.scope.coroutineContext + SupervisorJob())
        val held = HeldReply(json("""{"success":true}"""))
        val someoneElses = Samples.cap("cap_a", owned = false)
        val model =
            loaded(someoneElses, capScope) {
                if (it.path == "/api/mobile/user/blocks") {
                    held.answer()
                } else {
                    libraryRoutes(it, someoneElses)
                }
            }
        val library = libraryOf()

        val blocking = checkNotNull(model.management.blockOwner())
        held.arrived.await()
        capScope.cancel()
        held.release.complete(Unit)
        blocking.join()

        assertEquals(emptyList<String>(), library.caps.map { it.id })
        assertEquals("User blocked", toast)
    }

    @Test
    fun aSharingReplyOvertakenFromTheLibraryShowsTheNewerChoice() = runBlocking {
        val held = HeldReply(json(Samples.cap("cap_a", isPublic = false)))
        val sharing = AtomicInteger()
        val model = loaded {
            when {
                !it.path.endsWith("/sharing") -> libraryRoutes(it, Samples.cap("cap_a"))
                sharing.getAndIncrement() == 0 -> held.answer()
                else -> json(Samples.cap("cap_a", isPublic = true))
            }
        }
        val library = libraryOf()

        val detailChange = checkNotNull(model.management.setPublic(false))
        held.arrived.await()
        val libraryChange = checkNotNull(session.setPublic(library.caps.single(), isPublic = true))
        held.release.complete(Unit)
        detailChange.join()
        libraryChange.join()

        assertTrue(model.cap.isPublic)
        assertTrue(library.caps.single().isPublic)
    }

    @Test
    fun aDetailReadThatStartedBeforeARenameKeepsTheNewTitle() = runBlocking {
        val walkthrough = Samples.cap("cap_a", title = "Walkthrough")
        val held = HeldReply(json(detail(walkthrough)))
        val reads = AtomicInteger()
        val model =
            loaded(walkthrough) {
                when {
                    it.path.endsWith("/title") -> json(Samples.cap("cap_a", title = "Roadmap"))
                    it.method == "GET" &&
                        it.path == "/api/mobile/caps/cap_a" &&
                        reads.getAndIncrement() == 1 -> held.answer()
                    else -> libraryRoutes(it, walkthrough)
                }
            }
        val library = libraryOf()

        val refresh = model.refresh()
        held.arrived.await()
        checkNotNull(model.management.rename("Roadmap")).join()
        held.release.complete(Unit)
        refresh.join()

        assertEquals("Roadmap", model.cap.title)
        assertEquals("Roadmap", library.caps.single().title)
    }

    @Test
    fun aDetailReadThatStartedBeforeARenameStillShowsTheCapFinished() = runBlocking {
        val processing =
            Samples.cap("cap_a", title = "Walkthrough", upload = Samples.processing(40))
        val finished =
            Samples.cap("cap_a", title = "Walkthrough", upload = Samples.upload("complete"))
        val held = HeldReply(json(detail(finished)))
        val reads = AtomicInteger()
        val model =
            loaded(processing) {
                when {
                    it.path.endsWith("/title") ->
                        json(
                            Samples.cap("cap_a", title = "Roadmap", upload = Samples.processing(40))
                        )
                    it.method == "GET" &&
                        it.path == "/api/mobile/caps/cap_a" &&
                        reads.getAndIncrement() == 1 -> held.answer()
                    else -> libraryRoutes(it, processing)
                }
            }
        val library = libraryOf()

        val refresh = model.refresh()
        held.arrived.await()
        checkNotNull(model.management.rename("Roadmap")).join()
        held.release.complete(Unit)
        refresh.join()

        assertEquals("Roadmap", model.cap.title)
        assertFalse(model.cap.isProcessing)
        assertEquals("Roadmap", library.caps.single().title)
        assertFalse(library.caps.single().isProcessing)
    }

    @Test
    fun aDetailReadThatStartedBeforeARenameKeepsALaterSharingChangeInTheLibrary() = runBlocking {
        val walkthrough = Samples.cap("cap_a", title = "Walkthrough")
        val held = HeldReply(json(detail(walkthrough)))
        val reads = AtomicInteger()
        val model =
            loaded(walkthrough) {
                when {
                    it.path.endsWith("/title") -> json(Samples.cap("cap_a", title = "Roadmap"))
                    it.path.endsWith("/sharing") ->
                        json(Samples.cap("cap_a", title = "Roadmap", isPublic = false))
                    it.method == "GET" &&
                        it.path == "/api/mobile/caps/cap_a" &&
                        reads.getAndIncrement() == 1 -> held.answer()
                    else -> libraryRoutes(it, walkthrough)
                }
            }
        val library = libraryOf()

        val refresh = model.refresh()
        held.arrived.await()
        checkNotNull(model.management.rename("Roadmap")).join()
        checkNotNull(session.setPublic(library.caps.single(), isPublic = false)).join()
        held.release.complete(Unit)
        refresh.join()

        assertEquals("Roadmap", model.cap.title)
        assertEquals("Roadmap", library.caps.single().title)
        assertFalse(library.caps.single().isPublic)
    }

    @Test
    fun aSharingReplyThatLandsAfterARenameKeepsTheNewTitle() = runBlocking {
        val held = HeldReply(json(Samples.cap("cap_a", title = "Walkthrough", isPublic = false)))
        val walkthrough = Samples.cap("cap_a", title = "Walkthrough")
        val model =
            loaded(walkthrough) {
                when {
                    it.path.endsWith("/sharing") -> held.answer()
                    it.path.endsWith("/title") -> json(Samples.cap("cap_a", title = "Roadmap"))
                    else -> libraryRoutes(it, walkthrough)
                }
            }
        val library = libraryOf()

        val sharing = checkNotNull(model.management.setPublic(false))
        held.arrived.await()
        checkNotNull(model.management.rename("Roadmap")).join()
        held.release.complete(Unit)
        sharing.join()

        assertEquals("Roadmap", model.cap.title)
        assertFalse(model.cap.isPublic)
        assertEquals(listOf("Roadmap"), library.caps.map { it.title })
        assertFalse(library.caps.single().isPublic)
    }

    @Test
    fun aRenameReplyThatLandsAfterASharingChangeKeepsTheNewSharing() = runBlocking {
        val held = HeldReply(json(Samples.cap("cap_a", title = "Roadmap", isPublic = true)))
        val walkthrough = Samples.cap("cap_a", title = "Walkthrough")
        val model =
            loaded(walkthrough) {
                when {
                    it.path.endsWith("/title") -> held.answer()
                    it.path.endsWith("/sharing") -> json(Samples.cap("cap_a", isPublic = false))
                    else -> libraryRoutes(it, walkthrough)
                }
            }
        val library = libraryOf()

        val renaming = checkNotNull(model.management.rename("Roadmap"))
        held.arrived.await()
        checkNotNull(model.management.setPublic(false)).join()
        held.release.complete(Unit)
        renaming.join()

        assertEquals("Roadmap", model.cap.title)
        assertFalse(model.cap.isPublic)
        assertEquals(listOf("Roadmap"), library.caps.map { it.title })
        assertFalse(library.caps.single().isPublic)
    }

    @Test
    fun aRefusedChangeIsUndoneAndSaysWhy() = runBlocking {
        val model = loaded { if (it.path.endsWith("/sharing")) json("{}", status = 500) else null }

        model.management.setPublic(false)?.join()

        assertTrue(model.cap.isPublic)
        assertEquals(CapApiError.Server(500).description, toast)
    }

    @Test
    fun aSecondChangeWaitsForTheFirstToFinish() = runBlocking {
        val held = HeldReply(json(Samples.cap("cap_a", isPublic = false)))
        val model = loaded { if (it.path.endsWith("/sharing")) held.answer() else null }

        val first = checkNotNull(model.management.setPublic(false))
        held.arrived.await()
        assertNull(model.management.setPublic(true))

        held.release.complete(Unit)
        first.join()
        assertEquals(1, sent("PATCH", "/api/mobile/caps/cap_a/sharing").size)
    }

    @Test
    fun theSharingAudienceUsesTheOrganisationRestrictionAndOverride() = runBlocking {
        val model = loaded {
            if (it.path == "/api/mobile/caps/cap_a/sharing/audience") {
                json("""{"hasOrganizationRestriction":true,"canOpenToAnyone":true}""")
            } else {
                null
            }
        }

        model.management.loadSharingAudience()?.join()

        assertEquals(
            SharingAudience(hasOrganizationRestriction = true, canOpenToAnyone = true),
            model.management.sharingAudience,
        )
    }

    @Test
    fun theSharingAudienceNeedsAnEmailRestriction() = runBlocking {
        val model = loaded {
            if (it.path == "/api/mobile/caps/cap_a/sharing/audience") {
                json("""{"hasOrganizationRestriction":false,"canOpenToAnyone":false}""")
            } else {
                null
            }
        }

        model.management.loadSharingAudience()?.join()

        assertEquals(
            SharingAudience(hasOrganizationRestriction = false, canOpenToAnyone = false),
            model.management.sharingAudience,
        )
    }

    @Test
    fun aFailedSharingAudienceLoadCanBeRetried() = runBlocking {
        val attempts = AtomicInteger()
        val model = loaded {
            if (it.path == "/api/mobile/caps/cap_a/sharing/audience") {
                if (attempts.getAndIncrement() == 0) {
                    json("{}", status = 500)
                } else {
                    json("""{"hasOrganizationRestriction":true,"canOpenToAnyone":false}""")
                }
            } else {
                null
            }
        }

        model.management.loadSharingAudience()?.join()

        assertNull(model.management.sharingAudience)
        assertEquals(CapApiError.Server(500), model.management.sharingAudienceError)

        model.management.loadSharingAudience()?.join()

        assertEquals(
            SharingAudience(hasOrganizationRestriction = true, canOpenToAnyone = false),
            model.management.sharingAudience,
        )
        assertNull(model.management.sharingAudienceError)
        assertEquals(2, sent("GET", "/api/mobile/caps/cap_a/sharing/audience").size)
    }

    @Test
    fun limitingTheLinkToTheOrganizationSaysSo() = runBlocking {
        val model =
            loaded(withLink(Samples.cap("cap_a"), "anyone", restricted = false)) {
                if (it.path.endsWith("/sharing")) {
                    json(withLink(Samples.cap("cap_a"), "restricted", restricted = true))
                } else {
                    null
                }
            }

        model.management.setLinkAccess(LinkAccess.RESTRICTED)?.join()

        assertEquals(
            """{"public":true,"linkAccess":"restricted"}""",
            sent("PATCH", "/api/mobile/caps/cap_a/sharing").single().body,
        )
        assertEquals(LinkAccess.RESTRICTED, model.cap.linkAccess)
        assertEquals("Only your organisation's emails can view", toast)
    }

    @Test
    fun restrictingAPrivateCapPublishesItBeforeChoosingTheAudience() = runBlocking {
        val writes = AtomicInteger()
        val model =
            loaded(Samples.cap("cap_a", isPublic = false)) {
                if (it.path.endsWith("/sharing")) {
                    val write = writes.getAndIncrement()
                    if (write == 0 && it.body.contains("linkAccess")) {
                        json("{}", status = 409)
                    } else if (write == 0) {
                        json(Samples.cap("cap_a"))
                    } else {
                        json(withLink(Samples.cap("cap_a"), "restricted", restricted = true))
                    }
                } else {
                    null
                }
            }

        model.management.setAudience(isPublic = true, LinkAccess.RESTRICTED)?.join()

        assertEquals(
            listOf("""{"public":true}""", """{"public":true,"linkAccess":"restricted"}"""),
            sent("PATCH", "/api/mobile/caps/cap_a/sharing").map { it.body },
        )
        assertEquals(LinkAccess.RESTRICTED, model.cap.linkAccess)
        assertEquals("Only your organisation's emails can view", toast)
    }

    @Test
    fun aRefusedAudienceChoiceIsMadePrivateAgain() = runBlocking {
        val writes = AtomicInteger()
        val model =
            loaded(Samples.cap("cap_a", isPublic = false)) {
                if (it.path.endsWith("/sharing")) {
                    when (writes.getAndIncrement()) {
                        0 -> json(Samples.cap("cap_a"))
                        1 -> json("{}", status = 403)
                        else -> json(Samples.cap("cap_a", isPublic = false))
                    }
                } else {
                    null
                }
            }

        model.management.setAudience(isPublic = true, LinkAccess.ANYONE)?.join()

        assertEquals(
            listOf(
                """{"public":true}""",
                """{"public":true,"linkAccess":"anyone"}""",
                """{"public":false}""",
            ),
            sent("PATCH", "/api/mobile/caps/cap_a/sharing").map { it.body },
        )
        assertFalse(model.cap.isPublic)
    }

    @Test
    fun aFailedAudienceUndoShowsTheAccessStillOnTheServer() = runBlocking {
        val writes = AtomicInteger()
        val reads = AtomicInteger()
        val model =
            loaded(Samples.cap("cap_a", isPublic = false)) {
                when {
                    it.path.endsWith("/sharing") ->
                        when (writes.getAndIncrement()) {
                            0 -> json(Samples.cap("cap_a"))
                            1 -> json("{}", status = 403)
                            else -> json("{}", status = 500)
                        }
                    it.method == "GET" &&
                        it.path == "/api/mobile/caps/cap_a" &&
                        reads.getAndIncrement() > 0 -> json(detail(Samples.cap("cap_a")))
                    else -> null
                }
            }

        model.management.setAudience(isPublic = true, LinkAccess.ANYONE)?.join()

        assertTrue(model.cap.isPublic)
    }

    @Test
    fun openingTheLinkToAnyoneSaysSo() = runBlocking {
        val model =
            loaded(withLink(Samples.cap("cap_a"), "restricted", restricted = true)) {
                if (it.path.endsWith("/sharing")) {
                    json(withLink(Samples.cap("cap_a"), "anyone", restricted = false))
                } else {
                    null
                }
            }

        model.management.setLinkAccess(LinkAccess.ANYONE)?.join()

        assertEquals(LinkAccess.ANYONE, model.cap.linkAccess)
        assertEquals("Anyone with the link can view", toast)
    }

    @Test
    fun aRefusedLinkChangeKeepsTheOldAccess() = runBlocking {
        val model =
            loaded(withLink(Samples.cap("cap_a"), "anyone", restricted = false)) {
                if (it.path.endsWith("/sharing")) json("{}", status = 409) else null
            }

        model.management.setLinkAccess(LinkAccess.RESTRICTED)?.join()

        assertEquals(LinkAccess.ANYONE, model.cap.linkAccess)
        assertEquals(CapApiError.Conflict.description, toast)
    }

    @Test
    fun aPrivateCapHasNoLinkAccessToChange() = runBlocking {
        val model = loaded(Samples.cap("cap_a", isPublic = false)) { null }

        assertNull(model.management.setLinkAccess(LinkAccess.RESTRICTED))
        assertEquals(0, sent("PATCH", "/api/mobile/caps/cap_a/sharing").size)
    }

    @Test
    fun renamingTrimsTheTitleAndKeepsTheFirst255Characters() = runBlocking {
        val long = "a".repeat(300)
        val model = loaded {
            if (it.path.endsWith("/title")) {
                json(Samples.cap("cap_a", title = long.take(255)))
            } else {
                null
            }
        }

        assertNull(checkNotNull(model.management.rename("  $long  ")).await())

        assertEquals(
            """{"title":"${long.take(255)}"}""",
            sent("PATCH", "/api/mobile/caps/cap_a/title").single().body,
        )
        assertEquals(long.take(255), model.cap.title)
        assertNull(toast)
    }

    @Test
    fun aBlankOrUnchangedTitleIsNotSent() = runBlocking {
        val model = loaded(Samples.cap("cap_a", title = "Walkthrough")) { null }

        assertNull(model.management.rename("   "))
        assertNull(model.management.rename(" Walkthrough "))
        assertEquals(0, sent("PATCH", "/api/mobile/caps/cap_a/title").size)
    }

    @Test
    fun aRefusedRenameKeepsTheTitleAndTellsTheSheetWhy() = runBlocking {
        val model =
            loaded(Samples.cap("cap_a", title = "Walkthrough")) {
                if (it.path.endsWith("/title")) json("{}", status = 500) else null
            }

        val problem = checkNotNull(model.management.rename("Roadmap")).await()

        assertEquals(CapApiError.Server(500), problem)
        assertEquals("Walkthrough", model.cap.title)
        assertNull(toast)
    }

    @Test
    fun aRenameShowsBeforeTheServerAnswers() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val model =
            loaded(Samples.cap("cap_a", title = "Walkthrough")) {
                if (it.path.endsWith("/title")) held.answer() else null
            }

        val renaming = checkNotNull(model.management.rename("Roadmap"))
        held.arrived.await()
        assertEquals("Roadmap", model.cap.title)

        held.release.complete(Unit)
        renaming.join()
        assertEquals("Walkthrough", model.cap.title)
    }

    @Test
    fun aPasswordThatCannotBeRemovedComesBack() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val model =
            loaded(isProtected(Samples.cap("cap_a"))) {
                if (it.path.endsWith("/password")) held.answer() else null
            }

        val removing = checkNotNull(model.management.setPassword(null))
        held.arrived.await()
        assertFalse(model.cap.isProtected)

        held.release.complete(Unit)
        assertFalse(removing.await())
        assertTrue(model.cap.isProtected)
        assertEquals(CapApiError.Server(500).description, toast)
    }

    private fun isProtected(cap: String) =
        cap.replace(""""protected":false""", """"protected":true""")

    @Test
    fun settingAPasswordProtectsTheCap() = runBlocking {
        val model = loaded {
            if (it.path.endsWith("/password")) json(isProtected(Samples.cap("cap_a"))) else null
        }

        val saved = checkNotNull(model.management.setPassword("letmein")).await()

        assertTrue(saved)
        assertEquals(
            """{"password":"letmein"}""",
            sent("PATCH", "/api/mobile/caps/cap_a/password").single().body,
        )
        assertTrue(model.cap.isProtected)
        assertNull(toast)
        assertTrue(model.management.passwordSaved)
        model.management.forgetPasswordOutcome()
        assertFalse(model.management.passwordSaved)
    }

    @Test
    fun removingThePasswordSendsNull() = runBlocking {
        val model =
            loaded(isProtected(Samples.cap("cap_a"))) {
                if (it.path.endsWith("/password")) json(Samples.cap("cap_a")) else null
            }

        val saved = checkNotNull(model.management.setPassword(null)).await()

        assertTrue(saved)
        assertEquals(
            """{"password":null}""",
            sent("PATCH", "/api/mobile/caps/cap_a/password").single().body,
        )
        assertFalse(model.cap.isProtected)
        assertEquals("Password removed", toast)
    }

    @Test
    fun aPasswordBeingSavedIsSavedOnceAndShowsAsSaving() = runBlocking {
        val held = HeldReply(json(isProtected(Samples.cap("cap_a"))))
        val model = loaded { if (it.path.endsWith("/password")) held.answer() else null }

        val saving = checkNotNull(model.management.setPassword("letmein"))
        held.arrived.await()
        assertTrue(model.management.savingPassword)
        assertNull(model.management.setPassword("letmein"))

        held.release.complete(Unit)
        assertTrue(saving.await())
        assertFalse(model.management.savingPassword)
        assertEquals(1, sent("PATCH", "/api/mobile/caps/cap_a/password").size)
    }

    @Test
    fun aPasswordTooLongToUnlockIsNotSent() = runBlocking {
        val model = loaded {
            if (it.path.endsWith("/password")) json(isProtected(Samples.cap("cap_a"))) else null
        }

        assertNull(model.management.setPassword("p".repeat(CapManagement.MAX_PASSWORD + 1)))
        assertTrue(
            checkNotNull(model.management.setPassword("p".repeat(CapManagement.MAX_PASSWORD)))
                .await()
        )

        assertEquals(1, sent("PATCH", "/api/mobile/caps/cap_a/password").size)
    }

    @Test
    fun aRefusedPasswordKeepsTheSheetOpenAndSaysWhy() = runBlocking {
        val model = loaded {
            if (it.path.endsWith("/password")) json("{}", status = 400) else null
        }

        val saved = checkNotNull(model.management.setPassword("letmein")).await()

        assertFalse(saved)
        assertFalse(model.cap.isProtected)
        assertEquals(CapApiError.BadRequest, model.management.passwordProblem)
        assertNull(toast)
        assertFalse(model.management.passwordSaved)
    }

    @Test
    fun tryingAPasswordAgainClearsWhatWentWrong() = runBlocking {
        val held = HeldReply(json(isProtected(Samples.cap("cap_a"))))
        val model = loaded {
            when {
                !it.path.endsWith("/password") -> null
                "refused" in it.body.orEmpty() -> json("{}", status = 400)
                else -> held.answer()
            }
        }
        checkNotNull(model.management.setPassword("refused")).await()

        val saving = checkNotNull(model.management.setPassword("letmein"))
        held.arrived.await()
        assertNull(model.management.passwordProblem)
        held.release.complete(Unit)

        assertTrue(saving.await())
        assertNull(model.management.passwordProblem)
    }

    @Test
    fun theOpenShareSheetSaysWhatWentWrongItself() = runBlocking {
        val model =
            loaded(isProtected(Samples.cap("cap_a"))) {
                when {
                    it.path.endsWith("/sharing") -> json("{}", status = 500)
                    it.path.endsWith("/password") -> json("{}", status = 400)
                    else -> null
                }
            }
        model.management.shareOpened()

        model.management.setPublic(false)?.join()
        model.management.setPassword(null)?.join()

        assertTrue(model.cap.isPublic)
        assertTrue(model.cap.isProtected)
        assertEquals(
            CapManagement.ShareNotes(
                sharing = CapApiError.Server(500),
                password = CapApiError.BadRequest,
            ),
            model.management.shareNotes,
        )
        assertNull(toast)
    }

    @Test
    fun aChangeThatWorksInTheOpenShareSheetNeedsNoToast() = runBlocking {
        val model =
            loaded(isProtected(Samples.cap("cap_a"))) {
                when {
                    it.path.endsWith("/sharing") -> json(Samples.cap("cap_a", isPublic = false))
                    it.path.endsWith("/password") -> json(Samples.cap("cap_a", isPublic = false))
                    else -> null
                }
            }
        model.management.shareOpened()

        model.management.setPublic(false)?.join()
        model.management.setPassword(null)?.join()

        assertFalse(model.cap.isPublic)
        assertFalse(model.cap.isProtected)
        assertEquals(CapManagement.ShareNotes(), model.management.shareNotes)
        assertNull(toast)
    }

    @Test
    fun aChangeRefusedAfterTheShareSheetClosedSaysWhyInAToast() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val model = loaded { if (it.path.endsWith("/sharing")) held.answer() else null }
        model.management.shareOpened()

        val changing = checkNotNull(model.management.setPublic(false))
        held.arrived.await()
        model.management.shareClosed()
        held.release.complete(Unit)
        changing.join()

        assertTrue(model.cap.isPublic)
        assertEquals(CapApiError.Server(500).description, toast)
    }

    @Test
    fun reportingSendsTheReason() = runBlocking {
        val model =
            loaded(Samples.cap("cap_a", owned = false)) {
                if (it.path.endsWith("/report")) json("""{"success":true}""") else null
            }

        assertNull(model.management.report(ContentReportReason.COPYRIGHT).await())

        assertEquals(
            """{"reason":"copyright"}""",
            sent("POST", "/api/mobile/caps/cap_a/report").single().body,
        )
    }

    @Test
    fun aRefusedReportTellsTheSheetWhy() = runBlocking {
        val model =
            loaded(Samples.cap("cap_a", owned = false)) {
                if (it.path.endsWith("/report")) json("{}", status = 429) else null
            }

        val problem = model.management.report(ContentReportReason.OTHER).await()

        assertEquals(CapApiError.RateLimited, problem)
        assertNull(toast)
    }

    @Test
    fun blockingTheOwnerSendsTheirIdAndHidesTheCap() = runBlocking {
        val model =
            loaded(Samples.cap("cap_a", owned = false)) {
                when {
                    it.path == "/api/mobile/user/blocks" -> json("""{"success":true}""")
                    it.path.startsWith("/api/mobile/caps?") ->
                        json(Samples.page(listOf(Samples.cap("cap_a", owned = false))))
                    it.path == "/api/mobile/bootstrap" -> json(Samples.bootstrap())
                    it.path == "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
                    else -> null
                }
            }
        session.start()?.join()
        val library = session.library(checkNotNull(session.currentLibraryKey))
        library.loadIfNeeded().join()
        assertEquals(listOf("cap_a"), library.caps.map { it.id })

        assertNull(checkNotNull(model.management.blockOwner()).await())

        assertTrue(model.management.isGone)
        assertEquals(
            """{"userId":"user_sam"}""",
            sent("POST", "/api/mobile/user/blocks").single().body,
        )
        assertEquals("User blocked", toast)
        assertEquals(emptyList<String>(), library.caps.map { it.id })
    }

    @Test
    fun aRefusedBlockKeepsThePageAndTellsTheSheetWhy() = runBlocking {
        val model =
            loaded(Samples.cap("cap_a", owned = false)) {
                if (it.path == "/api/mobile/user/blocks") json("{}", status = 500) else null
            }

        val problem = checkNotNull(model.management.blockOwner()).await()

        assertEquals(CapApiError.Server(500), problem)
        assertFalse(model.management.isGone)
        assertNull(toast)
    }
}
