import { Play } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import type { ReactNode } from "react";
import { Icon } from "@/components/app-ui/icon";
import { PlayButtonRim } from "@/components/app-ui/play-button-rim";

export function PlaybackStartControls({
	visible,
	onPlay,
	children,
}: {
	visible: boolean;
	onPlay: () => void;
	children: ReactNode;
}) {
	return (
		<div
			data-slot="media-player-start"
			inert={!visible || undefined}
			className="flex absolute inset-0 z-20 flex-col gap-4 justify-center items-center pointer-events-none"
		>
			<div className="relative size-11 shrink-0 xs:size-12 md:size-14">
				<AnimatePresence>
					{visible && (
						<motion.div
							key="play"
							exit={{ opacity: 0 }}
							transition={{ duration: 0.15, ease: "easeOut" }}
							className="absolute inset-0 pointer-events-auto"
						>
							<BigPlayButton onPlay={onPlay} />
						</motion.div>
					)}
				</AnimatePresence>
			</div>
			{children && <div className="h-8 shrink-0">{children}</div>}
		</div>
	);
}

function BigPlayButton({ onPlay }: { onPlay: () => void }) {
	return (
		<button
			data-glass-host=""
			type="button"
			aria-label="Play video"
			onClick={onPlay}
			className="player-brand-play cap-play-disc absolute inset-0 z-10 m-auto flex size-full cursor-pointer items-center justify-center rounded-full bg-app-accent-fill text-white animate-in fade-in-0 duration-150 focus-visible:outline focus-visible:outline-[3px] focus-visible:outline-white focus-visible:outline-offset-[6px] motion-reduce:animate-none"
		>
			<PlayButtonRim />
			<Icon
				icon={Play}
				size={24}
				className="size-5 translate-x-[1.5px] fill-current md:size-6"
			/>
		</button>
	);
}
