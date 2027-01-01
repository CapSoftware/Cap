package so.cap.kit

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class UploadTest {
    @get:Rule val folder = TemporaryFolder()

    private val local =
        UploadEngine(CapEnvironment.parse("http://localhost:3000", allowInsecureLocalhost = true)!!)

    @Test
    fun writesMultipartBodyWithFieldsBeforeFile() {
        val file = folder.newFile("clip.mp4").apply { writeText("VIDEO") }
        val body = File(folder.root, "body")
        MultipartBody.write(
            fields = mapOf("key" to "u/v/raw.mp4", "Policy" to "abc"),
            file = file,
            fileName = "clip\"\r\n.mp4",
            contentType = "video/mp4",
            boundary = "B",
            destination = body,
        )
        assertEquals(
            "--B\r\nContent-Disposition: form-data; name=\"Policy\"\r\n\r\nabc\r\n" +
                "--B\r\nContent-Disposition: form-data; name=\"key\"\r\n\r\nu/v/raw.mp4\r\n" +
                "--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.mp4\"\r\n" +
                "Content-Type: video/mp4\r\n\r\nVIDEO\r\n--B--\r\n",
            body.readText(),
        )
    }

    @Test
    fun rejectsInsecureUploadTargets() {
        val engine = UploadEngine(CapEnvironment.PRODUCTION)
        assertRefused(engine, "http://s3.amazonaws.com/x")
        assertRefused(engine, "http://localhost:3902/x")
        assertRefused(engine, "https://user@s3.amazonaws.com/x")
        assertEquals("s3.amazonaws.com", engine.validatedUrl("https://s3.amazonaws.com/x").host)
    }

    @Test
    fun allowsLocalStorageOnlyForLocalDevelopment() {
        assertEquals("localhost", local.validatedUrl("http://localhost:3902/x").host)
        assertRefused(local, "http://s3.amazonaws.com/x")
    }

    @Test
    fun refusesTargetsThatCarryUserInfo() {
        val engine = UploadEngine(CapEnvironment.PRODUCTION)
        for (url in
            listOf(
                "https://user:secret@s3.amazonaws.com/x",
                "https://:secret@s3.amazonaws.com/x",
                "https://@s3.amazonaws.com/x",
                "https://:@s3.amazonaws.com/x",
                "https://s3.amazonaws.com@evil.example/x",
                "https://s3.amazonaws.com%2Fx@evil.example/x",
            )) {
            assertRefused(engine, url)
        }
        assertRefused(local, "http://localhost@evil.example/x")
        assertRefused(local, "http://evil.example@localhost:3902/x")
    }

    @Test
    fun refusesTargetsOkHttpWouldSendSomewhereElse() {
        for (url in
            listOf(
                "http://localhost\\@evil.example/x",
                "http://evil.example\\@localhost:3902/x",
                "http://localhost:3902\\.evil.example/x",
                "http://evil.example#@localhost:3902/x",
                "http://evil.example?@localhost:3902/x",
                "http://loc%61lhost:3902/x",
                "http://\uFF4Cocalhost:3902/x",
                "http:/localhost:3902/x",
                "http:localhost:3902/x",
                "http:\\\\localhost:3902\\x",
                " http://localhost:3902/x",
                "http://localhost:3902/x\n",
                "http://local\thost:3902/x",
                "//localhost:3902/x",
                "localhost:3902/x",
                "ftp://localhost:3902/x",
                "",
            )) {
            assertRefused(local, url)
        }
        val engine = UploadEngine(CapEnvironment.PRODUCTION)
        for (url in
            listOf(
                "https:/s3.amazonaws.com/x",
                "https:\\\\s3.amazonaws.com\\x",
                "https://s3.amazonaws.com\\@evil.example/x",
                "https://s3.amazonaws%2Ecom/x",
                "https://b\u00FCcher.example/x",
                "HTTPS://s3.amazonaws.com:44300000/x",
                "s3.amazonaws.com/x",
            )) {
            assertRefused(engine, url)
        }
    }

    @Test
    fun sendsAcceptedTargetsWhereTheyRead() {
        val engine = UploadEngine(CapEnvironment.PRODUCTION)
        val expected =
            mapOf(
                "https://s3.amazonaws.com/x" to "https://s3.amazonaws.com/x",
                "HTTPS://S3.Amazonaws.COM:443/x?X-Amz-Signature=a%2Fb" to
                    "https://s3.amazonaws.com/x?X-Amz-Signature=a%2Fb",
                "https://my_bucket.s3.eu-west-1.amazonaws.com:8443/u/v/raw.mp4" to
                    "https://my_bucket.s3.eu-west-1.amazonaws.com:8443/u/v/raw.mp4",
                "https://[2001:db8::1]:9000/x" to "https://[2001:db8::1]:9000/x",
                "https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&upload_id=A-b_c" to
                    "https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&upload_id=A-b_c",
            )
        for ((written, sent) in expected) {
            assertEquals(written, sent, engine.validatedUrl(written).toString())
        }
        assertEquals(
            "http://192.168.1.20:9000/bucket/key",
            local.validatedUrl("http://192.168.1.20:9000/bucket/key").toString(),
        )
    }

    @Test
    fun localStorageMeansAPlainPrivateAddress() {
        for (host in listOf("localhost", "LOCALHOST", "127.0.0.1", "10.0.2.2", "cap-dev.local")) {
            assertEquals(host.lowercase(), local.validatedUrl("http://$host:9000/x").host)
        }
        for (host in
            listOf(
                "8.8.8.8",
                "0x7f.0.0.1",
                "2130706433",
                "127.1",
                "010.0.0.1",
                "10.0.0.1.",
                "192.168.1.256",
                "localhost.evil.example",
                "[::1]",
            )) {
            assertRefused(local, "http://$host:9000/x")
        }
    }

    private fun assertRefused(engine: UploadEngine, url: String) {
        val outcome = runCatching { engine.validatedUrl(url).toString() }
        val error = (outcome.exceptionOrNull() as? UploadException)?.error
        assertEquals(url, UploadError.InsecureTarget, error ?: outcome.getOrNull())
    }
}

internal fun uploadFailure(block: () -> Unit): UploadError {
    try {
        block()
    } catch (exception: UploadException) {
        return exception.error
    }
    throw AssertionError("Expected an UploadException")
}
