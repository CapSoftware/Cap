package so.cap.mobile.app

import so.cap.kit.CapJson
import so.cap.kit.CapSummary
import so.cap.kit.CredentialSnapshot

object Samples {
    val richie = CredentialSnapshot("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie")

    fun bootstrap(
        activeOrganizationId: String? = "org_cap",
        userName: String = "Richie",
        organizations: List<Pair<String, String>> =
            listOf("org_cap" to "Cap", "org_acme" to "Acme Studio"),
        spaces: List<Pair<String, String>> = listOf("space_design" to "Design"),
    ): String {
        val active = activeOrganizationId?.let { "\"$it\"" }
        val organizationList =
            organizations.joinToString(",") { (id, name) ->
                """{"id":"$id","name":"$name","iconUrl":null,"role":"owner"}"""
            }
        val spaceList =
            spaces.joinToString(",") { (id, name) ->
                """{"id":"$id","name":"$name","iconUrl":null,"kind":"space","privacy":"Public",""" +
                    """"role":"member","canManage":true,"hasPassword":false}"""
            }
        return """{"user":{"id":"user_richie","name":"$userName","lastName":"McIlroy",""" +
            """"email":"richie@cap.so","imageUrl":null,"activeOrganizationId":"org_cap"},""" +
            """"organizations":[$organizationList],"activeOrganizationId":$active,""" +
            """"rootFolders":[],"spaces":[$spaceList]}"""
    }

    fun cap(
        id: String,
        isPublic: Boolean = true,
        owned: Boolean = true,
        upload: String? = null,
        title: String = "Cap $id",
    ): String =
        """{"id":"$id","shareUrl":"https://cap.so/s/$id","title":"$title",""" +
            """"createdAt":"2026-10-29T14:00:00.000Z","updatedAt":"2026-10-29T14:00:00.000Z",""" +
            """"ownerId":"${if (owned) "user_richie" else "user_sam"}","ownerName":"Owner",""" +
            """"durationSeconds":61,"thumbnailUrl":null,"thumbnailCacheKey":null,""" +
            """"folderId":null,"public":$isPublic,"protected":false,"viewCount":3,""" +
            """"commentCount":1,"reactionCount":0,"upload":$upload,"ownedByCurrentUser":$owned}"""

    fun decodedCap(id: String): CapSummary =
        CapJson.json.decodeFromString(CapSummary.serializer(), cap(id))

    fun processing(progress: Int): String = upload("processing", progress)

    fun upload(phase: String, progress: Int = 0): String =
        """{"uploaded":0,"total":0,"phase":"$phase","processingProgress":$progress,""" +
            """"processingMessage":"Processing video","processingError":null}"""

    fun statuses(vararg uploads: Pair<String, String?>): String =
        uploads.joinToString(",", """{"caps":[""", "]}") { (id, upload) ->
            """{"id":"$id","upload":$upload}"""
        }

    fun folder(id: String, name: String = "Folder $id", videoCount: Int = 2): String =
        """{"id":"$id","name":"$name","color":"blue","parentId":null,"videoCount":$videoCount}"""

    fun page(
        caps: List<String>,
        folders: List<String> = emptyList(),
        page: Int = 1,
        total: Int = caps.size,
        hasMore: Boolean = false,
    ): String =
        """{"folders":[${folders.joinToString(",")}],"caps":[${caps.joinToString(",")}],""" +
            """"page":$page,"limit":30,"total":$total,"collectionTotal":$total,"hasMore":$hasMore}"""

    fun plan(upgraded: Boolean): String =
        """{"upgraded":$upgraded,"stripeSubscriptionStatus":null}"""
}
