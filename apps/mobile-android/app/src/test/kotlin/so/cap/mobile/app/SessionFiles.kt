package so.cap.mobile.app

import java.io.File
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey

class SessionFiles(private val directory: File, private val origin: String = "https://cap.so") {
    private val key: SecretKey = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()

    val file = File(directory, "session")

    fun store() = CredentialStore(file, origin) { key }

    fun vault() = CredentialVault(store())
}
