package so.cap.mobile.app

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.builtins.ListSerializer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapJson
import so.cap.kit.Folder
import so.cap.kit.SnapshotCache

class FolderedCapsTest {
    @get:Rule val folder = TemporaryFolder()

    private val inside = mutableMapOf("kyoto" to listOf("tea"), "launch" to listOf("plan"))
    private var online = true
    private var pictures = true
    private val server = ApiServer { request ->
        val asked = request.path.substringAfter("folderId=").substringBefore('&')
        if (online) ApiServer.json(Samples.page(inside.getValue(asked).map(::cap)))
        else ApiServer.json("{}", status = 503)
    }
    private val api =
        CapApi(server.environment, "Cap-Android/test", credentials = { Samples.richie })
    private val user = Samples.richie.userId
    private val caps by lazy { FolderedCaps(api, SnapshotCache(folder.root)) }

    @After fun stopTheServer() = server.close()

    private fun cap(id: String) =
        if (!pictures) Samples.cap(id)
        else
            Samples.cap(id)
                .replace("\"thumbnailUrl\":null", "\"thumbnailUrl\":\"https://cap.so/$id.jpg\"")

    private fun folders(kyoto: Int = 1, launch: Int = 1): List<Folder> =
        CapJson.json.decodeFromString(
            ListSerializer(Folder.serializer()),
            "[${Samples.folder("kyoto", videoCount = kyoto)}," +
                "${Samples.folder("launch", videoCount = launch)}]",
        )

    @Test
    fun capsInEveryFolderAreFoundAndSayWhichFolderTheyAreIn() = runBlocking {
        val found = caps.newest(user, folders())

        assertEquals(
            mapOf("tea" to "kyoto", "plan" to "launch"),
            found.associate { it.id to it.folderId },
        )
    }

    @Test
    fun onlyAFolderWithMoreOrFewerCapsIsAskedAgain() = runBlocking {
        caps.newest(user, folders())
        inside["kyoto"] = listOf("garden", "tea")

        val found = caps.newest(user, folders(kyoto = 2))

        assertEquals(setOf("garden", "tea", "plan"), found.map { it.id }.toSet())
        assertEquals(1, server.requests.count { "folderId=launch" in it.path })
    }

    @Test
    fun aCapWithoutAPictureYetIsAskedForAgain() = runBlocking {
        inside["kyoto"] = listOf("tea")
        pictures = false
        caps.newest(user, folders())
        pictures = true

        val found = caps.newest(user, folders())

        assertEquals("https://cap.so/tea.jpg", found.first { it.id == "tea" }.thumbnailUrl)
    }

    @Test
    fun whatWasFoundStaysWhenTheServerCannotBeReachedAndIsAskedForLater() = runBlocking {
        caps.newest(user, folders())
        inside["kyoto"] = listOf("garden", "tea")
        online = false
        assertEquals(
            setOf("tea", "plan"),
            caps.newest(user, folders(kyoto = 2)).map { it.id }.toSet(),
        )
        online = true

        assertEquals(
            setOf("garden", "tea", "plan"),
            caps.newest(user, folders(kyoto = 2)).map { it.id }.toSet(),
        )
    }

    @Test
    fun aFolderThatIsGoneTakesItsCapsAlong() = runBlocking {
        caps.newest(user, folders())

        assertEquals(listOf("tea"), caps.known(user, folders().take(1)).map { it.id })
    }
}
