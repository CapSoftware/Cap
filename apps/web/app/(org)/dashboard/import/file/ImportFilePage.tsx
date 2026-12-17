"use client";

import { useStore } from "@tanstack/react-store";
import clsx from "clsx";
import { Upload } from "lucide-react";
import { useRouter } from "next/navigation";
import { useCallback, useId, useRef, useState } from "react";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { useUploadingContext } from "@/app/(org)/dashboard/caps/UploadingContext";
import { Icon } from "@/components/app-ui/icon";
import { UpgradeModal } from "@/components/UpgradeModal";
import {
	type LoomImportDestination,
	loomImportDestinationHref,
} from "@/lib/loom-import-destination";
import { importMediaFile } from "../import-media";
import styles from "./import-progress.module.css";

export const ImportFilePage = ({
	destination = {},
}: {
	destination?: LoomImportDestination;
}) => {
	const { user, activeOrganization } = useDashboardContext();
	const router = useRouter();
	const formatsId = useId();
	const destinationId = useId();
	const inputRef = useRef<HTMLInputElement>(null);
	const { uploadingStore, setUploadStatus } = useUploadingContext();
	const isUploading = useStore(uploadingStore, (s) => !!s.uploadStatus);
	const [upgradeModalOpen, setUpgradeModalOpen] = useState(!user?.isPro);
	const [isDragOver, setIsDragOver] = useState(false);

	const processFile = useCallback(
		async (file: File) => {
			if (!user || !activeOrganization) return;

			if (!user.isPro) {
				setUpgradeModalOpen(true);
				return;
			}

			// Uploads go to the personal library; a space folder id is not one of
			// its folders.
			const folderId = destination.spaceId ? undefined : destination.folderId;
			const ok = await importMediaFile({
				file,
				folderId,
				orgId: activeOrganization.organization.id,
				setUploadStatus,
			});

			if (ok) router.push(loomImportDestinationHref({ folderId }));
		},
		[user, activeOrganization, setUploadStatus, router, destination],
	);

	const handleFileChange = async (e: React.ChangeEvent<HTMLInputElement>) => {
		const file = e.target.files?.[0];
		if (!file) return;
		await processFile(file);
		if (inputRef.current) inputRef.current.value = "";
	};

	const handleDragOver = (e: React.DragEvent) => {
		if (!e.dataTransfer.types.includes("Files")) return;
		e.preventDefault();
		if (isUploading) {
			e.dataTransfer.dropEffect = "none";
			return;
		}
		e.dataTransfer.dropEffect = "copy";
		setIsDragOver(true);
	};

	const handleDragLeave = (e: React.DragEvent) => {
		const next = e.relatedTarget;
		if (next instanceof Node && e.currentTarget.contains(next)) return;
		setIsDragOver(false);
	};

	const handleDrop = useCallback(
		async (e: React.DragEvent) => {
			e.preventDefault();
			setIsDragOver(false);
			if (isUploading) return;
			const file = e.dataTransfer.files[0];
			if (!file) return;
			await processFile(file);
		},
		[processFile, isUploading],
	);

	const handleBrowseClick = () => {
		// aria-disabled keeps focus on the zone while an upload runs.
		if (!user || isUploading) return;

		if (!user.isPro) {
			setUpgradeModalOpen(true);
			return;
		}

		inputRef.current?.click();
	};

	const uploadStatus = useStore(uploadingStore, (s) => s.uploadStatus);
	const progressPercent =
		uploadStatus && "progress" in uploadStatus
			? Math.round(uploadStatus.progress)
			: null;
	const statusLabel = uploadStatus
		? uploadStatus.status === "parsing"
			? "Reading video"
			: uploadStatus.status === "creating"
				? "Preparing"
				: uploadStatus.status === "uploadingVideo"
					? `Uploading ${progressPercent ?? 0}%`
					: "Processing"
		: null;
	const announcement =
		uploadStatus?.status === "uploadingVideo"
			? "Uploading"
			: (statusLabel ?? "");
	const showDeterminate =
		uploadStatus?.status === "uploadingVideo" && progressPercent !== null;

	return (
		<section
			aria-label="Upload a file"
			className="flex flex-col flex-1 mx-auto w-full max-w-4xl"
			onDragOver={handleDragOver}
			onDragLeave={handleDragLeave}
			onDrop={handleDrop}
		>
			<p id={destinationId} className="mb-6 text-ui text-fg-2">
				{!user.isPro && "Uploading a video or image requires Cap Pro. "}
				{destination.spaceId
					? "Your file will go to My Caps. You can share it with this space after uploading."
					: user.isPro && "Upload a video or image from your device."}
			</p>

			<button
				type="button"
				aria-disabled={isUploading || undefined}
				aria-describedby={
					isUploading
						? undefined
						: destination.spaceId
							? `${destinationId} ${formatsId}`
							: formatsId
				}
				onClick={handleBrowseClick}
				className={clsx(
					"flex relative flex-col justify-center items-center px-6 py-14 w-full rounded-xl border-2 border-dashed transition-colors duration-150 ease-snap focus-ring sm:px-8 sm:py-16",
					isUploading
						? "cursor-default border-app-line bg-app-sunken"
						: isDragOver
							? "border-app-accent bg-app-accent-soft"
							: "border-app-line-strong bg-app-surface hover:border-[var(--gray-a8)] hover:bg-app-hover",
				)}
			>
				{isUploading ? (
					<span className="flex flex-col gap-3 items-center w-full">
						<span className="font-medium tabular-nums text-body text-fg-1">
							{statusLabel}
						</span>
						<span className="block overflow-hidden relative w-48 h-0.5 rounded-full bg-app-line">
							<span
								className={clsx(
									"block h-full rounded-full bg-app-accent",
									showDeterminate
										? "transition-[width] duration-300 ease-snap motion-reduce:transition-none"
										: styles.indeterminate,
								)}
								style={
									showDeterminate ? { width: `${progressPercent}%` } : undefined
								}
							/>
						</span>
					</span>
				) : (
					<span className="flex flex-col gap-4 items-center">
						<span
							className={clsx(
								"flex justify-center items-center rounded-full transition-colors duration-150 size-14 bg-app-sunken",
								isDragOver ? "text-app-accent-text" : "text-fg-3",
							)}
						>
							<Icon icon={Upload} size={24} />
						</span>
						<span className="flex flex-col gap-1 items-center">
							<span className="font-medium text-body text-fg-1">
								<span className="[@media(pointer:coarse)]:hidden">
									Drag and drop your video or image here
								</span>
								<span className="hidden [@media(pointer:coarse)]:inline">
									Choose a video or image
								</span>
							</span>
							<span id={formatsId} className="text-caption text-fg-2">
								MP4, MOV, AVI, MKV, WebM, JPG or PNG
							</span>
						</span>
						<span className="inline-flex justify-center items-center px-3 mt-1 h-8 font-medium rounded-lg border shadow-app-xs border-app-line-strong bg-app-surface text-ui text-fg-1 [@media(pointer:coarse)]:h-10">
							{user.isPro ? "Browse files" : "Upgrade to Pro"}
						</span>
					</span>
				)}
			</button>

			{/* Announces each stage once, not every percent. */}
			<output aria-live="polite" className="sr-only">
				{announcement}
			</output>

			<input
				ref={inputRef}
				type="file"
				tabIndex={-1}
				aria-hidden
				accept="video/*,image/jpeg,image/png,.mov,.MOV,.mp4,.MP4,.avi,.AVI,.mkv,.MKV,.webm,.WEBM,.m4v,.M4V,.jpg,.JPG,.jpeg,.JPEG,.png,.PNG"
				onChange={handleFileChange}
				className="hidden"
			/>

			<UpgradeModal
				open={upgradeModalOpen}
				onOpenChange={setUpgradeModalOpen}
			/>
		</section>
	);
};
