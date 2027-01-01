package so.cap.kit

import java.time.Duration
import java.time.Instant
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class UploadTargetRefreshTest {
    @get:Rule val folder = TemporaryFolder()

    private val capId = CapId.parse("cap_1")!!
    private val rawFileKey = "user_123/cap_1/raw-upload.mp4"
    private val now = Instant.parse("2026-12-01T12:00:00Z")

    private fun server(targetStatus: Int = 200, freshStatus: Int = 200) =
        LoopbackServer { request ->
            when (request.method to request.path) {
                "POST" to "/api/mobile/uploads/cap_1/target" ->
                    if (targetStatus == 200) {
                        Reply(
                            200,
                            """{"upload":{"type":"put","url":"${request.origin}/fresh","headers":{"Content-Type":"video/mp4"}}}""",
                        )
                    } else {
                        Reply(targetStatus)
                    }
                "PUT" to "/stale" -> Reply(403)
                "PUT" to "/fresh" -> Reply(freshStatus)
                else -> Reply(500)
            }
        }

    private val RecordedRequest.origin: String
        get() = "http://${header("Host")}"

    private suspend fun LoopbackServer.upload(issuedAt: Instant) {
        val api = api()
        val engine = UploadEngine(environment)
        val file = folder.newFile().apply { writeText("VIDEO") }
        withLiveTarget(
            target =
                UploadTarget.Put(
                    "${environment.baseUrl}/stale",
                    mapOf("Content-Type" to "video/mp4"),
                ),
            issuedAt = issuedAt,
            refresh = { api.freshUploadTarget(capId, rawFileKey, "video/mp4") },
            now = now,
        ) { target ->
            engine.send(
                engine.prepareRequest(
                    file,
                    "clip.mp4",
                    "video/mp4",
                    file.length(),
                    target,
                    folder.root,
                )
            )
        }
    }

    private val LoopbackServer.calls: List<String>
        get() = requests.map { "${it.method} ${it.path}" }

    @Test
    fun anExpiredTargetIsReplacedBeforeTheTransferResumes() = runTest {
        server().use { server ->
            server.upload(issuedAt = now.minus(Duration.ofMinutes(31)))

            assertEquals(
                listOf("POST /api/mobile/uploads/cap_1/target", "PUT /fresh"),
                server.calls,
            )
            assertEquals(
                """{"rawFileKey":"user_123/cap_1/raw-upload.mp4","contentType":"video/mp4"}""",
                server.requests.first().body,
            )
            assertEquals("VIDEO", server.requests.last().body)
        }
    }

    @Test
    fun aTargetStorageRefusesIsReplacedAndTheTransferRetriedOnce() = runTest {
        server().use { server ->
            server.upload(issuedAt = now.minus(Duration.ofMinutes(5)))

            assertEquals(
                listOf("PUT /stale", "POST /api/mobile/uploads/cap_1/target", "PUT /fresh"),
                server.calls,
            )
        }
    }

    @Test
    fun aFreshTargetThatIsAlsoRefusedFailsWithoutAnotherTry() = runTest {
        server(freshStatus = 403).use { server ->
            val error = runCatching {
                server.upload(issuedAt = now.minus(Duration.ofMinutes(5)))
            }
                .exceptionOrNull()

            assertEquals(UploadError.Rejected(403), (error as UploadException).error)
            assertEquals(
                listOf("PUT /stale", "POST /api/mobile/uploads/cap_1/target", "PUT /fresh"),
                server.calls,
            )
        }
    }

    @Test
    fun aServerWithoutTheRefreshRouteKeepsTheOriginalTarget() = runTest {
        server(targetStatus = 404).use { server ->
            val error = runCatching {
                server.upload(issuedAt = now.minus(Duration.ofMinutes(31)))
            }
                .exceptionOrNull()

            assertEquals(UploadError.TargetUnavailable, (error as UploadException).error)
            assertEquals(
                listOf("POST /api/mobile/uploads/cap_1/target", "PUT /stale"),
                server.calls,
            )
        }
    }

    @Test
    fun aRefusedTargetThatCannotBeRenewedLeavesTheUploadToTryAgain() = runTest {
        server(targetStatus = 404).use { server ->
            val error = runCatching {
                server.upload(issuedAt = now.minus(Duration.ofMinutes(5)))
            }
                .exceptionOrNull()

            val reason = (error as UploadException).error
            assertEquals(UploadError.TargetUnavailable, reason)
            assertTrue(reason.isRetryable)
            assertFalse(UploadError.Rejected(403).isRetryable)
            assertEquals(
                listOf("PUT /stale", "POST /api/mobile/uploads/cap_1/target"),
                server.calls,
            )
        }
    }

    @Test
    fun aCurrentTargetIsUsedAsItIs() = runTest {
        server().use { server ->
            val engine = UploadEngine(server.environment)
            val file = folder.newFile().apply { writeText("VIDEO") }
            withLiveTarget(
                target = UploadTarget.Put("${server.environment.baseUrl}/fresh", emptyMap()),
                issuedAt = now.minus(Duration.ofMinutes(5)),
                refresh = { error("a current target needs no refresh") },
                now = now,
            ) { target ->
                engine.send(
                    engine.prepareRequest(
                        file,
                        "clip.mp4",
                        "video/mp4",
                        file.length(),
                        target,
                        folder.root,
                    )
                )
            }

            assertEquals(listOf("PUT /fresh"), server.calls)
        }
    }
}
