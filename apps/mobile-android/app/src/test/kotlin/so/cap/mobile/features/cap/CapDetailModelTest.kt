package so.cap.mobile.features.cap

import androidx.media3.common.MimeTypes
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlin.coroutines.CoroutineContext
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CancellableContinuation
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Delay
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.InternalCoroutinesApi
import kotlinx.coroutines.Runnable
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import okhttp3.OkHttpClient
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.PlaybackKind
import so.cap.kit.ShareTarget
import so.cap.kit.SnapshotCache
import so.cap.mobile.R
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples
import so.cap.mobile.app.SessionModel
import so.cap.mobile.features.cap.CapDetailModel.Content
import so.cap.mobile.features.cap.CapDetailModel.Transcript
import so.cap.mobile.features.edit.EditSaves

class CapDetailModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private var server: ApiServer? = null
    private lateinit var session: SessionModel

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun model(
        target: ShareTarget = ShareTarget(checkNotNull(CapId.parse("cap_a"))),
        scope: CoroutineScope = clock.scope,
        handler: (RecordedRequest) -> Reply,
    ): CapDetailModel {
        val started = ApiServer(handler)
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        session = SessionModel(api, SnapshotCache(folder.root), Samples.richie, clock.scope)
        return CapDetailModel(target, api, OkHttpClient(), session, scope)
    }

    private fun requests(method: String, path: String) = checkNotNull(server).count(method, path)

    @Test
    fun loadingShowsTheCap() = runBlocking {
        val model = model { json(detail(Samples.cap("cap_a", title = "Walkthrough"))) }

        model.load().join()

        assertEquals("Walkthrough", model.detail?.cap?.title)
        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a"))
    }

    @Test
    fun aForbiddenCapWithAPasswordIsLocked() = runBlocking {
        val model = model { request ->
            if (request.path.endsWith("/access")) json("""{"status":"password_required"}""")
            else json("{}", status = 403)
        }

        model.load().join()

        assertSame(Content.Locked, model.content)
        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a/access"))
    }

    @Test
    fun aForbiddenCapWithoutAPasswordIsRestricted() = runBlocking {
        val model = model { request ->
            if (request.path.endsWith("/access")) json("""{"status":"restricted"}""")
            else json("{}", status = 403)
        }

        model.load().join()

        assertSame(Content.Restricted, model.content)
    }

    @Test
    fun aFailedAccessCheckReadsAsRestricted() = runBlocking {
        val model = model { request ->
            json("{}", status = if (request.path.endsWith("/access")) 500 else 403)
        }

        model.load().join()

        assertSame(Content.Restricted, model.content)
    }

    @Test
    fun aMissingCapIsUnavailableWithoutAnAccessCheck() = runBlocking {
        val model = model { json("{}", status = 404) }

        model.load().join()

        assertEquals(Content.Unavailable(CapApiError.NotFound), model.content)
        assertEquals(0, requests("GET", "/api/mobile/caps/cap_a/access"))
    }

    @Test
    fun tryAgainLoadsAgainAfterAFailure() = runBlocking {
        var failing = true
        val model = model {
            if (failing) json("{}", status = 500) else json(detail(Samples.cap("cap_a")))
        }
        model.load().join()
        assertEquals(Content.Unavailable(CapApiError.Server(500)), model.content)

        failing = false
        model.retry().join()

        assertEquals("cap_a", model.detail?.cap?.id)
        assertEquals(2, requests("GET", "/api/mobile/caps/cap_a"))
    }

    @Test
    fun aLoadedCapIsNotFetchedAgainByLoad() = runBlocking {
        val model = model { json(detail(Samples.cap("cap_a"))) }

        model.load().join()
        model.load().join()

        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a"))
    }

    @Test
    fun loadingAnOwnedCapUpdatesItsLibraryCard() = runBlocking {
        val model = model { request ->
            if (request.path.startsWith("/api/mobile/caps?")) {
                json(Samples.page(listOf(Samples.cap("cap_a", title = "Old title"))))
            } else {
                json(detail(Samples.cap("cap_a", title = "New title")))
            }
        }
        val library = session.library(LibraryKey("org_cap", LibraryScope.Personal, null))
        library.refresh().join()

        model.load().join()

        assertEquals(listOf("New title"), library.caps.map { it.title })
    }

    @Test
    fun aCapSomeoneElseOwnsLeavesTheLibraryAlone() = runBlocking {
        val model = model { request ->
            if (request.path.startsWith("/api/mobile/caps?")) {
                json(Samples.page(listOf(Samples.cap("cap_a", title = "Old title"))))
            } else {
                json(detail(Samples.cap("cap_a", owned = false, title = "New title")))
            }
        }
        val library = session.library(LibraryKey("org_cap", LibraryScope.Personal, null))
        library.refresh().join()

        model.load().join()

        assertEquals(listOf("Old title"), library.caps.map { it.title })
    }

    @Test
    fun refreshingShowsAFailureAsAToastAndKeepsTheCap() = runBlocking {
        var failing = false
        val model = model {
            if (failing) json("{}", status = 500) else json(detail(Samples.cap("cap_a")))
        }
        model.load().join()

        failing = true
        model.refresh().join()

        assertEquals("cap_a", model.detail?.cap?.id)
        assertEquals(CapApiError.Server(500).description, session.toasts.current.value?.message)
    }

    private fun locked(unlock: (String) -> Reply): (RecordedRequest) -> Reply = { request ->
        val granted = request.headers["x-cap-video-access"] == "sealed"
        when {
            request.path.endsWith("/unlock") -> unlock(request.body)
            request.path.endsWith("/access") ->
                json("""{"status":"${if (granted) "granted" else "password_required"}"}""")
            request.path.endsWith("/playback") -> json("{}", status = 403)
            granted -> json(detail(Samples.cap("cap_a", title = "Board update")))
            else -> json("{}", status = 403)
        }
    }

    private val sealed = json("""{"accessToken":"sealed","expiresAt":"2099-01-01T00:00:00.000Z"}""")

    @Test
    fun aProcessingCapIsFetchedAgainUntilItIsReady() = runBlocking {
        val fetches = AtomicInteger()
        val delays = DelayLog(clock)
        val model =
            model(scope = CoroutineScope(delays)) { request ->
                when {
                    request.path.endsWith("/playback") -> json("{}", status = 403)
                    fetches.getAndIncrement() < 2 ->
                        json(detail(Samples.cap("cap_a", upload = Samples.processing(40))))
                    else -> json(detail(Samples.cap("cap_a", title = "Ready")))
                }
            }
        model.load().join()
        val poll = checkNotNull(model.poll)
        assertEquals(6_000L, delays.next())

        clock.advance(6.seconds - 1.milliseconds)
        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a"))
        clock.advance(1.milliseconds)
        assertEquals(12_000L, delays.next())
        assertSame(poll, model.poll)
        clock.advance(12.seconds)
        poll.join()

        assertEquals("Ready", model.detail?.cap?.title)
        assertNull(model.poll)
        assertEquals(3, requests("GET", "/api/mobile/caps/cap_a"))
    }

    @Test
    fun anAnswerThatHasNotHeardOfOurEditYetDoesNotSayItIsDone() = runBlocking {
        val model = model { json(detail(Samples.cap("cap_a"))) }
        model.load().join()
        assertFalse(checkNotNull(model.detail).cap.isProcessing)

        session.editSaves.accepted(model.id, EditSaves.Request.Restore, before = 60.0)
        model.prepareForNewVersion().join()

        assertTrue(checkNotNull(model.detail).cap.isProcessing)
        assertNull(model.mediaUrl)
    }

    @Test
    fun thePercentageOfAnEditNeverGoesBack() = runBlocking {
        val upload = AtomicReference<String?>(Samples.processing(86))
        val model = model { json(detail(Samples.cap("cap_a", upload = upload.get()))) }
        session.editSaves.accepted(model.id, EditSaves.Request.Restore, before = 60.0)
        model.load().join()
        assertEquals(86.0, model.detail?.cap?.upload?.processingProgress)

        upload.set(null)
        model.refresh().join()

        assertEquals(86.0, model.detail?.cap?.upload?.processingProgress)
    }

    @Test
    fun aCapThatStaysProcessingIsPolledLessOftenAndThenLeftAlone() = runBlocking {
        val delays = DelayLog(clock)
        val model =
            model(
                scope = CoroutineScope(delays),
                handler = serving(Samples.cap("cap_a", upload = Samples.processing(40))),
            )
        model.load().join()
        val poll = checkNotNull(model.poll)

        val waits = List(34) { delays.next().also { clock.advance(it.milliseconds) } }
        poll.join()

        assertEquals(listOf(6_000L, 12_000L, 24_000L) + List(31) { 30_000L }, waits)
        assertEquals(35, requests("GET", "/api/mobile/caps/cap_a"))
        assertNull(model.poll)
    }

    @Test
    fun aPercentageThatMovesIsAskedForSooner() = runBlocking {
        val fetches = AtomicInteger()
        val delays = DelayLog(clock)
        val model =
            model(scope = CoroutineScope(delays)) { request ->
                when {
                    request.path.endsWith("/playback") -> json("{}", status = 403)
                    else -> {
                        val progress = listOf(10, 30, 60, 60).getOrNull(fetches.getAndIncrement())
                        json(
                            detail(
                                Samples.cap("cap_a", upload = progress?.let(Samples::processing))
                            )
                        )
                    }
                }
            }
        model.load().join()
        val poll = checkNotNull(model.poll)

        val waits = List(4) { delays.next().also { clock.advance(it.milliseconds) } }
        poll.join()

        assertEquals(listOf(6_000L, 3_000L, 3_000L, 6_000L), waits)
        assertNull(model.poll)
    }

    @Test
    fun failedPollFetchesAlsoBackOff() = runBlocking {
        val fetches = AtomicInteger()
        val delays = DelayLog(clock)
        val model =
            model(scope = CoroutineScope(delays)) { request ->
                when {
                    request.path.endsWith("/playback") -> json("{}", status = 403)
                    else ->
                        when (val fetch = fetches.getAndIncrement()) {
                            in 1..2 -> json("{}", status = 500)
                            3 -> json(detail(Samples.cap("cap_a", title = "Ready")))
                            else ->
                                json(detail(Samples.cap("cap_a", upload = Samples.processing(40))))
                        }
                }
            }
        model.load().join()
        val poll = checkNotNull(model.poll)

        assertEquals(6_000L, delays.next())
        clock.advance(6.seconds)
        assertEquals(12_000L, delays.next())
        clock.advance(12.seconds)
        assertEquals(24_000L, delays.next())
        clock.advance(24.seconds)
        poll.join()

        assertEquals("Ready", model.detail?.cap?.title)
        assertNull(model.poll)
        assertEquals(4, requests("GET", "/api/mobile/caps/cap_a"))
    }

    @Test
    fun aPollThatFindsNoAudioStopsShowingTheTranscriptAsProcessing() = runBlocking {
        val ready = AtomicBoolean(false)
        val model =
            model(
                handler = { request ->
                    val status = if (ready.get()) "NO_AUDIO" else "PROCESSING"
                    serving(transcriptionStatus = status)(request)
                }
            )
        model.load().join()
        assertEquals(Transcript.Unavailable(R.string.transcript_processing), model.transcript)

        val poll = checkNotNull(model.poll)
        ready.set(true)
        clock.advance(6.seconds)
        poll.join()

        assertEquals(Transcript.Unavailable(R.string.transcript_no_audio), model.transcript)
        assertNull(model.poll)
        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a/playback"))
    }

    @Test
    fun aFailedPlaybackRequestSettlesTheTranscriptUntilRefresh() = runBlocking {
        val ready = AtomicBoolean(false)
        val model =
            model(
                handler =
                    serving(
                        playbackUrl = { if (ready.get()) "$it/media/demo.mp4" else null },
                        transcriptionStatus = "COMPLETE",
                        transcript = { vtt() },
                    )
            )
        model.load().join()
        assertEquals(Transcript.Unavailable(R.string.transcript_failed), model.transcript)

        ready.set(true)
        model.refresh().join()

        assertEquals(listOf("Hello there"), model.captions?.map { it.text })
    }

    @Test
    fun aCapWhoseTranscriptIsBeingWrittenIsPolledAndThenCaptioned() = runBlocking {
        val fetches = AtomicInteger()
        val model =
            model(
                handler = { request ->
                    if (
                        request.path.startsWith("/api/mobile/caps/cap_a?") ||
                            request.path == "/api/mobile/caps/cap_a"
                    ) {
                        val status =
                            if (fetches.getAndIncrement() == 0) "PROCESSING" else "COMPLETE"
                        json(detail(Samples.cap("cap_a"), transcriptionStatus = status))
                    } else {
                        val written = fetches.get() > 1
                        serving(transcript = if (written) ({ vtt() }) else null)(request)
                    }
                }
            )
        model.load().join()
        assertEquals(Transcript.Unavailable(R.string.transcript_processing), model.transcript)
        val video = checkNotNull(model.mediaUrl)

        val poll = checkNotNull(model.poll)
        clock.advance(6.seconds)
        poll.join()

        assertEquals(listOf("Hello there"), model.captions?.map { it.text })
        assertSame(video, model.mediaUrl)
        assertEquals(2, requests("GET", "/api/mobile/caps/cap_a/playback"))
        assertNull(model.poll)
    }

    @Test
    fun aTranscriptLinkThatFailsToArriveIsFetchedAgainOnRefresh() = runBlocking {
        val fetches = AtomicInteger()
        val playbacks = AtomicInteger()
        val model =
            model(
                handler = { request ->
                    if (
                        request.path.startsWith("/api/mobile/caps/cap_a?") ||
                            request.path == "/api/mobile/caps/cap_a"
                    ) {
                        val status =
                            if (fetches.getAndIncrement() == 0) "PROCESSING" else "COMPLETE"
                        json(detail(Samples.cap("cap_a"), transcriptionStatus = status))
                    } else if (request.path.endsWith("/playback")) {
                        when (playbacks.getAndIncrement()) {
                            0 -> serving()(request)
                            1 -> json("{}", status = 500)
                            else -> serving(transcript = { vtt() })(request)
                        }
                    } else {
                        serving(transcript = { vtt() })(request)
                    }
                }
            )
        model.load().join()
        val video = checkNotNull(model.mediaUrl)
        val poll = checkNotNull(model.poll)
        clock.advance(6.seconds)
        poll.join()
        assertEquals(Transcript.Unavailable(R.string.transcript_missing), model.transcript)

        model.refresh().join()

        assertEquals(listOf("Hello there"), model.captions?.map { it.text })
        assertSame(video, model.mediaUrl)
        assertEquals(3, requests("GET", "/api/mobile/caps/cap_a/playback"))
    }

    @Test
    fun playingSomeoneElsesCapCountsOneView() = runBlocking {
        val model = model(handler = serving(cap = Samples.cap("cap_a", owned = false)))
        model.load().join()

        checkNotNull(model.playbackStarted()).join()

        assertNull(model.playbackStarted())
        val views =
            checkNotNull(server).requests.filter { it.path == "/api/mobile/caps/cap_a/views" }
        assertEquals(1, views.size)
        assertEquals("POST", views.single().method)
        assertTrue(Regex("""\{"sessionId":"[A-Za-z0-9]{24}"\}""").matches(views.single().body))
    }

    @Test
    fun playingYourOwnCapCountsNoView() = runBlocking {
        val model = model(handler = serving())
        model.load().join()

        assertNull(model.playbackStarted())
        assertEquals(0, requests("POST", "/api/mobile/caps/cap_a/views"))
    }

    @Test
    fun aReadyCapIsNotPolled() = runBlocking {
        val model = model(handler = serving())

        model.load().join()

        assertNull(model.poll)
    }

    @Test
    fun theRightPasswordOpensTheCapWithItsAccessToken() = runBlocking {
        val model =
            model(handler = locked { body -> if ("letmein" in body) sealed else json("{}", 403) })
        model.load().join()
        assertSame(Content.Locked, model.content)

        checkNotNull(model.unlock("  letmein \n")).join()

        assertEquals("Board update", model.detail?.cap?.title)
        assertNull(model.unlockError)
        assertFalse(model.isUnlocking)
        val unlock = checkNotNull(server).requests.single { it.path.endsWith("/unlock") }
        assertEquals("""{"password":"letmein"}""", unlock.body)
    }

    @Test
    fun aWrongPasswordKeepsTheGateAndSaysWhy() = runBlocking {
        val model = model(handler = locked { json("{}", status = 403) })
        model.load().join()

        checkNotNull(model.unlock("nope")).join()

        assertSame(Content.Locked, model.content)
        assertEquals(CapApiError.Forbidden, model.unlockError)
        assertFalse(model.isUnlocking)
    }

    @Test
    fun tooManyAttemptsAreReportedAsSuch() = runBlocking {
        val model = model(handler = locked { json("{}", status = 400) })
        model.load().join()

        checkNotNull(model.unlock("nope")).join()

        assertEquals(CapApiError.BadRequest, model.unlockError)
    }

    @Test
    fun aBlankPasswordIsNotSent() = runBlocking {
        val model = model(handler = locked { sealed })
        model.load().join()

        assertNull(model.unlock("   "))
        assertEquals(0, requests("POST", "/api/mobile/caps/cap_a/unlock"))
    }

    private fun serving(
        cap: String = Samples.cap("cap_a"),
        viewer: String = "{}",
        playbackUrl: (String) -> String? = { "${it}/media/demo.mp4" },
        kind: String = "mp4",
        transcriptionStatus: String? = null,
        transcript: (() -> Reply)? = null,
    ): (RecordedRequest) -> Reply = { request ->
        val base = checkNotNull(server).environment.baseUrl
        when {
            request.path.endsWith("/playback") ->
                playbackUrl(base)?.let { url ->
                    val vtt = transcript?.let { "\"$base/media/demo.vtt\"" } ?: "null"
                    json("""{"kind":"$kind","url":"${url}","transcriptUrl":$vtt}""")
                } ?: json("{}", status = 403)
            request.path == "/media/demo.vtt" -> checkNotNull(transcript)()
            else -> json(detail(cap, viewer, transcriptionStatus))
        }
    }

    private fun vtt(status: Int = 200) =
        Reply(
            status,
            mapOf("Content-Type" to "text/vtt"),
            "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nHello there\n".toByteArray(),
        )

    @Test
    fun aFinishedTranscriptBecomesTheCaptions() = runBlocking {
        val model =
            model(handler = serving(transcriptionStatus = "COMPLETE", transcript = { vtt() }))

        model.load().join()

        assertEquals(listOf("Hello there"), model.captions?.map { it.text })
    }

    @Test
    fun captionsTurnedOffByTheOwnerStayHidden() = runBlocking {
        val model =
            model(
                handler =
                    serving(
                        viewer = """{"settings":{"disableCaptions":true}}""",
                        transcript = { vtt() },
                    )
            )

        model.load().join()

        assertTrue(model.transcript is Transcript.Loaded)
        assertNull(model.captions)
    }

    @Test
    fun aTranscriptStillBeingGeneratedIsNotFetched() = runBlocking {
        val model =
            model(handler = serving(transcriptionStatus = "PROCESSING", transcript = { vtt() }))

        model.load().join()

        assertEquals(Transcript.Unavailable(R.string.transcript_processing), model.transcript)
        assertEquals(0, requests("GET", "/media/demo.vtt"))
        assertNull(model.captions)
    }

    @Test
    fun aCapWithoutATranscriptSaysSo() = runBlocking {
        val model = model(handler = serving())

        model.load().join()

        assertEquals(Transcript.Unavailable(R.string.transcript_missing), model.transcript)
    }

    @Test
    fun aCapOverItsShareLimitSaysSoInsteadOfLoadingItsTranscript() = runBlocking {
        val over = """{"overShareLimit":true}"""
        val someoneElses =
            model(handler = serving(Samples.cap("cap_a", owned = false), viewer = over))
        someoneElses.load().join()
        someoneElses.loadTranscript().join()
        assertEquals(Transcript.Unavailable(R.string.cap_over_share_limit), someoneElses.transcript)
        server?.close()

        val yours = model(handler = serving(viewer = over))
        yours.load().join()
        yours.loadTranscript().join()
        assertEquals(Transcript.Unavailable(R.string.cap_over_share_limit_owner), yours.transcript)
    }

    @Test
    fun refreshingRetriesATranscriptThatFailedToLoad() = runBlocking {
        val attempts = AtomicInteger()
        val model =
            model(
                handler =
                    serving(transcript = { vtt(if (attempts.getAndIncrement() == 0) 500 else 200) })
            )
        model.load().join()
        assertEquals(Transcript.Unavailable(R.string.transcript_failed), model.transcript)

        model.refresh().join()

        assertEquals(1, model.captions?.size)
    }

    @Test
    fun aLoadedCapAttachesItsVideoFromTheCapOrigin() = runBlocking {
        val model = model(handler = serving())

        model.load().join()

        assertEquals("${checkNotNull(server).environment.baseUrl}/media/demo.mp4", model.mediaUrl)
        assertFalse(model.playbackFailed)
    }

    @Test
    fun aCapFromTheLibraryAsksForItsVideoWithoutWaitingForThePage() = runBlocking {
        val asked = CountDownLatch(1)
        val serve = serving()
        val first = model { request ->
            when {
                request.path.startsWith("/api/mobile/caps?") ->
                    json(Samples.page(listOf(Samples.cap("cap_a", title = "Walkthrough"))))
                request.path == "/api/mobile/caps/cap_a" ->
                    if (asked.await(5, TimeUnit.SECONDS)) serve(request)
                    else json("{}", status = 500)
                else -> {
                    if (request.path.endsWith("/playback")) asked.countDown()
                    serve(request)
                }
            }
        }
        session.library(LibraryKey("org_cap", LibraryScope.Personal, null)).refresh().join()
        val model = CapDetailModel(first.target, session.api, OkHttpClient(), session, clock.scope)
        assertEquals("Walkthrough", model.knownCap?.title)

        model.load().join()

        assertTrue(model.content is Content.Loaded)
        assertEquals("${checkNotNull(server).environment.baseUrl}/media/demo.mp4", model.mediaUrl)
        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a/playback"))
    }

    @Test
    fun aSegmentedCapAttachesAsHls() = runBlocking {
        val playlist = { base: String ->
            "${base}/api/playlist?videoId=cap_a&videoType=segments-master"
        }
        val model = model(handler = serving(playbackUrl = playlist, kind = "hls"))

        model.load().join()

        assertEquals(playlist(checkNotNull(server).environment.baseUrl), model.mediaUrl)
        assertEquals(PlaybackKind.HLS, model.mediaKind)
        assertEquals(MimeTypes.APPLICATION_M3U8, model.mediaKind.mimeType)
    }

    @Test
    fun aProgressiveVideoKeepsItsMimeTypeFromTheFile() = runBlocking {
        val model = model(handler = serving())

        model.load().join()

        assertEquals(PlaybackKind.MP4, model.mediaKind)
        assertNull(model.mediaKind.mimeType)
    }

    @Test
    fun aVideoOnAnHttpsStorageHostAttaches() = runBlocking {
        val model = model(handler = serving(playbackUrl = { "https://storage.example/v.mp4" }))

        model.load().join()

        assertEquals("https://storage.example/v.mp4", model.mediaUrl)
    }

    @Test
    fun aVideoOnAnInsecureForeignHostIsRefused() = runBlocking {
        val model = model(handler = serving(playbackUrl = { "http://storage.example/v.mp4" }))

        model.load().join()

        assertNull(model.mediaUrl)
        assertTrue(model.playbackFailed)
    }

    @Test
    fun aScreenshotOrACapOverItsLimitAsksForNoVideo() = runBlocking {
        for (viewer in listOf("""{"isScreenshot":true}""", """{"overShareLimit":true}""")) {
            val model = model(handler = serving(viewer = viewer))

            model.load().join()

            assertNull(model.mediaUrl)
            assertFalse(model.playbackFailed)
            assertEquals(0, requests("GET", "/api/mobile/caps/cap_a/playback"))
            server?.close()
        }
    }

    @Test
    fun aRefusedVideoFailsOnlyOnceTheCapHasFinishedProcessing() = runBlocking {
        val processing =
            model(
                handler =
                    serving(
                        Samples.cap("cap_a", upload = Samples.processing(40)),
                        playbackUrl = { null },
                    )
            )
        processing.load().join()
        assertFalse(processing.playbackFailed)
        server?.close()

        val ready = model(handler = serving(playbackUrl = { null }))
        ready.load().join()
        assertTrue(ready.playbackFailed)
    }

    @Test
    fun aVideoThatAttachesOnRefreshClearsTheFailure() = runBlocking {
        var refused = true
        val model =
            model(handler = serving(playbackUrl = { if (refused) null else "$it/media/demo.mp4" }))
        model.load().join()
        assertTrue(model.playbackFailed)

        refused = false
        model.refresh().join()

        assertEquals("${checkNotNull(server).environment.baseUrl}/media/demo.mp4", model.mediaUrl)
        assertFalse(model.playbackFailed)
    }

    @Test
    fun aRefreshAfterThePlayerFailsAttachesTheVideoAgain() = runBlocking {
        val model = model(handler = serving())
        model.load().join()
        model.reportPlaybackFailure()

        model.refresh().join()

        assertEquals(2, requests("GET", "/api/mobile/caps/cap_a/playback"))
        assertEquals("${checkNotNull(server).environment.baseUrl}/media/demo.mp4", model.mediaUrl)
        assertFalse(model.playbackFailed)
    }

    @Test
    fun refreshingAttachesTheVideoOnce() = runBlocking {
        val model = model(handler = serving())
        model.load().join()

        model.refresh().join()

        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a/playback"))
    }

    private fun editing(status: String): (RecordedRequest) -> Reply = { request ->
        if (request.path.endsWith("/edit")) {
            json("""{"status":"$status","duration":61.2,"hasEdits":true}""")
        } else {
            json(detail(Samples.cap("cap_a")))
        }
    }

    @Test
    fun anEditableCapOpensTheEditorFromWhereTheVideoIsNow() = runBlocking {
        val model = model(handler = editing("available"))
        var opened: CapEditState? = null

        model.openEditor { opened = it }?.join()

        assertEquals(CapEditState(CapEditState.Status.AVAILABLE, 61.2, hasEdits = true), opened)
        assertFalse(model.isOpeningEditor)
        assertNull(session.toasts.current.value)
    }

    @Test
    fun editingWithoutProAsksToUpgrade() = runBlocking {
        val model = model(handler = editing("pro_required"))

        model.openEditor { throw AssertionError("The editor opened") }?.join()

        assertTrue(model.showsEditingProRequired)
    }

    @Test
    fun aCapWithAnEditRenderingSaysSo() = runBlocking {
        val model = model(handler = editing("busy"))

        model.openEditor { throw AssertionError("The editor opened") }?.join()

        assertEquals(
            "An edit is already processing for this Cap. Try again when it's finished.",
            session.toasts.current.value?.message,
        )
    }

    @Test
    fun aCapThatCantBeEditedSaysWhy() = runBlocking {
        val model = model(handler = editing("not_editable"))

        model.openEditor { throw AssertionError("The editor opened") }?.join()

        assertEquals(
            "This Cap can't be edited until it has finished processing.",
            session.toasts.current.value?.message,
        )
        assertFalse(model.showsEditingProRequired)
    }

    @Test
    fun aFailedEditCheckIsShownAsAnErrorAndCanBeTriedAgain() = runBlocking {
        val model = model { json("{}", status = 500) }

        model.openEditor { throw AssertionError("The editor opened") }?.join()

        assertEquals(CapApiError.Server(500).description, session.toasts.current.value?.message)
        assertFalse(model.isOpeningEditor)
        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a/edit"))
    }

    @Test
    fun aSavedEditWaitsForTheNewVersionBeforePlaying() = runBlocking {
        val processing = AtomicBoolean(false)
        val model = model { request ->
            when {
                request.path.endsWith("/playback") ->
                    json(
                        """{"kind":"mp4","url":"/api/mobile/caps/cap_a/video.mp4","transcriptUrl":null}"""
                    )
                processing.get() ->
                    json(detail(Samples.cap("cap_a", upload = Samples.processing(10))))
                else -> json(detail(Samples.cap("cap_a")))
            }
        }
        model.load().join()
        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a/playback"))

        processing.set(true)
        model.prepareForNewVersion().join()

        assertNull(model.mediaUrl)
        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a/playback"))
        val poll = checkNotNull(model.poll)
        processing.set(false)
        clock.advance(6.seconds)
        poll.join()

        assertEquals(2, requests("GET", "/api/mobile/caps/cap_a/playback"))
        assertTrue(model.mediaUrl != null)
    }

    @Test
    fun aNewVersionFetchesItsTranscriptOnceItsPlaybackIsReady() = runBlocking {
        val processing = AtomicBoolean(false)
        val edited = AtomicBoolean(false)
        val model = model { request ->
            val base = checkNotNull(server).environment.baseUrl
            when {
                request.path.endsWith("/playback") ->
                    json(
                        """{"kind":"mp4","url":"$base/media/demo.mp4",""" +
                            """"transcriptUrl":"$base/media/demo.vtt"}"""
                    )
                request.path == "/media/demo.vtt" -> {
                    val line = if (edited.get()) "After the edit" else "Hello there"
                    Reply(
                        200,
                        mapOf("Content-Type" to "text/vtt"),
                        "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\n$line\n".toByteArray(),
                    )
                }
                processing.get() ->
                    json(
                        detail(
                            Samples.cap("cap_a", upload = Samples.processing(10)),
                            transcriptionStatus = "COMPLETE",
                        )
                    )
                else -> json(detail(Samples.cap("cap_a"), transcriptionStatus = "COMPLETE"))
            }
        }
        model.load().join()
        assertEquals(listOf("Hello there"), model.captions?.map { it.text })

        processing.set(true)
        edited.set(true)
        model.prepareForNewVersion().join()

        assertNull(model.captions)
        assertEquals(1, requests("GET", "/media/demo.vtt"))
        val poll = checkNotNull(model.poll)
        processing.set(false)
        clock.advance(6.seconds)
        poll.join()

        assertEquals(listOf("After the edit"), model.captions?.map { it.text })
    }

    companion object {
        fun detail(
            cap: String,
            viewer: String = "{}",
            transcriptionStatus: String? = null,
            chapters: String = "[]",
            comments: String = "[]",
        ): String =
            """{"cap":$cap,"summary":null,"chapters":$chapters,""" +
                """"transcriptionStatus":${transcriptionStatus?.let { "\"$it\"" }},""" +
                """"comments":$comments,"shareUrl":"https://cap.so/s/cap_a","viewer":$viewer}"""
    }
}

@OptIn(InternalCoroutinesApi::class, ExperimentalCoroutinesApi::class)
private class DelayLog(clock: ModelClock) : CoroutineDispatcher(), Delay {
    private val inner = UnconfinedTestDispatcher(clock.scheduler)
    private val scheduled = Channel<Long>(Channel.UNLIMITED)

    suspend fun next(): Long = scheduled.receive()

    override fun isDispatchNeeded(context: CoroutineContext): Boolean =
        inner.isDispatchNeeded(context)

    override fun dispatch(context: CoroutineContext, block: Runnable) {
        inner.dispatch(context, block)
    }

    override fun scheduleResumeAfterDelay(
        timeMillis: Long,
        continuation: CancellableContinuation<Unit>,
    ) {
        inner.scheduleResumeAfterDelay(timeMillis, continuation)
        scheduled.trySend(timeMillis)
    }
}
