package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import androidx.core.graphics.createBitmap
import java.io.ByteArrayOutputStream
import java.io.Closeable
import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketException
import kotlin.concurrent.thread

class GalleryImageServer : Closeable {
    private val socket = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))
    private val image: ByteArray = run {
        val bitmap = createBitmap(640, 360)
        val paint = Paint()
        paint.shader =
            LinearGradient(
                0f,
                0f,
                640f,
                360f,
                intArrayOf(0xFF1E3A8A.toInt(), 0xFF4785FF.toInt(), 0xFFFFCC00.toInt()),
                null,
                Shader.TileMode.CLAMP,
            )
        Canvas(bitmap).drawPaint(paint)
        ByteArrayOutputStream()
            .also { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
            .toByteArray()
    }

    val origin: String
        get() = "http://127.0.0.1:${socket.localPort}"

    init {
        thread(isDaemon = true) {
            while (true) {
                val connection =
                    try {
                        socket.accept()
                    } catch (_: SocketException) {
                        return@thread
                    }
                try {
                    connection.use(::serve)
                } catch (_: IOException) {
                    continue
                }
            }
        }
    }

    private fun serve(connection: Socket) {
        val reader = connection.getInputStream().bufferedReader(Charsets.ISO_8859_1)
        while (!reader.readLine().isNullOrEmpty()) continue
        val head =
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\n" +
                "Content-Length: ${image.size}\r\nConnection: close\r\n\r\n"
        val output = connection.getOutputStream()
        output.write(head.toByteArray(Charsets.ISO_8859_1))
        output.write(image)
        output.flush()
    }

    override fun close() = socket.close()
}
