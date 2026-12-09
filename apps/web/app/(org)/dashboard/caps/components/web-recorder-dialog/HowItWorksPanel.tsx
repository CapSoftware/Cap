"use client";

import { AnimatePresence, motion } from "framer-motion";
import type { LucideIcon } from "lucide-react";
import { CloudUploadIcon, LinkIcon, PictureInPictureIcon } from "lucide-react";
import { Icon } from "@/components/app-ui/icon";
import { RecorderPanelHeader } from "./RecorderPanelHeader";

const HOW_IT_WORKS_ITEMS = [
	{
		title: "Uploads while you record",
		description:
			"In supported browsers your recording uploads as you go. Otherwise it uploads right after you stop.",
		glyph: CloudUploadIcon,
	},
	{
		title: "Link ready when you stop",
		description:
			"Stopping finishes the upload, so your link is ready to copy straight away.",
		glyph: LinkIcon,
	},
	{
		title: "Keep your camera in shot",
		description:
			"Pick a camera to open a picture-in-picture bubble, then record full screen so it's captured. Without picture-in-picture, the camera only shows on this page.",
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
