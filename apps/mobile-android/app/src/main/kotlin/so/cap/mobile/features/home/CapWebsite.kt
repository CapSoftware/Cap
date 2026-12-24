package so.cap.mobile.features.home

import so.cap.kit.CapEnvironment
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel

// The phone may fill a folder. Renaming, deleting and moving are only done on the website.
internal fun CapEnvironment.folderUrl(scope: LibraryScope, folderId: String): String {
    val space = scope.spaceId
    return if (space == null) url("dashboard/folder/$folderId")
    else url("dashboard/spaces/$space/folder/$folderId")
}

internal fun CapEnvironment.capsUrl(library: LibraryKey): String {
    val folder = library.folderId
    val space = library.scope.spaceId
    return when {
        folder != null -> folderUrl(library.scope, folder)
        space != null -> url("dashboard/spaces/$space")
        else -> url("dashboard/caps")
    }
}

internal fun SessionModel.managesFolders(scope: LibraryScope): Boolean =
    scope == LibraryScope.Personal || spaces.any { it.id == scope.spaceId && it.canManage }
