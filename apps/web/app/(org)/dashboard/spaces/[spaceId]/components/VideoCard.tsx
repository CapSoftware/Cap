import { faHome } from "@fortawesome/free-solid-svg-icons/faHome";
import { faImage } from "@fortawesome/free-solid-svg-icons/faImage";
import { faRecordVinyl } from "@fortawesome/free-solid-svg-icons/faRecordVinyl";
import { Fit, Layout, useRive } from "@rive-app/react-canvas";
import clsx from "clsx";
import { AnimatePresence, motion } from "framer-motion";
import { Check, Minus, Plus } from "lucide-react";
import type React from "react";
import { memo, useState } from "react";
import { useTheme } from "@/app/(org)/dashboard/Contexts";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import { Tooltip } from "@/components/Tooltip";
import {
	type ImageLoadingStatus,
	VideoThumbnail,
} from "@/components/VideoThumbnail";
import { formatMonthDayYear } from "@/lib/date-format";
import type { VideoData } from "./AddVideosDialogBase";

interface VideoCardProps {
	video: VideoData;
	isSelected: boolean;
	onToggle: () => void;
	isAlreadyInEntity: boolean;
	className?: string;
}

const VideoCard: React.FC<VideoCardProps> = memo(
	({ video, isSelected, onToggle, isAlreadyInEntity, className }) => {
		const { theme } = useTheme();
		const effectiveDate = video.metadata?.customCreatedAt
			? new Date(video.metadata.customCreatedAt)
			: video.createdAt;

		const [imageStatus, setImageStatus] =
			useState<ImageLoadingStatus>("loading");

		const folderColor = video.folderColor || "normal";
		const artboard =
			theme === "dark" && folderColor === "normal"
				? "folder"
				: folderColor === "normal"
					? "folder-dark"
					: `folder-${folderColor}`;

		const { RiveComponent: FolderRive } = useRive({
			src: "/rive/dashboard.riv",
			artboard,
			animations: "idle",
			autoplay: true,
			layout: new Layout({
				fit: Fit.Contain,
			}),
		});

		return (
			<button
				type="button"
				onClick={onToggle}
				className={clsx(
					"flex relative flex-col p-3 w-full h-full rounded-xl border text-left transition-colors duration-150 ease-snap focus-ring group",
					className,
					isAlreadyInEntity && isSelected && "border-app-danger",
					isAlreadyInEntity && !isSelected && "border-app-accent",
					!isAlreadyInEntity && isSelected && "border-green-9",
					!isAlreadyInEntity && !isSelected && "border-app-line",
					isAlreadyInEntity
						? "bg-app-sunken"
						: isSelected
							? "bg-app-sunken"
							: "bg-app-surface cursor-pointer hover:bg-app-hover hover:border-app-line-strong",
				)}
			>
				<motion.div
					animate={{
						scale: isSelected || isAlreadyInEntity ? 1 : 0,
					}}
					initial={false}
					transition={{
						type: "spring",
						duration: 0.2,
					}}
					className={clsx(
						"flex absolute -top-2 -right-2 z-10 justify-center items-center rounded-full size-5",
						isSelected && isAlreadyInEntity && "bg-app-danger",
						isSelected && !isAlreadyInEntity && "bg-green-9",
						!isSelected && isAlreadyInEntity && "bg-app-accent-fill",
					)}
				>
					{/* Use AnimatePresence to properly handle icon transitions */}
					<AnimatePresence mode="wait" initial={false}>
						{isSelected && isAlreadyInEntity ? (
							<motion.div
								key="minus"
								initial={{ opacity: 0 }}
								animate={{ opacity: 1 }}
								exit={{ opacity: 0 }}
								transition={{ duration: 0.1 }}
							>
								<Minus className="text-white" size={14} />
							</motion.div>
						) : isSelected && !isAlreadyInEntity ? (
							<motion.div
								key="check"
								initial={{ opacity: 0 }}
								animate={{ opacity: 1 }}
								exit={{ opacity: 0 }}
								transition={{ duration: 0.1 }}
							>
								<Check className="text-white" size={14} />
							</motion.div>
						) : (
							isAlreadyInEntity && (
								<motion.div
									key="plus"
									initial={{ opacity: 0 }}
									animate={{ opacity: 1 }}
									exit={{ opacity: 0 }}
									transition={{ duration: 0.1 }}
								>
									<Plus className="text-white" size={14} />
								</motion.div>
							)
						)}
					</AnimatePresence>
				</motion.div>

				<div
					className={clsx(
						"overflow-visible relative mb-2 w-full h-32 rounded-lg border transition-colors bg-app-sunken border-app-line",
					)}
				>
					<VideoThumbnail
						imageClass="w-full h-full transition-all duration-200 group-hover:scale-105"
						videoId={video.id}
						alt={`${video.name} Thumbnail`}
						objectFit="cover"
						containerClass="!h-full !rounded-lg"
						imageStatus={imageStatus}
						setImageStatus={setImageStatus}
						showPreview={video.isScreenshot !== true}
						isScreenshot={video.isScreenshot === true}
					/>
					{video.isScreenshot === true && (
						<span
							title="Screenshot"
							className="absolute bottom-2 left-2 z-30 flex size-6 items-center justify-center rounded-full bg-black/60 text-white backdrop-blur-sm"
						>
							<FontAwesomeIcon icon={faImage} className="size-3" />
							<span className="sr-only">Screenshot</span>
						</span>
					)}
				</div>

				<div className="space-y-2 min-h-fit">
					<div className="flex flex-col gap-1">
						<Tooltip content={video.name}>
							<h3 className={clsx("font-medium truncate text-ui text-fg-1")}>
								{video.name}
							</h3>
						</Tooltip>
						<p className="text-caption text-fg-2">
							{formatMonthDayYear(effectiveDate)}
						</p>
					</div>
					<div className="flex gap-1.5 items-center text-caption text-fg-3">
						{video.folderName ? (
							<>
								<FolderRive
									key={theme + folderColor}
									color={folderColor}
									className="size-4"
								/>
								<p className="truncate text-fg-2">{video.folderName}</p>
							</>
						) : isAlreadyInEntity ? (
							<>
								<FontAwesomeIcon icon={faHome} className="size-3 text-fg-3" />
								<p className="truncate text-fg-2">Root</p>
							</>
						) : (
							<>
								<FontAwesomeIcon
									icon={faRecordVinyl}
									className="size-3 text-fg-3"
								/>
								<p className="truncate text-fg-2">Caps</p>
							</>
						)}
					</div>
				</div>
			</button>
		);
	},
);

export default VideoCard;
