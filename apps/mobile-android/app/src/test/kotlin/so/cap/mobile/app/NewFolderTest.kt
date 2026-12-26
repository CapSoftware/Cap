package so.cap.mobile.app

import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.FolderColor
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer.Companion.json

class NewFolderTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val cache by lazy { SnapshotCache(folder.root) }
    private val root = LibraryKey("org_cap", LibraryScope.Personal, folderId = null)
    private val design = LibraryScope.Space("space_design")
    private val created = json(Samples.folder("new", "Launch"))
    private var bootstrap = Samples.bootstrap()
    private var listed = listOf("old")
    private var pages: () -> Reply = ::page
    private var switching: () -> Reply = {
        json(Samples.bootstrap(activeOrganizationId = "org_acme"))
    }
    private var server: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun session(folders: (RecordedRequest) -> Reply): SessionModel {
        val started = ApiServer { request ->
            when (request.path.substringBefore('?')) {
                "/api/mobile/bootstrap" -> json(bootstrap)
                "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
                "/api/mobile/caps" -> pages()
                "/api/mobile/folders" -> folders(request)
                "/api/mobile/user/active-organization" -> switching()
                else -> json("{}", status = 404)
            }
        }
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        return SessionModel(api, cache, Samples.richie, clock.scope)
    }

    private fun page() =
        json(Samples.page(emptyList(), folders = listed.map { Samples.folder(it) }))

    private suspend fun SessionModel.loaded(key: LibraryKey = root): LibraryModel {
        start()?.join()
        return library(key).also { it.loadIfNeeded().join() }
    }

    private fun SessionModel.draft(name: String): FolderDraft {
        beginFolder()
        return checkNotNull(folderDraft).also { it.name.setTextAndPlaceCursorAtEnd(name) }
    }

    private val posts
        get() = checkNotNull(server).requests.filter { it.path == "/api/mobile/folders" }

    private val LibraryModel.folderIds
        get() = folders.map { it.id }

    private val SessionModel.toast
        get() = toasts.current.value?.message

    @Test
    fun aFolderCanBeAddedToTheUsersOwnCapsAndToASpaceTheyManage() = runBlocking {
        val session = session { created }
        session.start()?.join()
        assertTrue(session.canCreateFolder)

        session.select(design)?.join()
        assertTrue(session.canCreateFolder)
        session.beginFolder()
        assertEquals(design, session.folderDraft?.scope)
    }

    @Test
    fun noFolderIsMadeWhileTheOrganizationIsChanging() = runBlocking {
        val held = HeldReply(json(Samples.bootstrap(activeOrganizationId = "org_acme")))
        switching = held::answer
        val session = session { created }
        session.start()?.join()
        val draft = session.draft("Launch")
        val acme = checkNotNull(session.bootstrap).organizations.first { it.id == "org_acme" }

        val switch = checkNotNull(session.switchOrganization(acme))
        held.arrived.await()
        assertFalse(session.canCreateFolder)
        assertNull(session.saveFolder())
        session.cancelFolder()
        session.beginFolder()
        assertNull(session.folderDraft)

        held.release.complete(Unit)
        switch.join()
        assertTrue(posts.isEmpty())
        assertFalse(draft.isSaving)
        assertTrue(session.canCreateFolder)
    }

    @Test
    fun anOrganizationChangeWaitsForAFolderThatIsBeingSaved() = runBlocking {
        val held = HeldReply(created)
        val session = session { held.answer() }
        val library = session.loaded()
        session.draft("Launch")
        val acme = checkNotNull(session.bootstrap).organizations.first { it.id == "org_acme" }

        val save = checkNotNull(session.saveFolder())
        held.arrived.await()
        assertTrue(session.organizationWrites.isLocked)
        session.cancelFolder()
        val switch = checkNotNull(session.switchOrganization(acme))
        assertFalse(switch.isCompleted)

        held.release.complete(Unit)
        save.join()
        switch.join()
        val paths = checkNotNull(server).requests.map { it.path }
        assertTrue(
            paths.indexOf("/api/mobile/folders") <
                paths.indexOf("/api/mobile/user/active-organization")
        )
        assertEquals(listOf("new", "old"), library.folderIds)
        assertEquals("org_acme", session.organizationId)
    }

    @Test
    fun aFolderSaveThatWaitedPastAnOrganizationChangeIsNotSent() = runBlocking {
        val session = session { created }
        session.loaded()
        val draft = session.draft("Launch")

        session.organizationWrites.lock()
        val save = checkNotNull(session.saveFolder())
        bootstrap = Samples.bootstrap(activeOrganizationId = "org_acme")
        session.reloadBootstrap().join()
        assertEquals("org_acme", session.organizationId)
        session.organizationWrites.unlock()
        save.join()

        assertTrue(posts.isEmpty())
        assertFalse(draft.isSaving)
    }

    @Test
    fun aFolderCannotBeAddedToASpaceSomeoneElseManages() = runBlocking {
        bootstrap = bootstrap.replace(""""canManage":true""", """"canManage":false""")
        val session = session { created }
        session.start()?.join()
        session.select(design)?.join()

        assertFalse(session.canCreateFolder)
        session.beginFolder()
        assertNull(session.folderDraft)
    }

    @Test
    fun aNameIsCutAtAHundredCharactersWithoutSplittingAnEmoji() {
        val emoji = "\uD83D\uDE00"

        assertEquals(3, FolderDraft.keptLength("abc"))
        assertEquals(100, FolderDraft.keptLength("x".repeat(100)))
        assertEquals(100, FolderDraft.keptLength("x".repeat(120)))
        assertEquals(100, FolderDraft.keptLength("x".repeat(98) + emoji))
        assertEquals(99, FolderDraft.keptLength("x".repeat(99) + emoji))
        assertEquals(100, FolderDraft.keptLength("x".repeat(98) + emoji + "x"))
    }

    @Test
    fun savingSendsTheTrimmedNameAndTheColourAndPutsTheFolderFirst() = runBlocking {
        val held = HeldReply(created)
        val session = session { held.answer() }
        val library = session.loaded()
        val draft = session.draft("  Launch \n")
        draft.color = FolderColor.RED

        val save = checkNotNull(session.saveFolder())
        held.arrived.await()
        assertTrue(draft.isSaving)
        assertNull(session.saveFolder())
        assertEquals(listOf("old"), library.folderIds)

        held.release.complete(Unit)
        save.join()
        assertEquals("POST", posts.single().method)
        assertEquals("""{"name":"Launch","color":"red"}""", posts.single().body)
        assertEquals(listOf("new", "old"), library.folderIds)
        assertEquals("Folder created", session.toast)
        assertNull(session.folderDraft)
        assertFalse(draft.isSaving)
    }

    @Test
    fun aFolderInASpaceNamesTheSpaceAndGoesToThatSpacesLibrary() = runBlocking {
        val session = session { created }
        val own = session.loaded()
        session.select(design)?.join()
        val shared = session.loaded(root.copy(scope = design))
        session.draft("Launch")
        session.select(LibraryScope.Personal)?.join()

        checkNotNull(session.saveFolder()).join()

        assertEquals(
            """{"name":"Launch","color":"normal","spaceId":"space_design"}""",
            posts.single().body,
        )
        assertEquals(listOf("old"), own.folderIds)
        assertEquals(listOf("new", "old"), shared.folderIds)
    }

    @Test
    fun aNameThatIsOnlySpacesIsNotSent() = runBlocking {
        val session = session { created }
        session.loaded()
        session.draft(" \n ")

        assertNull(session.saveFolder())
        assertEquals(0, posts.size)
        assertNotNull(session.folderDraft)
    }

    @Test
    fun aFolderTheServerRefusesKeepsTheDraftAndSaysWhy() = runBlocking {
        var refuse = true
        val second = HeldReply(created)
        val session = session {
            if (refuse) json("{}", status = 500) else second.answer()
        }
        val library = session.loaded()
        val draft = session.draft("Launch")

        checkNotNull(session.saveFolder()).join()
        assertEquals(CapApiError.Server(500).description, draft.error)
        assertSame(draft, session.folderDraft)
        assertFalse(draft.isSaving)
        assertNull(session.toast)
        assertEquals(listOf("old"), library.folderIds)

        refuse = false
        val again = checkNotNull(session.saveFolder())
        second.arrived.await()
        assertNull(draft.error)
        second.release.complete(Unit)
        again.join()
        assertEquals(listOf("new", "old"), library.folderIds)
    }

    @Test
    fun aSaveThatIsCancelledStillAddsTheFolderAndLeavesANewerDraftAlone() = runBlocking {
        val held = HeldReply(created)
        val session = session { held.answer() }
        val library = session.loaded()
        session.draft("Launch")

        val save = checkNotNull(session.saveFolder())
        held.arrived.await()
        session.cancelFolder()
        assertNull(session.folderDraft)
        val newer = session.draft("Another")
        held.release.complete(Unit)
        save.join()

        assertEquals(listOf("new", "old"), library.folderIds)
        assertEquals("Folder created", session.toast)
        assertSame(newer, session.folderDraft)
    }

    @Test
    fun aRefusedSaveAfterTheSheetClosedSaysWhyInAToast() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val session = session { held.answer() }
        val library = session.loaded()
        val draft = session.draft("Launch")

        val save = checkNotNull(session.saveFolder())
        held.arrived.await()
        session.cancelFolder()
        held.release.complete(Unit)
        save.join()

        assertEquals(CapApiError.Server(500).description, session.toast)
        assertNull(draft.error)
        assertFalse(draft.isSaving)
        assertNull(session.folderDraft)
        assertEquals(listOf("old"), library.folderIds)
    }

    @Test
    fun aPageRequestedBeforeTheFolderWasCreatedKeepsIt() = runBlocking {
        val page = HeldReply(page())
        var lists = 0
        pages = {
            lists += 1
            if (lists == 2) page.answer() else page()
        }
        val session = session { created }
        val library = session.loaded()

        val refresh = library.refresh()
        page.arrived.await()
        session.draft("Launch")
        checkNotNull(session.saveFolder()).join()
        page.release.complete(Unit)
        refresh.join()
        assertEquals(listOf("new", "old"), library.folderIds)

        library.refresh().join()
        assertEquals(listOf("old"), library.folderIds)
    }

    @Test
    fun aPageRequestedBeforeThatAlreadyListsTheFolderShowsItOnce() = runBlocking {
        listed = listOf("old", "new")
        val page = HeldReply(page())
        listed = listOf("old")
        var lists = 0
        pages = {
            lists += 1
            if (lists == 2) page.answer() else page()
        }
        val session = session { created }
        val library = session.loaded()

        val refresh = library.refresh()
        page.arrived.await()
        session.draft("Launch")
        checkNotNull(session.saveFolder()).join()
        page.release.complete(Unit)
        refresh.join()

        assertEquals(listOf("old", "new"), library.folderIds)
    }

    @Test
    fun aFolderThePageAlreadyListsIsNotAddedTwice() = runBlocking {
        val held = HeldReply(created)
        val session = session { held.answer() }
        val library = session.loaded()
        session.draft("Launch")

        val save = checkNotNull(session.saveFolder())
        held.arrived.await()
        listed = listOf("new", "old")
        library.refresh().join()
        held.release.complete(Unit)
        save.join()
        assertEquals(listOf("new", "old"), library.folderIds)

        val page = library.refresh()
        page.join()
        assertEquals(listOf("new", "old"), library.folderIds)
    }
}
