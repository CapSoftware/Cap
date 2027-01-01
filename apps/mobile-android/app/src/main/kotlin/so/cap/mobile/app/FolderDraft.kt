package so.cap.mobile.app

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import so.cap.kit.FolderColor

class FolderDraft(val scope: LibraryScope) {
    val name = TextFieldState()

    var color: FolderColor by mutableStateOf(FolderColor.NORMAL)

    var isSaving: Boolean by mutableStateOf(false)
        internal set

    var error: String? by mutableStateOf(null)
        internal set

    companion object {
        const val NAME_LIMIT = 100

        fun keptLength(name: CharSequence): Int =
            when {
                name.length <= NAME_LIMIT -> name.length
                name[NAME_LIMIT - 1].isHighSurrogate() -> NAME_LIMIT - 1
                else -> NAME_LIMIT
            }
    }
}
