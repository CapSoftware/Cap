import { Play } from "lucide-react";
import { Icon } from "@/components/app-ui/icon";

// `player-brand-play` lets an organization's brand colour replace the fill
// (globals.css). The focus ring is white because the app ring is blue and
// disappears against the blue disc.
export function BigPlayButton({ onPlay }: { onPlay: () => void }) {
	return (
		<button
			type="button"
			aria-label="Play video"
			onClick={onPlay}
			className="player-brand-play absolute inset-0 z-10 m-auto flex size-14 cursor-pointer items-center justify-center rounded-full bg-app-accent-fill text-white shadow-[0_12px_40px_rgba(0,0,0,0.35)] ring-[6px] ring-white/15 duration-150 ease-snap animate-in fade-in-0 transition-[background-color,box-shadow,transform] hover:bg-app-accent-fill-hover active:scale-[0.96] focus-visible:outline-none focus-visible:ring-[3px] focus-visible:ring-white motion-reduce:animate-none motion-reduce:active:scale-100 xs:size-16 md:size-20"
		>
			<Icon
				icon={Play}
				size={24}
				className="size-5 translate-x-[2px] fill-current xs:size-6 md:size-7"
			/>
		</button>
	);
}
