package so.cap.mobile

import androidx.test.ext.junit.runners.AndroidJUnit4
import java.net.Socket
import java.net.URI
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class GalleryImageServerTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    @Test
    fun keepsServingAfterClientsResetTheirConnections() {
        GalleryImageServer().use { server ->
            val port = URI(server.origin).port
            repeat(20) { Socket("127.0.0.1", port).apply { setSoLinger(true, 0) }.close() }
            Socket("127.0.0.1", port).use { socket ->
                socket.soTimeout = 5_000
                socket
                    .getOutputStream()
                    .write("GET / HTTP/1.1\r\n\r\n".toByteArray(Charsets.ISO_8859_1))
                val status = socket.getInputStream().bufferedReader(Charsets.ISO_8859_1).readLine()
                assertEquals("HTTP/1.1 200 OK", status)
            }
        }
    }
}
