package so.cap.mobile.app

import java.io.Closeable
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketException
import java.security.KeyStore
import java.util.concurrent.CopyOnWriteArrayList
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.TrustManagerFactory
import javax.net.ssl.X509TrustManager
import kotlin.concurrent.thread

class RecordedRequest(
    val method: String,
    val path: String,
    val headers: Map<String, String>,
    val body: String,
)

class Reply(
    val status: Int = 200,
    val headers: Map<String, String> = emptyMap(),
    val body: ByteArray = ByteArray(0),
    val declaresLength: Boolean = true,
)

class LoopbackServer
private constructor(
    private val socket: ServerSocket,
    private val scheme: String,
    private val handler: (RecordedRequest) -> Reply,
) : Closeable {
    val requests = CopyOnWriteArrayList<RecordedRequest>()
    val origin: String
        get() = "$scheme://127.0.0.1:${socket.localPort}"

    init {
        thread(isDaemon = true) {
            while (true) {
                val connection =
                    try {
                        socket.accept()
                    } catch (_: SocketException) {
                        return@thread
                    }
                connection.use(::serve)
            }
        }
    }

    private fun serve(connection: Socket) {
        val reader = connection.getInputStream().bufferedReader(Charsets.ISO_8859_1)
        val requestLine = reader.readLine() ?: return
        val headers = mutableMapOf<String, String>()
        while (true) {
            val line = reader.readLine()
            if (line.isNullOrEmpty()) break
            headers[line.substringBefore(':').trim().lowercase()] = line.substringAfter(':').trim()
        }
        val body = CharArray(headers["content-length"]?.toInt() ?: 0)
        var filled = 0
        while (filled < body.size) {
            val count = reader.read(body, filled, body.size - filled)
            if (count < 0) break
            filled += count
        }
        val (method, path) = requestLine.split(' ')
        val request = RecordedRequest(method, path, headers, String(body, 0, filled))
        requests += request
        val reply = handler(request)
        val head = buildString {
            append("HTTP/1.1 ${reply.status} Reply\r\n")
            reply.headers.forEach { (name, value) -> append("$name: $value\r\n") }
            if (reply.declaresLength) append("Content-Length: ${reply.body.size}\r\n")
            append("Connection: close\r\n\r\n")
        }
        val output = connection.getOutputStream()
        output.write(head.toByteArray(Charsets.ISO_8859_1))
        output.write(reply.body)
        output.flush()
    }

    override fun close() = socket.close()

    companion object {
        private val loopback: InetAddress = InetAddress.getByName("127.0.0.1")

        fun http(handler: (RecordedRequest) -> Reply): LoopbackServer =
            LoopbackServer(ServerSocket(0, 50, loopback), "http", handler)

        fun https(
            certificate: LoopbackCertificate,
            handler: (RecordedRequest) -> Reply,
        ): LoopbackServer =
            LoopbackServer(
                certificate.context.serverSocketFactory.createServerSocket(0, 50, loopback),
                "https",
                handler,
            )
    }
}

class LoopbackCertificate(directory: File) {
    val context: SSLContext
    val trustManager: X509TrustManager

    init {
        val file = File(directory, "loopback.p12")
        val password = "loopback"
        val keytool = File(System.getProperty("java.home"), "bin/keytool").path
        val exit =
            ProcessBuilder(
                    keytool,
                    "-genkeypair",
                    "-alias",
                    "loopback",
                    "-keyalg",
                    "EC",
                    "-validity",
                    "1",
                    "-dname",
                    "CN=127.0.0.1",
                    "-ext",
                    "san=ip:127.0.0.1",
                    "-storetype",
                    "PKCS12",
                    "-keystore",
                    file.path,
                    "-storepass",
                    password,
                )
                .redirectErrorStream(true)
                .start()
                .waitFor()
        check(exit == 0) { "keytool failed with exit code $exit" }
        val store = KeyStore.getInstance("PKCS12")
        file.inputStream().use { store.load(it, password.toCharArray()) }
        val keys = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm())
        keys.init(store, password.toCharArray())
        val trust = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm())
        trust.init(store)
        trustManager = trust.trustManagers.filterIsInstance<X509TrustManager>().single()
        context = SSLContext.getInstance("TLS")
        context.init(keys.keyManagers, trust.trustManagers, null)
    }
}
