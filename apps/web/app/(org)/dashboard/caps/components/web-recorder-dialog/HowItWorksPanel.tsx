"use client";

import { AnimatePresence, motion } from "framer-motion";
import type { LucideIcon } from "lucide-react";
import {
	CloudUploadIcon,
	PictureInPictureIcon,
	ShieldCheckIcon,
} from "lucide-react";
import { Icon } from "@/components/app-ui/icon";
import { RecorderPanelHeader } from "./RecorderPanelHeader";

const HOW_IT_WORKS_ITEMS = [
	{
		title: "Uploads while you record",
		description:
			"Your recording uploads in the background as you go, so your link is ready the moment you stop.",
		glyph: CloudUploadIcon,
	},
	{
		title: "Saved on this device too",
		description:
			"Every second is also kept on this device. If your browser closes or crashes, the recording uploads to the same link next time you open Cap.",
		glyph: ShieldCheckIcon,
	},
	{
		title: "Your camera floats on top",
		description:
			"Pick a camera and it pops out in picture in picture, so it stays above your other windows and shows up when you record your full screen.",
		glyph: PictureInPictureIcon,
	},
] as const satisfies Array<{
	title: string;
	description: string;
	glyph: LucideIcon;
}>;

interface HowItWorksPanelProps {
	open: boolean;
	onClose: () => void;
}

export const HowItWorksPanel = ({ open, onClose }: HowItWorksPanelProps) => {
	return (
		<AnimatePresence>
			{open && (
				<motion.div
					key="web-recorder-how-it-works"
					initial={{ opacity: 0 }}
					animate={{ opacity: 1 }}
					exit={{ opacity: 0 }}
					transition={{ duration: 0.15, ease: "easeOut" }}
					className="absolute inset-0 z-40 flex flex-col bg-app-raised"
				>
					<RecorderPanelHeader title="How it works" onBack={onClose} />
					<ul className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-4 py-4">
						{HOW_IT_WORKS_ITEMS.map(({ title, description, glyph }) => (
							<li
								key={title}
								className="grid grid-cols-[16px_1fr] gap-x-3 gap-y-1"
							>
								<Icon
									icon={glyph}
									size={16}
									className="row-span-2 mt-px text-fg-3"
								/>
								<h3 className="text-ui font-medium text-fg-1">{title}</h3>
								<p className="text-caption text-fg-2">{description}</p>
							</li>
						))}
					</ul>
				</motion.div>
			)}
		</AnimatePresence>
	);
};
