// Caption box shared by both share players. It fades while the seek bar is
// hovered, or a comment marker's card is open, so neither overlaps a line.
export const CAPTION_CUE_CLASS =
	"pointer-events-none absolute left-1/2 z-[55] max-w-[min(92%,44ch)] -translate-x-1/2 rounded bg-black/60 px-2.5 py-1 text-center text-[13px] font-medium leading-[18px] text-white backdrop-blur-sm transition-[bottom,opacity] duration-150 ease-snap motion-reduce:transition-none max-[399px]:line-clamp-2 sm:text-lg sm:leading-[27px] [[data-slot=media-player]:has([data-slot=media-player-seek][data-hovering])_&]:opacity-0 [[data-slot=media-player]:has([data-comment-stamp]:hover,[data-comment-stamp]:focus-within)_&]:opacity-0";
// The control bar and the comment markers above it end below 88px on phones
// and 89px on larger screens.
export const CAPTION_CUE_LIFT_CLASS =
	"bottom-3 sm:bottom-6 [[data-controls-visible]_&]:bottom-[88px] sm:[[data-controls-visible]_&]:bottom-[104px]";
