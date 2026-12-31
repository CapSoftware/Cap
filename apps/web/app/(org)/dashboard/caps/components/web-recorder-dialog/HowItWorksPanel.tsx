"use client";

import { AnimatePresence, motion } from "framer-motion";
import type { LucideIcon } from "lucide-react";
import {
	ArrowLeftIcon,
	CloudUploadIcon,
	PictureInPictureIcon,
	ShieldCheckIcon,
} from "lucide-react";

const HOW_IT_WORKS_ITEMS = [
	{
		title: "Uploads while you record",
		description:
			"Your recording uploads in the background as you go, so your link is ready the moment you stop.",
		Icon: CloudUploadIcon,
		accent: "bg-blue-3 text-blue-11 dark:bg-blue-4 dark:text-blue-10",
	},
	{
		title: "Saved on this device too",
		description:
			"Every second is also kept on this device. If your browser closes or crashes, the recording uploads to the same link next time you open Cap.",
		Icon: ShieldCheckIcon,
		accent: "bg-green-3 text-green-11 dark:bg-green-4 dark:text-green-10",
	},
	{
		title: "Your camera floats on top",
		description:
			"Pick a camera and it pops out in picture in picture, so it stays above your other windows and shows up when you record your full screen.",
		Icon: PictureInPictureIcon,
		accent: "bg-purple-3 text-purple-11 dark:bg-purple-4 dark:text-purple-10",
	},
] as const satisfies Array<{
	title: string;
	description: string;
	Icon: LucideIcon;
	accent: string;
}>;

interface HowItWorksPanelProps {
	open: boolean;
	onClose: () => void;
}

export const HowItWorksPanel = ({ open, onClose }: HowItWorksPanelProps) => {
	return (
		<AnimatePresence mode="wait">
			{open && (
				<motion.div
					key="web-recorder-how-it-works"
					initial={{ opacity: 0, y: -12 }}
					animate={{ opacity: 1, y: 0 }}
					exit={{ opacity: 0, y: -12 }}
					transition={{ duration: 0.2, ease: "easeOut" }}
					className="absolute inset-0 z-40 flex flex-col gap-5 rounded-lg border border-gray-3 bg-gray-1 p-5 shadow-lg dark:bg-gray-2"
				>
					<div className="flex items-center justify-between">
						<button
							type="button"
							onClick={onClose}
							className="flex items-center gap-1.5 text-sm font-medium text-gray-11 transition-colors hover:text-gray-12"
						>
							<ArrowLeftIcon className="size-4" />
							Back
						</button>
						<h2 className="text-base font-semibold text-gray-12">
							How it works
						</h2>
						<span className="h-9 w-9" aria-hidden />
					</div>
					<div className="flex-1 min-h-0 overflow-y-auto pr-1 pb-1">
						<div className="space-y-4">
							{HOW_IT_WORKS_ITEMS.map(
								({ title, description, Icon, accent }) => (
									<div
										key={title}
										className="rounded-xl border border-gray-4 bg-gray-2 p-4 transition-colors hover:border-gray-5 dark:bg-gray-3"
									>
										<div className="flex items-start gap-4">
											<div
												className={`flex h-10 w-10 shrink-0 items-center justify-center rounded-full ${accent}`}
											>
												<Icon className="size-5" aria-hidden />
											</div>
											<div className="flex-1 space-y-1.5">
												<h3 className="text-sm font-semibold text-gray-12">
													{title}
												</h3>
												<p className="text-xs leading-relaxed text-gray-11">
													{description}
												</p>
											</div>
										</div>
									</div>
								),
							)}
						</div>
					</div>
				</motion.div>
			)}
		</AnimatePresence>
	);
};
