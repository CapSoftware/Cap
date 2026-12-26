package so.cap.kit

import java.time.Instant
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.builtins.nullable
import kotlinx.serialization.builtins.serializer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

internal fun fixture(name: String): String =
    checkNotNull(DecodingTest::class.java.getResource("/$name.json")) { "No fixture named $name" }
        .readText()

class DecodingTest {
    private val json = CapJson.json

    @Test
    fun bootstrapSkipsMalformedOrganizationsAndDefaultsUnknownRoles() {
        val bootstrap = json.decodeFromString<Bootstrap>(fixture("bootstrap"))
        assertEquals("Richie McIlroy", bootstrap.user.displayName)
        assertEquals(listOf("org_123", "org_456"), bootstrap.organizations.map { it.id })
        assertEquals(MemberRole.MEMBER, bootstrap.organizations[1].role)
        assertEquals("Cap", bootstrap.activeOrganization?.name)
        assertEquals(2, bootstrap.spaces.size)
        assertEquals(SpacePrivacy.PUBLIC, bootstrap.spaces[1].privacy)
        assertTrue(bootstrap.spaces[1].hasPassword)
        assertEquals(FolderColor.BLUE, bootstrap.rootFolders.first().color)
    }

    @Test
    fun capsPageDropsBrokenCapsInsteadOfFailing() {
        val page = json.decodeFromString<CapsPage>(fixture("caps"))
        assertEquals(listOf("cap_1", "cap_2"), page.caps.map { it.id })
        assertEquals(FolderColor.NORMAL, page.folders.first().color)
        assertEquals(12, page.collectionTotal)
        val first = page.caps[0]
        assertTrue(first.isPublic)
        assertEquals(1200, first.viewCount)
        assertEquals(125.4, first.durationSeconds)
        assertTrue(first.isOwned("someone-else"))
        val second = page.caps[1]
        assertTrue(second.isProtected)
        assertNull(second.ownedByCurrentUser)
        assertFalse(second.isOwned("user_123"))
        assertEquals(0.25, second.upload?.fractionCompleted)
        assertTrue(second.isProcessing)
    }

    @Test
    fun capDetailDecodesChaptersAndComments() {
        val detail = json.decodeFromString<CapDetail>(fixture("cap-detail"))
        assertEquals(2, detail.chapters.size)
        assertEquals(TranscriptionStatus.COMPLETE, detail.transcriptionStatus)
        assertEquals(listOf(CommentKind.TEXT, CommentKind.EMOJI), detail.comments.map { it.type })
        assertEquals(12.5, detail.comments[0].timestamp)
        assertFalse(detail.cap.isOwned("user_123"))
    }

    @Test
    fun analyticsParsesBucketsAndTopCapIds() {
        val data = json.decodeFromString<AnalyticsResponse>(fixture("analytics")).data!!
        assertEquals(1200, data.counts.views)
        assertEquals(2, data.chart.mapNotNull { it.date }.size)
        assertEquals("cap_1", data.breakdowns.topCaps.first().capId)
        assertEquals("GB", data.breakdowns.cities.first().subtitle)
    }

    @Test
    fun organizationSettingsDecode() {
        val settings = json.decodeFromString<OrganizationSettings>(fixture("org-settings"))
        assertEquals(MemberRole.ADMIN, settings.role)
        assertEquals("videos.cap.so", settings.customDomain)
    }

    @Test
    fun snapshotsRoundTripThroughEncoder() {
        val page = json.decodeFromString<CapsPage>(fixture("caps"))
        assertEquals(page, json.decodeFromString<CapsPage>(json.encodeToString(page)))
        val analytics = json.decodeFromString<AnalyticsResponse>(fixture("analytics"))
        assertEquals(
            analytics,
            json.decodeFromString<AnalyticsResponse>(json.encodeToString(analytics)),
        )
    }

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

    private fun capJson(extra: String = "") =
        """{"id":"cap_1","shareUrl":"https://cap.so/s/cap_1","title":"Demo","createdAt":"2026-11-01T00:00:00.000Z","updatedAt":"2026-11-01T00:00:00.000Z","ownerName":"Owner","durationSeconds":null,"thumbnailUrl":null,"folderId":null,"public":true,"protected":false,"viewCount":0,"commentCount":0,"reactionCount":0,"upload":null$extra}"""

