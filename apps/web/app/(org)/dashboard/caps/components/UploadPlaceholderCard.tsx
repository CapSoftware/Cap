"use client";

import { useStore } from "@tanstack/react-store";
import clsx from "clsx";
import { Upload } from "lucide-react";
import { Icon } from "@/components/app-ui/icon";
import { type UploadStatus, useUploadingContext } from "../UploadingContext";

export const UploadPlaceholderCard = () => {
	const { uploadingStore } = useUploadingContext();
	const uploadStatus = useStore(uploadingStore, (s) => s.uploadStatus);
	const fileName = useStore(uploadingStore, (s) =>
		"fileName" in s && typeof s.fileName === "string" ? s.fileName : undefined,
	);

	if (!uploadStatus) return null;

	const progress =
		"progress" in uploadStatus
			? Math.max(0, Math.min(100, uploadStatus.progress))
			: null;
	const thumbnailUrl =
		uploadStatus.status === "uploadingVideo"
			? uploadStatus.thumbnailUrl
			: undefined;

	return (
		<div className="flex flex-col w-full min-w-0">
			<div className="overflow-hidden relative w-full rounded-xl aspect-video bg-app-sunken">
				{thumbnailUrl ? (
					<img
						src={thumbnailUrl}
						alt=""
						className="object-cover w-full h-full"
					/>
				) : (
					<div className="flex justify-center items-center w-full h-full">
						<Icon icon={Upload} size={16} className="text-fg-3" />
					</div>
				)}
				<div
					aria-hidden
					className="absolute inset-x-0 bottom-0 h-0.5 bg-app-line"
				>
					<div
						className={clsx(
							"h-full bg-app-accent",
							progress === null
								? "w-1/3 motion-safe:animate-pulse"
								: "transition-[width] duration-150 ease-snap motion-reduce:transition-none",
						)}
						style={progress === null ? undefined : { width: `${progress}%` }}
					/>
				</div>
			</div>
			<div className="flex flex-col gap-1 px-0.5 pt-3 pb-1 min-w-0">
				<p className="text-ui font-medium truncate text-fg-1">
					{fileName ?? "New upload"}
				</p>
				<p className="text-caption tabular-nums text-fg-2">
					{/* Only the phase is announced; the percent would repeat on every tick. */}
					<output>{getPhaseLabel(uploadStatus)}</output>
					{isUploading(uploadStatus) && (
						<span aria-hidden> {Math.round(progress ?? 0)}%</span>
					)}
				</p>
			</div>
		</div>
	);
};

function isUploading(status: UploadStatus) {
	return (
		status.status === "uploadingThumbnail" || status.status === "uploadingVideo"
	);
}

function getPhaseLabel(status: UploadStatus) {
	switch (status.status) {
		case "parsing":
			return "Reading video";
		case "creating":
			return "Preparing";
		case "converting":
			return "Converting";
		case "uploadingThumbnail":
		case "uploadingVideo":
			return "Uploading";
		default:
			return "Processing";
	}
}
