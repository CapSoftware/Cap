package so.cap.kit

import java.time.Instant
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.builtins.nullable
import kotlinx.serialization.builtins.serializer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

class DecodingTest {
    private val json = CapJson.json

    @Test
    fun numbersAndBooleansMustBeUnquotedJSON() {
        assertEquals(12.0, json.decodeFromString(NumberSerializer, "12"), 0.0)
        assertEquals(12.7, json.decodeFromString(NumberSerializer, "12.7"), 0.0)
        for (bad in listOf("\"12\"", "true", "null", "1e400", "{}")) {
            assertThrows(bad, SerializationException::class.java) {
                json.decodeFromString(NumberSerializer, bad)
            }
        }
        assertEquals(true, json.decodeFromString(StrictBooleanSerializer, "true"))
        for (bad in listOf("\"true\"", "1", "null")) {
            assertThrows(bad, SerializationException::class.java) {
                json.decodeFromString(StrictBooleanSerializer, bad)
            }
        }
        assertThrows(SerializationException::class.java) {
            json.decodeFromString(String.serializer(), "12")
        }
    }

    @Test
    fun countsRoundAndClamp() {
        assertEquals(13, json.decodeFromString(CountSerializer, "12.7"))
        assertEquals(3, json.decodeFromString(CountSerializer, "2.5"))
        assertEquals(0, json.decodeFromString(CountSerializer, "-4"))
        assertEquals(Int.MAX_VALUE, json.decodeFromString(CountSerializer, "5e12"))
        assertThrows(SerializationException::class.java) {
            json.decodeFromString(CountSerializer, "\"7\"")
        }
    }