    @Test
    fun capLinkAccessIsOptionalAndToleratesUnknownValues() {
        fun cap(extra: String) = json.decodeFromString<CapSummary>(capJson(extra))
        assertNull(cap("").linkAccess)
        assertEquals(LinkAccess.RESTRICTED, cap(""","linkAccess":"restricted"""").linkAccess)
        assertEquals(LinkAccess.ANYONE, cap(""","linkAccess":"anyone"""").linkAccess)
        assertNull(cap(""","linkAccess":"something-new"""").linkAccess)
        assertNull(cap(""","linkAccess":null""").linkAccess)
        assertNull(cap("").linkRestricted)
        assertEquals(true, cap(""","linkRestricted":true""").linkRestricted)
        assertEquals(false, cap(""","linkRestricted":false,"linkAccess":"anyone"""").linkRestricted)
        assertNull(cap(""","linkRestricted":"yes"""").linkRestricted)
        val page = json.decodeFromString<CapsPage>(fixture("caps"))
        assertTrue(page.caps.all { it.linkAccess == null })
    }

    @Test
    fun capSummaryKeepsWhatItCanAndFailsOnWhatItNeeds() {
        val sparse =
            json.decodeFromString<CapSummary>(
                """{"id":"cap_1","shareUrl":"u","title":"Demo","createdAt":"2026-11-01T00:00:00Z","updatedAt":"2026-11-01T00:00:00Z","ownerName":null,"durationSeconds":"12","public":false,"protected":null,"viewCount":"9","commentCount":2.5,"upload":{"processingMessage":7},"linkRestricted":"true"}"""
            )
        assertEquals("", sparse.ownerName)
        assertNull(sparse.ownerId)
        assertNull(sparse.durationSeconds)
        assertFalse(sparse.isProtected)
        assertEquals(
            listOf(0, 3, 0),
            listOf(sparse.viewCount, sparse.commentCount, sparse.reactionCount),
        )
        assertNull(sparse.upload)
        assertNull(sparse.linkRestricted)
        assertFalse(sparse.isProcessing)
        val required =
            listOf(
                capJson().replace(""""public":true,""", ""),
                capJson().replace(""""public":true""", """"public":"true""""),
                capJson()
                    .replace(
                        """"createdAt":"2026-11-01T00:00:00.000Z"""",
                        """"createdAt":"last week"""",
                    ),
                capJson().replace(""""ownerName":"Owner"""", """"ownerName":7"""),
                capJson().replace(""""protected":false""", """"protected":"no""""),
                capJson(""","ownedByCurrentUser":"yes""""),
                capJson(""","ownerId":7"""),
            )
        for (broken in required) {
            assertThrows(broken, SerializationException::class.java) {
                json.decodeFromString<CapSummary>(broken)
            }
        }
    }

    @Test
    fun capOwnershipPrefersTheServerAnswer() {
        val cap = json.decodeFromString<CapSummary>(capJson(""","ownerId":"user_1""""))
        assertTrue(cap.isOwned("user_1"))
        assertFalse(cap.isOwned("user_2"))
        assertFalse(cap.isOwned(null))
        assertTrue(cap.copy(ownedByCurrentUser = true).isOwned("user_2"))
        assertFalse(cap.copy(ownedByCurrentUser = false).isOwned("user_1"))
        assertFalse(cap.copy(ownerId = null).isOwned("user_1"))
    }

    @Test
    fun uploadProgressReportsFractionAndStatus() {
        fun progress(body: String) = json.decodeFromString<UploadProgress>(body)
        val uploading =
            progress("""{"uploaded":50,"total":200,"phase":"uploading","processingProgress":0}""")
        assertEquals(0.25, uploading.fractionCompleted, 0.0)
        assertEquals("Uploading", uploading.statusText)
        assertEquals(
            0.0,
            progress("""{"uploaded":50,"total":0,"phase":"uploading"}""").fractionCompleted,
            0.0,
        )
        assertEquals(
            1.0,
            progress("""{"uploaded":500,"total":200,"phase":"uploading"}""").fractionCompleted,
            0.0,
        )
        val processing =
            progress(
                """{"phase":"processing","processingProgress":40,"processingMessage":"Transcoding"}"""
            )
        assertEquals(0.4, processing.fractionCompleted, 0.0)
        assertEquals("Transcoding", processing.statusText)
        assertEquals("Processing", progress("""{"phase":"processing"}""").statusText)
        val thumbnail = progress("""{"phase":"generating_thumbnail","processingProgress":250}""")
        assertEquals(1.0, thumbnail.fractionCompleted, 0.0)
        assertEquals("Generating thumbnail", thumbnail.statusText)
        val complete = progress("""{"phase":"complete"}""")
        assertEquals(1.0, complete.fractionCompleted, 0.0)
        assertEquals("Ready", complete.statusText)
        val failed =
            progress(
                """{"phase":"error","processingProgress":80,"processingError":"ffmpeg exited 1"}"""
            )
        assertEquals(0.0, failed.fractionCompleted, 0.0)
        assertEquals("Processing failed", failed.statusText)
        val unknown =
            progress("""{"uploaded":"1","total":null,"phase":"queued","processingProgress":true}""")
        assertEquals(
            UploadProgress(
                0.0,
                0.0,
                UploadPhase.PROCESSING,
                0.0,
                processingMessage = null,
                processingError = null,
            ),
            unknown,
        )
        assertEquals(UploadPhase.PROCESSING, progress("""{"phase":7}""").phase)
        assertThrows(SerializationException::class.java) { progress("""{"processingError":7}""") }
        val cap = json.decodeFromString<CapSummary>(capJson())
        assertTrue(cap.copy(upload = uploading).isProcessing)
        assertFalse(cap.copy(upload = complete).isProcessing)
        assertFalse(cap.copy(upload = failed).isProcessing)
    }

    @Test
    fun viewerSnapsPlaybackSpeedAndDefaultsFlags() {
        assertEquals(CapViewer(), json.decodeFromString<CapViewer>("{}"))
        val viewer =
            json.decodeFromString<CapViewer>(
                """{"settings":{"disableSummary":true,"disableComments":"yes"},"defaultPlaybackSpeed":1.6,"canDownload":true,"isScreenshot":1,"ownerImageUrl":7,"aiGenerationStatus":"QUEUED"}"""
            )
        assertEquals(ViewerSettings(disableSummary = true), viewer.settings)
        assertEquals(1.5f, viewer.defaultPlaybackSpeed)
        assertTrue(viewer.canDownload)
        assertFalse(viewer.isScreenshot)
        assertNull(viewer.ownerImageUrl)
        assertTrue(viewer.isGeneratingAi)
        assertTrue(viewer.copy(aiGenerationStatus = "PROCESSING").isGeneratingAi)
        assertFalse(viewer.copy(aiGenerationStatus = "COMPLETE").isGeneratingAi)
        assertEquals(
            ViewerSettings(),
            json.decodeFromString<CapViewer>("""{"settings":[]}""").settings,
        )
        for ((raw, speed) in
            mapOf(
                "0" to 1.2f,
                "-1" to 1.2f,
                "100" to 2f,
                "0.1" to 0.5f,
                "\"2\"" to 1.2f,
                "null" to 1.2f,
                "0.875" to 0.75f,
            )) {
            assertEquals(
                raw,
                speed,
                json
                    .decodeFromString<CapViewer>("""{"defaultPlaybackSpeed":$raw}""")
                    .defaultPlaybackSpeed,
            )
        }
        assertEquals(1.2f, CapViewer.nearestSpeed(Double.NaN))
        assertEquals(viewer, json.decodeFromString<CapViewer>(json.encodeToString(viewer)))
    }

    @Test
    fun capDetailDropsBrokenChaptersAndComments() {
        val comment =
            """{"id":"c_1","videoId":"cap_1","type":"sticker","content":"Hi","timestamp":null,"parentCommentId":null,"createdAt":"2026-10-28T11:00:00.000Z","updatedAt":"2026-10-28T11:00:00.000Z","author":{"id":"u","name":null,"imageUrl":null}}"""
        val detail =
            json.decodeFromString<CapDetail>(
                """{"cap":${capJson()},"summary":null,"chapters":[{"title":"Intro","start":0},{"title":"Quoted","start":"4"},{"start":9}],"transcriptionStatus":"TRANSLATING","comments":[$comment,${comment.replace(""""timestamp":null""", """"timestamp":"12"""")},${comment.replace("2026-10-28T11:00:00.000Z", "today")}],"shareUrl":"https://cap.so/s/cap_1"}"""
            )
        assertEquals(listOf(Chapter("Intro", 0.0)), detail.chapters)
        assertEquals(TranscriptionStatus.SKIPPED, detail.transcriptionStatus)
        assertEquals(1, detail.comments.size)
        assertEquals(CommentKind.TEXT, detail.comments[0].type)
        assertEquals(CapViewer(), detail.viewer)
        val bare =
            json.decodeFromString<CapDetail>(
                """{"cap":${capJson()},"transcriptionStatus":7,"viewer":"none","shareUrl":"u"}"""
            )
        assertEquals(emptyList<Chapter>(), bare.chapters)
        assertEquals(emptyList<CapComment>(), bare.comments)
        assertNull(bare.transcriptionStatus)
        assertEquals(CapViewer(), bare.viewer)
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<CapDetail>("""{"cap":${capJson()},"summary":7,"shareUrl":"u"}""")
        }
    }

    @Test
    fun capsPageNeedsItsPagingNumbers() {
        val page =
            json.decodeFromString<CapsPage>(
                """{"caps":[${capJson()},{"id":"broken"}],"page":1,"limit":30.0,"total":1,"collectionTotal":"12","hasMore":false}"""
            )
        assertEquals(listOf("cap_1"), page.caps.map { it.id })
        assertEquals(emptyList<Folder>(), page.folders)
        assertEquals(30, page.limit)
        assertNull(page.collectionTotal)
        for (broken in
            listOf(
                """{"limit":30,"total":1,"hasMore":false}""",
                """{"page":"1","limit":30,"total":1,"hasMore":false}""",
                """{"page":1,"limit":30,"total":1}""",
                """{"caps":{},"page":1,"limit":30,"total":1,"hasMore":false}""",
            )) {
            assertThrows(broken, SerializationException::class.java) {
                json.decodeFromString<CapsPage>(broken)
            }
        }
    }

    @Test
    fun accessUnlockAndStatusResponsesDecode() {
        assertEquals(
            listOf(
                CapAccessStatus.GRANTED,
                CapAccessStatus.PASSWORD_REQUIRED,
                CapAccessStatus.RESTRICTED,
                CapAccessStatus.UNKNOWN,
            ),
            listOf("granted", "password_required", "restricted", "banned").map {
                json.decodeFromString<CapAccessResponse>("""{"status":"$it"}""").status
            },
        )
        val unlock =
            json.decodeFromString<CapUnlock>(
                """{"accessToken":"token","expiresAt":"2026-11-01T12:00:00.000Z"}"""
            )
        assertEquals(CapUnlock("token", Instant.parse("2026-11-01T12:00:00Z")), unlock)
        val statuses =
            json.decodeFromString<CapStatusesResponse>(
                """{"caps":[{"id":"cap_1","upload":null},{"id":"cap_2","upload":{"phase":"complete"}}]}"""
            )
        assertEquals(listOf(null, UploadPhase.COMPLETE), statuses.caps.map { it.upload?.phase })
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<CapStatusesResponse>(
                """{"caps":[{"id":"cap_1"},{"upload":null}]}"""
            )
        }
    }

    @Test
    fun uploadTargetsDecodeAllVariantsAndRejectUnknown() {
        val post =
            json.decodeFromString<UploadTarget>(
                """{"type":"s3Post","url":"https://s3.example.com","fields":{"key":"a"}}"""
            )
        assertEquals(
            UploadTarget.S3Post(url = "https://s3.example.com", fields = mapOf("key" to "a")),
            post,
        )
        val put =
            json.decodeFromString<UploadTarget>(
                """{"type":"put","url":"https://r2.example.com/x","headers":{"Content-Type":"video/mp4"}}"""
            )
        assertEquals("https://r2.example.com/x", put.url)
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<UploadTarget>("""{"type":"ftp","url":"ftp://x"}""")
        }
    }

    @Test
    fun uploadTargetsKeepTheirTypeWhenEncoded() {
        val created =
            json.decodeFromString<UploadCreated>(
                """{"id":"cap_1","shareUrl":"https://cap.so/s/cap_1","rawFileKey":"u/cap_1/raw-upload.mp4","upload":{"type":"driveResumable","url":"https://drive.example.com/x","headers":{"X-Upload":"1"}}}"""
            )
        assertEquals(
            UploadTarget.DriveResumable("https://drive.example.com/x", mapOf("X-Upload" to "1")),
            created.upload,
        )
        assertEquals(created, json.decodeFromString<UploadCreated>(json.encodeToString(created)))
        for (broken in
            listOf(
                """{"url":"https://x"}""",
                """{"type":"put","url":"https://x"}""",
                """{"type":"s3Post","url":"https://x","fields":{"key":7}}""",
                """{"type":"put","headers":{}}""",
            )) {
            assertThrows(broken, SerializationException::class.java) {
                json.decodeFromString<UploadTarget>(broken)
            }
        }
    }

    @Test
    fun analyticsToleratesBadNumbersAndRows() {
        val data =
            json.decodeFromString<AnalyticsData>(
                """{"capName":null,"counts":{"views":"9","comments":2.4},"chart":[{"bucket":"2026-10-27T00:00:00Z","views":4},{"bucket":"2026-10-27","views":"x"},{"views":1}],"breakdowns":{"countries":[{"name":"GB","views":7,"percentage":"58"},{"views":1}],"topCaps":[{"id":"cap_1","name":"Launch","subtitle":null,"views":3,"percentage":100}],"devices":null}}"""
            )
        assertEquals(AnalyticsCounts(caps = 0, views = 0, comments = 2, reactions = 0), data.counts)
        assertEquals(listOf("2026-10-27T00:00:00Z", "2026-10-27"), data.chart.map { it.bucket })
        assertEquals(
            listOf(Instant.parse("2026-10-27T00:00:00Z"), null),
            data.chart.map { it.date },
        )
        assertEquals(listOf(4, 0), data.chart.map { it.views })
        assertEquals(
            listOf(AnalyticsBreakdown("GB", subtitle = null, views = 7, percentage = 0.0)),
            data.breakdowns.countries,
        )
        assertEquals("|GB|", data.breakdowns.countries[0].id)
        assertEquals("cap_1|Launch|", data.breakdowns.topCaps[0].id)
        assertEquals("|London|GB", AnalyticsBreakdown("London", "GB", 1, 1.0).id)
        assertEquals(emptyList<AnalyticsBreakdown>(), data.breakdowns.devices)
        assertEquals(emptyList<AnalyticsBreakdown>(), data.breakdowns.cities)
        assertEquals(
            AnalyticsResponse(available = false, data = null),
            json.decodeFromString<AnalyticsResponse>("""{"available":false,"data":null}"""),
        )
        for (broken in
            listOf(
                """{"counts":{},"chart":[]}""",
                """{"chart":[],"breakdowns":{}}""",
                """{"counts":{},"chart":{},"breakdowns":{}}""",
            )) {
            assertThrows(broken, SerializationException::class.java) {
                json.decodeFromString<AnalyticsData>(broken)
            }
        }
    }

    @Test
    fun analyticsRangesCarryTheirQueryValueAndTitles() {
        assertEquals(
            listOf("24h", "7d", "30d", "lifetime"),
            AnalyticsRange.entries.map { it.rawValue },
        )
        assertEquals(listOf("24H", "7D", "30D", "All"), AnalyticsRange.entries.map { it.title })
        assertEquals(
            listOf("Last 24 hours", "Last 7 days", "Last 30 days", "All time"),
            AnalyticsRange.entries.map { it.accessibilityTitle },
        )
        assertEquals(
            listOf(true, false, false, false),
            AnalyticsRange.entries.map { it.usesHourlyBuckets },
        )
    }

    @Test
    fun playbackDownloadAndImportResponsesDecode() {
        assertEquals(
            Playback(
                PlaybackKind.HLS,
                "https://cap.so/api/playlist?videoId=cap_1",
                transcriptUrl = null,
            ),
            json.decodeFromString<Playback>(
                """{"kind":"hls","url":"https://cap.so/api/playlist?videoId=cap_1","transcriptUrl":null}"""
            ),
        )
        assertEquals(
            PlaybackKind.MP4,
            json.decodeFromString<Playback>("""{"kind":"dash","url":"https://x/y.mpd"}""").kind,
        )
        assertEquals(
            DownloadLink(fileName = "Demo.mp4", url = "https://s3.example.com/x"),
            json.decodeFromString<DownloadLink>(
                """{"fileName":"Demo.mp4","url":"https://s3.example.com/x"}"""
            ),
        )
        assertEquals(
            LoomImportResult(id = "cap_1", shareUrl = "https://cap.so/s/cap_1"),
            json.decodeFromString<LoomImportResult>(
                """{"id":"cap_1","shareUrl":"https://cap.so/s/cap_1"}"""
            ),
        )
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<OrganizationSettings>(
                """{"id":"org_1","name":"Cap","role":"owner","canManage":true,"domainVerified":"true"}"""
            )
        }
    }

    @Test
    fun reportReasonsCarryTheirValueAndTitle() {
        assertEquals(
            listOf("harassment", "hate", "sexual", "violence", "copyright", "other"),
            ContentReportReason.entries.map { it.rawValue },
        )
        assertEquals(
            listOf(
                "Harassment or bullying",
                "Hate speech",
                "Sexual content",
                "Violence or threats",
                "Copyright infringement",
                "Other concern",
            ),
            ContentReportReason.entries.map { it.title },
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
