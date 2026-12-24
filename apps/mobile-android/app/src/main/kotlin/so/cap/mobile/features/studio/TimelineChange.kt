package so.cap.mobile.features.studio

import androidx.annotation.StringRes
import so.cap.kit.StudioChange
import so.cap.mobile.R

/** What Undo and Redo call a change. */
@get:StringRes
internal val StudioChange.label: Int
    get() =
        when (this) {
            StudioChange.SPLIT -> R.string.timeline_change_split
            StudioChange.TRIM -> R.string.timeline_change_trim
            StudioChange.MOVE_CLIP -> R.string.timeline_change_move_clip
            StudioChange.DELETE_CLIP -> R.string.timeline_change_delete_clip
            StudioChange.CUT -> R.string.timeline_change_cut
            StudioChange.BRING_BACK -> R.string.timeline_change_bring_back
            StudioChange.FIX_WORD -> R.string.timeline_change_fix_word
            StudioChange.SPEED -> R.string.timeline_change_speed
            StudioChange.ADD_ZOOM -> R.string.timeline_change_add_zoom
            StudioChange.FIND_ZOOMS -> R.string.timeline_change_find_zooms
            StudioChange.MOVE_ZOOM -> R.string.timeline_change_move_zoom
            StudioChange.KEEP_ZOOM -> R.string.timeline_change_keep_zoom
            StudioChange.CHANGE_ZOOM -> R.string.timeline_change_zoom
            StudioChange.DELETE_ZOOM -> R.string.timeline_change_delete_zoom
            StudioChange.HIDE -> R.string.timeline_change_hide
            StudioChange.MOVE_HIDDEN -> R.string.timeline_change_move_hidden
            StudioChange.RESIZE_HIDDEN -> R.string.timeline_change_resize_hidden
            StudioChange.RESTYLE_HIDDEN -> R.string.timeline_change_restyle_hidden
            StudioChange.RETIME_HIDDEN -> R.string.timeline_change_retime_hidden
            StudioChange.UNHIDE -> R.string.timeline_change_unhide
            StudioChange.CAMERA -> R.string.timeline_change_camera
            StudioChange.CAPTIONS -> R.string.timeline_change_captions
            StudioChange.BACKGROUND -> R.string.timeline_change_background
            StudioChange.FRAME -> R.string.timeline_change_frame
            StudioChange.SHAPE -> R.string.timeline_change_shape
            StudioChange.OTHER -> R.string.timeline_change_other
        }