    @Test
    fun lenientFieldsFallBackInsteadOfFailing() {
        assertEquals(Sample(), json.decodeFromString<Sample>("{}"))
        assertEquals(
            Sample(),
            json.decodeFromString<Sample>(
                """{"count":"7","duration":"x","name":null,"items":null}"""
            ),
        )
        assertEquals(
            Sample(count = 7, duration = 1.5, name = "n", items = listOf(Item("a"), Item("b"))),
            json.decodeFromString<Sample>(
                """{"count":7,"duration":1.5,"name":"n","items":[{"id":"a"},{"id":7},null,{"id":"b"}]}"""
            ),
        )
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<Sample>("""{"name":7}""")
        }
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<Sample>("""{"items":{}}""")
        }
    }

    @Test
    fun unknownEnumValuesUseTheirFallback() {
        assertEquals(Shade.DARK, json.decodeFromString(Shade.Lenient, "\"dark\""))
        assertEquals(Shade.LIGHT, json.decodeFromString(Shade.Lenient, "\"mauve\""))
        assertEquals("\"dark\"", json.encodeToString(Shade.Lenient, Shade.DARK))
        assertThrows(SerializationException::class.java) {
            json.decodeFromString(Shade.Lenient, "7")
        }
        assertEquals(Shade.DARK, json.decodeFromString(Shade.Strict, "\"dark\""))
        assertThrows(SerializationException::class.java) {
            json.decodeFromString(Shade.Strict, "\"mauve\"")
        }
    }

    @Test
    fun parsesISO8601DatesWithAndWithoutFractionalSeconds() {
        val expected =
            mapOf(
                "2026-10-28T09:15:00.000Z" to 1793178900.0,
                "2026-10-28T09:15:00Z" to 1793178900.0,
                "2026-10-28T09:15:00.5Z" to 1793178900.5,
                "2026-10-28T09:15:00.123456Z" to 1793178900.123456,
                "2026-10-28T09:15:00+01:00" to 1793175300.0,
                "2026-10-28T09:15:00+0100" to 1793175300.0,
                "2026-10-28T09:15:00.000+02:00" to 1793171700.0,
            )
        for ((text, seconds) in expected) {
            val date = CapJson.parseDate(text)
            assertEquals(text, seconds, date!!.epochSecond + date.nano / 1e9, 1e-6)
        }
        val rejected =
            listOf(
                "2026-10-28T09:15Z",
                "2026-10-28",
                "2026-10-28 09:15:00",
                "2026-10-28T09:15:00",
                "2026-10-28t09:15:00z",
                "20261028T091500Z",
                "2026-13-28T09:15:00Z",
            )
        for (text in rejected) {
            assertNull(text, CapJson.parseDate(text))
        }
        assertEquals(
            Instant.ofEpochSecond(1793178900),
            json.decodeFromString(InstantSerializer, "\"2026-10-28T09:15:00.000Z\""),
        )
        assertEquals(
            "\"2026-10-28T09:15:00Z\"",
            json.encodeToString(InstantSerializer, Instant.ofEpochMilli(1793178900500)),
        )
        assertThrows(SerializationException::class.java) {
            json.decodeFromString(InstantSerializer, "\"yesterday\"")
        }
    }

    @Test
    fun userDisplayNameFallsBackToTheEmailName() {
        fun user(name: String?, lastName: String?, email: String = "richie@cap.so") =
            CapUser(
                "user_1",
                name,
                lastName,
                email,
                imageUrl = null,
                activeOrganizationId = "org_1",
            )
        assertEquals("Richie McIlroy", user(" Richie ", "McIlroy").displayName)
        assertEquals("McIlroy", user("  ", "McIlroy").displayName)
        assertEquals("richie", user(null, null).displayName)
        assertEquals("cap.so", user(null, "", email = "@cap.so").displayName)
        assertEquals("@", user(null, null, email = "@").displayName)
    }

    @Test
    fun bootstrapDefaultsMissingListsAndFindsTheActiveOrganization() {
        val bootstrap =
            json.decodeFromString<Bootstrap>(
                """
                {"user":{"id":"user_1","name":null,"email":"r@cap.so","imageUrl":null,"activeOrganizationId":"org_2"},
                 "organizations":[{"id":"org_1","name":"One","iconUrl":null,"role":"admin"},{"id":"org_2","name":"Two","iconUrl":null,"role":7},{"id":"org_2","name":"Two","iconUrl":null,"role":"owner"}],
                 "activeOrganizationId":null,"rootFolders":null}
                """
            )
        assertNull(bootstrap.user.lastName)
        assertEquals(listOf("org_1", "org_2"), bootstrap.organizations.map { it.id })
        assertEquals("Two", bootstrap.activeOrganization?.name)
        assertEquals(emptyList<Folder>(), bootstrap.rootFolders)
        assertEquals(emptyList<Space>(), bootstrap.spaces)
        assertNull(
            bootstrap
                .copy(user = bootstrap.user.copy(activeOrganizationId = "org_9"))
                .activeOrganization
        )
        assertEquals("One", bootstrap.copy(activeOrganizationId = "org_1").activeOrganization?.name)
    }

    @Test
    fun rolesDecideWhoCanManage() {
        assertEquals(listOf(true, true, false), MemberRole.entries.map { it.canManage })
        assertEquals(listOf("Owner", "Admin", "Member"), MemberRole.entries.map { it.displayName })
        assertEquals(MemberRole.MEMBER, json.decodeFromString<MemberRole>("\"superuser\""))
        assertEquals("\"admin\"", json.encodeToString(MemberRole.ADMIN))
    }

    @Test
    fun foldersTolerateUnknownColoursAndBadCounts() {
        val folder =
            json.decodeFromString<Folder>(
                """{"id":"f","name":"Product","color":7,"videoCount":"4"}"""
            )
        assertEquals(
            Folder("f", "Product", FolderColor.NORMAL, parentId = null, videoCount = 0),
            folder,
        )
        val yellow =
            json.decodeFromString<Folder>(
                """{"id":"f","name":"Product","color":"yellow","parentId":"p","videoCount":3.6}"""
            )
        assertEquals(
            Folder("f", "Product", FolderColor.YELLOW, parentId = "p", videoCount = 4),
            yellow,
        )
        assertEquals(
            listOf("Default", "Blue", "Red", "Yellow"),
            FolderColor.entries.map { it.displayName },
        )
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<Folder>("""{"id":"f","name":"Product","parentId":7}""")
        }
    }

    @Test
    fun spacesDefaultUnknownKindAndPrivacy() {
        val space =
            json.decodeFromString<Space>(
                """{"id":"s","name":"Design","iconUrl":null,"kind":"team","privacy":"Secret","role":"lead","canManage":false,"hasPassword":true}"""
            )
        assertEquals(SpaceKind.SPACE, space.kind)
        assertEquals(SpacePrivacy.PRIVATE, space.privacy)
        assertEquals(MemberRole.MEMBER, space.role)
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<Space>(
                """{"id":"s","name":"Design","kind":"space","privacy":"Public","canManage":"false","hasPassword":true}"""
            )
        }
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<Space>(
                """{"id":"s","name":"Design","kind":"space","privacy":"Public","hasPassword":true}"""
            )
        }
    }

    @Test
    fun notificationPreferencesReadAndChangeOneKind() {
        val preferences =
            json.decodeFromString<NotificationPreferences>(
                """{"comments":true,"replies":false,"views":true,"anonymousViews":false,"reactions":true}"""
            )
        assertEquals(
            listOf(true, false, true, false, true),
            NotificationPreferences.Kind.entries.map { preferences[it] },
        )
        for (kind in NotificationPreferences.Kind.entries) {
            val changed = preferences.with(kind, !preferences[kind])
            assertEquals(
                NotificationPreferences.Kind.entries.map {
                    if (it == kind) !preferences[it] else preferences[it]
                },
                NotificationPreferences.Kind.entries.map { changed[it] },
            )
        }
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<NotificationPreferences>("""{"comments":true}""")
        }
    }

    @Test
    fun sessionAndPlanResponsesDecode() {
        assertEquals(
            ApiKeySession(apiKey = "key", userId = "user_1"),
            json.decodeFromString<ApiKeySession>(
                """{"type":"api_key","apiKey":"key","userId":"user_1"}"""
            ),
        )
        assertEquals(
            AuthConfig(
                appleAuthAvailable = true,
                googleAuthAvailable = false,
                workosAuthAvailable = true,
            ),
            json.decodeFromString<AuthConfig>(
                """{"appleAuthAvailable":true,"googleAuthAvailable":false,"workosAuthAvailable":true}"""
            ),
        )
        assertEquals(
            PlanStatus(upgraded = true, stripeSubscriptionStatus = null),
            json.decodeFromString<PlanStatus>(
                """{"upgraded":true,"stripeSubscriptionStatus":null}"""
            ),
        )
        assertEquals(
            listOf(true, true, true),
            with(AuthConfig.FALLBACK) {
                listOf(appleAuthAvailable, googleAuthAvailable, workosAuthAvailable)
            },
        )
    }
}

@Serializable private data class Item(val id: String)

@Serializable
private data class Sample(
    @Serializable(with = LenientCount::class) val count: Int = 0,
    @Serializable(with = LenientDuration::class) val duration: Double? = null,
    @Serializable(with = EmptyWhenNull::class) val name: String = "",
    @Serializable(with = LossyListSerializer::class) val items: List<Item> = emptyList(),
)

private object LenientCount : LenientSerializer<Int>(CountSerializer, 0)

private object LenientDuration : LenientSerializer<Double?>(NumberSerializer.nullable, null)

private object EmptyWhenNull : NullFallbackSerializer<String>(String.serializer(), "")

private enum class Shade(override val rawValue: String) : RawValue {
    LIGHT("light"),
    DARK("dark");

    object Lenient : RawValueSerializer<Shade>("Shade", entries, LIGHT)

    object Strict : RawValueSerializer<Shade>("Shade", entries)
}
