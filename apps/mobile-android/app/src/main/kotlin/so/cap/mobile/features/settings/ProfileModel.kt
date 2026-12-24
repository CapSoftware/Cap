package so.cap.mobile.features.settings

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
import so.cap.kit.CapApiException
import so.cap.kit.CapUser
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast

class ProfileModel(private val session: SessionModel) {
    private data class Names(val first: String, val last: String)

    class Refusal(val first: String, val last: String)

    var isSaving: Boolean by mutableStateOf(false)
        private set

    var isUpdatingImage: Boolean by mutableStateOf(false)
        private set

    // The photo as it was cropped here, so it never waits for the server's copy to load.
    var photo: ImageBitmap? by mutableStateOf(null)
        private set

    /** The last names the server turned down. A field that still shows one has to let go of it. */
    var refusal: Refusal? by mutableStateOf(null)
        private set

    private var saved: Names? = null
    private var saves = 0

    fun save(first: String, last: String, done: String?, undo: String? = null): Job? {
        val user = session.bootstrap?.user ?: return null
        val next = Names(first.trim(), last.trim())
        val before = user.names()
        if (!isValidFirstName(next.first) || !isValidLastName(next.last) || next == before) {
            return null
        }
        if (!isSaving) saved = before
        val save = ++saves
        isSaving = true
        session.updateUser(user.with(next))
        return session.scope.launch {
            session.profileWrites.withLock {
                try {
                    val answer = session.api.updateProfile(next.first, next.last.ifEmpty { null })
                    saved = answer.names()
                    if (save == saves) {
                        show(answer.names())
                        done?.let { message ->
                            session.toasts.show(
                                message,
                                action =
                                    undo?.let {
                                        Toast.Action(it) {
                                            save(before.first, before.last, done = null)
                                        }
                                    },
                            )
                        }
                    }
                } catch (failure: CapApiException) {
                    if (save == saves) {
                        saved?.let(::show)
                        refusal = Refusal(first, last)
                        session.toasts.show(failure.error)
                    }
                } finally {
                    if (save == saves) isSaving = false
                }
            }
        }
    }

    fun updateImage(
        change: suspend () -> CapUser,
        done: String,
        chosen: ImageBitmap? = null,
    ): Job {
        val before = session.bootstrap?.user?.imageUrl
        val shownBefore = photo
        isUpdatingImage = true
        photo = chosen
        if (chosen == null) showImage(null)
        return session.scope.launch {
            session.profileWrites.withLock {
                try {
                    showImage(change().imageUrl)
                    session.toasts.show(done)
                } catch (failure: CapApiException) {
                    photo = shownBefore
                    showImage(before)
                    session.toasts.show(failure.error)
                } finally {
                    isUpdatingImage = false
                }
            }
        }
    }

    private fun showImage(url: String?) {
        session.bootstrap?.user?.let { session.updateUser(it.copy(imageUrl = url)) }
    }

    private fun show(names: Names) {
        session.bootstrap?.user?.let { session.updateUser(it.with(names)) }
    }

    private fun CapUser.names() = Names(name.orEmpty(), lastName.orEmpty())

    private fun CapUser.with(names: Names) =
        copy(name = names.first, lastName = names.last.ifEmpty { null })

    companion object {
        private const val NAME_LIMIT = 255

        fun isValidFirstName(value: String): Boolean = value.trim().length in 1..NAME_LIMIT

        fun isValidLastName(value: String): Boolean = value.trim().length <= NAME_LIMIT
    }
}
