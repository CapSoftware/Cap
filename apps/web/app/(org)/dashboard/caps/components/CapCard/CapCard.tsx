"use client";

import type { videos as videosSchema } from "@cap/database/schema";
import type { VideoMetadata } from "@cap/database/types";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuTrigger,
} from "@cap/ui";
import { calculateStrokeDashoffset, getProgressCircleConfig } from "@cap/utils";
import type { SpaceRuleSource, ViewerSettingKey } from "@cap/web-backend";
import { getCustomThumbnailMetadata } from "@cap/web-backend/src/Storage/custom-thumbnail";
import type { Folder, ImageUpload, Video } from "@cap/web-domain";
import { faArrowLeft } from "@fortawesome/free-solid-svg-icons/faArrowLeft";
import { faArrowRight } from "@fortawesome/free-solid-svg-icons/faArrowRight";
import { faBackwardStep } from "@fortawesome/free-solid-svg-icons/faBackwardStep";
import { faBoxArchive } from "@fortawesome/free-solid-svg-icons/faBoxArchive";
import { faBoxOpen } from "@fortawesome/free-solid-svg-icons/faBoxOpen";
import { faChartSimple } from "@fortawesome/free-solid-svg-icons/faChartSimple";
import { faCheck } from "@fortawesome/free-solid-svg-icons/faCheck";
import { faCopy } from "@fortawesome/free-solid-svg-icons/faCopy";
import { faDownload } from "@fortawesome/free-solid-svg-icons/faDownload";
import { faEllipsis } from "@fortawesome/free-solid-svg-icons/faEllipsis";
import { faGear } from "@fortawesome/free-solid-svg-icons/faGear";
import { faImage } from "@fortawesome/free-solid-svg-icons/faImage";
import { faLink } from "@fortawesome/free-solid-svg-icons/faLink";
import { faLock } from "@fortawesome/free-solid-svg-icons/faLock";
import { faScissors } from "@fortawesome/free-solid-svg-icons/faScissors";
import { faShare } from "@fortawesome/free-solid-svg-icons/faShare";
import { faTrash } from "@fortawesome/free-solid-svg-icons/faTrash";
import { faUnlock } from "@fortawesome/free-solid-svg-icons/faUnlock";
import { faVideo } from "@fortawesome/free-solid-svg-icons/faVideo";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { Effect, Option } from "effect";
import { Building2, FolderInput } from "lucide-react";
import dynamic from "next/dynamic";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { type PropsWithChildren, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { ConfirmationDialog } from "@/app/(org)/dashboard/_components/ConfirmationDialog";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { useUploadProgress } from "@/app/s/[videoId]/_components/ProgressCircle";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import { UpgradeModal } from "@/components/UpgradeModal";
import {
	type ImageLoadingStatus,
	VideoThumbnail,
} from "@/components/VideoThumbnail";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { rejectOnFailure } from "@/lib/effect-react-query";
import {
	CAP_DRAG_TYPE,
	MAX_MOVE_ITEMS,
	type MoveLocation,
	serializeCapDrag,
} from "@/lib/move-items";
import { ThumbnailRequest } from "@/lib/Requests/ThumbnailRequest";
import { startBrowserDownload } from "@/lib/start-browser-download";
import {
	copyPlainVideoLink,
	copyRichVideoLink,
	videoPreviewImageUrl,
} from "@/lib/video-share-clipboard";
import { videoShareUrl } from "@/lib/video-share-url";
import { usePublicEnv } from "@/utils/public-env";
import { MoveItemsDialog } from "../MoveItemsDialog";
import { PasswordDialog } from "../PasswordDialog";
import { SettingsDialog } from "../SettingsDialog";
import { SharingDialog } from "../SharingDialog";
import { CapCardAnalytics, capAnalyticsHref } from "./CapCardAnalytics";
import { CapCardButton } from "./CapCardButton";
import { CapCardContent } from "./CapCardContent";

const CustomThumbnailDialog = dynamic(
	() => import("@/components/custom-thumbnail/CustomThumbnailDialog"),
	{ ssr: false },
);
const MoveCapToOrganizationDialog = dynamic(
	() =>
		import("@/components/move-cap-to-organization/MoveCapToOrganizationDialog"),
	{ ssr: false },
);

const { circumference } = getProgressCircleConfig();

function getProgressStatusText(
	status: "uploading" | "processing" | "generating_thumbnail",
) {
	switch (status) {
		case "processing":
			return "Processing";
		case "generating_thumbnail":
			return "Finishing up";
		default:
			return "Uploading";
	}
}

const altKeyLabel = () =>
	typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform)
		? "⌥"
		: "Alt+";

export interface CapCardProps extends PropsWithChildren {
	cap: {
		id: Video.VideoId;
		ownerId: string;
		name: string;
		createdAt: Date;
		public?: boolean;
		totalComments: number;
		totalReactions: number;
		sharedOrganizations?: {
			id: string;
			name: string;
			iconUrl?: ImageUpload.ImageUrl | null;
		}[];
		sharedSpaces?: {
			id: string;
			name: string;
			iconUrl?: ImageUpload.ImageUrl | null;
			organizationId: string;
			isOrg?: boolean;
			settings?: Partial<Record<ViewerSettingKey, boolean>> | null;
			hasPassword?: boolean;
		}[];
		ownerName: string | null;
		metadata?: VideoMetadata;
		source?: typeof videosSchema.$inferSelect.source;
		isScreenshot?: boolean;
		hasPassword?: boolean;
		hasInheritedPassword?: boolean;
		inheritedPasswordSources?: SpaceRuleSource[];
		inheritedSpaceSettings?: Partial<
			Record<ViewerSettingKey, SpaceRuleSource[]>
		>;
		hasActiveUpload: boolean | undefined;
		duration?: number;
		settings?: {
			disableComments?: boolean;
			disableSummary?: boolean;
			disableCaptions?: boolean;
			disableChapters?: boolean;
			disableReactions?: boolean;
			disableTranscript?: boolean;
			linkAccess?: "anyone";
		} | null;
	};
	analytics: number;
	isLoadingAnalytics: boolean;
	onDelete?: () => void;
	userId?: string;
	sharedCapCard?: boolean;
	isSelected?: boolean;
	onSelectToggle?: (options?: { shiftKey?: boolean }) => void;
	selectedIds?: Video.VideoId[];
	hideSharedStatus?: boolean;
	anyCapSelected?: boolean;
	isDeleting?: boolean;
	onDragStart?: () => void;
	onDragEnd?: () => void;
	canMove?: boolean;
	moveLocation?: MoveLocation;
	moveRootLabel?: string;
	currentFolderId?: Folder.FolderId | null;
	href?: string;
	isArchived?: boolean;
	onArchiveToggle?: () => void;
	reorder?: CapCardReorderActions;
}

export type CapCardReorderActions = {
	onMoveToStart?: () => void;
	onMoveEarlier?: () => void;
	onMoveLater?: () => void;
};

export const CapCard = ({
	cap,
	analytics,
	children,
	onDelete,
	userId,
	isLoadingAnalytics,
	sharedCapCard = false,
	hideSharedStatus = false,
	isSelected = false,
	onSelectToggle,
	selectedIds,
	anyCapSelected = false,
	isDeleting = false,
	canMove = false,
	moveLocation,
	moveRootLabel,
	currentFolderId = null,
	href,
	isArchived = false,
	onArchiveToggle,
	reorder,
}: CapCardProps) => {
	const { activeOrganization, organizationData } = useDashboardContext();

	const [isSharingDialogOpen, setIsSharingDialogOpen] = useState(false);
	const [isPasswordDialogOpen, setIsPasswordDialogOpen] = useState(false);
	const [isDropdownOpen, setIsDropdownOpen] = useState(false);
	const [passwordProtected, setPasswordProtected] = useState(
		cap.hasPassword || false,
	);
	const effectivePasswordProtected =
		passwordProtected || Boolean(cap.hasInheritedPassword);
	const { webUrl } = usePublicEnv();

	const [copyPressed, setCopyPressed] = useState(false);
	const [isDragging, setIsDragging] = useState(false);
	const [isSettingsDialogOpen, setIsSettingsDialogOpen] = useState(false);
	const [isMoveDialogOpen, setIsMoveDialogOpen] = useState(false);
	const [thumbnailDialogMounted, setThumbnailDialogMounted] = useState(false);
	const [isThumbnailDialogOpen, setIsThumbnailDialogOpen] = useState(false);
	const [moveOrganizationDialogMounted, setMoveOrganizationDialogMounted] =
		useState(false);
	const [moveOrganizationDialogOpen, setMoveOrganizationDialogOpen] =
		useState(false);
	const { user, setUpgradeModalOpen } = useDashboardContext();
	const [editUpgradeModalOpen, setEditUpgradeModalOpen] = useState(false);

	const [confirmOpen, setConfirmOpen] = useState(false);

	const router = useRouter();
	const rpc = useRpcClient();

	const downloadMutation = useEffectMutation({
		mutationFn: () =>
			Effect.gen(function* () {
				const result = yield* rpc.VideoGetDownloadInfo(cap.id);
				if (Option.isSome(result)) {
					startBrowserDownload(result.value.downloadUrl);
				} else {
					throw new Error("Failed to get download URL");
				}
			}),
	});

	const deleteMutation = useMutation({
		mutationFn: async () => {
			await onDelete?.();
		},
		onError: (error) => {
			console.error("Error deleting cap:", error);
		},
		onSuccess: () => {
			router.refresh();
		},
		onSettled: () => {
			setConfirmOpen(false);
		},
	});

	const duplicateMutation = useEffectMutation({
		mutationFn: () => rpc.VideoDuplicate(cap.id),
		onSuccess: () => {
			router.refresh();
		},
	});

	const handleSharingUpdated = () => {
		router.refresh();
	};

	const handlePasswordUpdated = (protectedStatus: boolean) => {
		setPasswordProtected(protectedStatus);
		router.refresh();
	};

	const isOwner = userId === cap.ownerId;
	const canMoveToOrganization =
		isOwner && !sharedCapCard && (organizationData?.length ?? 0) > 1;
	const customThumbnail = getCustomThumbnailMetadata(cap.metadata);
	const moveEnabled = Boolean(canMove && moveLocation && moveRootLabel);
	// A drag carries at most MAX_MOVE_ITEMS ids; larger selections ("Select
	// all") go through the Move button, which sends them in batches.
	const dragEnabled =
		moveEnabled &&
		(!anyCapSelected || isSelected) &&
		(!isSelected || (selectedIds?.length ?? 0) <= MAX_MOVE_ITEMS);

	const queryClient = useQueryClient();
	const uploadProgress = useUploadProgress(
		cap.id,
		cap.hasActiveUpload || false,
	);
	const hasRawFallback =
		uploadProgress?.status === "error" && uploadProgress.hasRawFallback;
	const hasVisibleUploadProgress =
		uploadProgress !== null &&
		uploadProgress.status !== "fetching" &&
		!hasRawFallback;
	const [imageStatus, setImageStatus] = useState<ImageLoadingStatus>("loading");
	const prevUploadProgressRef = useRef(uploadProgress);

	useEffect(() => {
		const prev = prevUploadProgressRef.current;
		const wasActive =
			prev !== null &&
			prev.status !== "fetching" &&
			prev.status !== "failed" &&
			prev.status !== "error";
		const isNowComplete = uploadProgress === null;

		if (wasActive && isNowComplete) {
			queryClient.invalidateQueries({
				queryKey: ThumbnailRequest.queryKey(cap.id),
			});
			setImageStatus("loading");
		}

		prevUploadProgressRef.current = uploadProgress;
	}, [uploadProgress, queryClient, cap.id]);

	const handleDragStart = (e: React.DragEvent<HTMLElement>) => {
		if (!dragEnabled) return;

		const draggedIds = isSelected ? (selectedIds ?? []) : [];
		e.dataTransfer.setData(CAP_DRAG_TYPE, serializeCapDrag(cap, draggedIds));
		e.dataTransfer.effectAllowed = "move";

		try {
			const dragPreview = document.createElement("div");
			dragPreview.textContent =
				draggedIds.length > 1 ? `${draggedIds.length} Caps` : cap.name;
			dragPreview.className =
				"px-2 py-1.5 text-sm font-medium rounded-lg shadow-md text-gray-1 bg-gray-12";
			dragPreview.style.position = "absolute";
			dragPreview.style.top = "-9999px";
			dragPreview.style.left = "-9999px";
			document.body.appendChild(dragPreview);
			e.dataTransfer.setDragImage(dragPreview, 10, 10);
			setTimeout(() => dragPreview.remove(), 100);
		} catch (error) {
			console.error("Error setting drag image:", error);
		}

		setIsDragging(true);
	};

	const handleDragEnd = () => {
		setIsDragging(false);
	};

	const handleCopy = async (text: string, plain = false) => {
		try {
			if (plain) {
				await copyPlainVideoLink(text);
			} else {
				await copyRichVideoLink({
					url: text,
					title: cap.name || "Cap Recording",
					previewImageUrl: videoPreviewImageUrl(webUrl, cap.id),
				});
			}
		} catch (error) {
			console.error("Failed to copy link:", error);
			toast.error("Couldn't copy the link. Please try again.");
			return;
		}
		toast.success("Link copied to clipboard");
		if (plain) return;
		setCopyPressed(true);
		setTimeout(() => {
			setCopyPressed(false);
		}, 2000);
	};

	const handleDownload = async () => {
		if (downloadMutation.isPending) return;

		toast.promise(downloadMutation.mutateAsync().then(rejectOnFailure), {
			loading: "Preparing download...",
			success: "Download started successfully",
			error: (error) => {
				if (error instanceof Error) {
					return error.message;
				}
				return "Failed to download video - please try again.";
			},
		});
	};

	const handleSelectClick = (e: React.MouseEvent) => {
		e.preventDefault();
		e.stopPropagation();
		if (onSelectToggle) {
			onSelectToggle({ shiftKey: e.shiftKey });
		}
	};

	const copyLinkHandler = (plain = false) => {
		void handleCopy(
			videoShareUrl(webUrl, cap.id, activeOrganization?.organization),
			plain,
		);
	};
	const canEditVideo =
		isOwner &&
		!sharedCapCard &&
		cap.isScreenshot !== true &&
		!cap.hasActiveUpload &&
		(cap.source?.type === "desktopMP4" || cap.source?.type === "webMP4") &&
		Boolean(cap.duration && cap.duration > 0);
	const handleEditVideo = () => {
		if (!canEditVideo) return;
		if (!user.isPro) {
			setEditUpgradeModalOpen(true);
			return;
		}
		router.push(`/s/${cap.id}/edit`);
	};

	return (
		<>
			<UpgradeModal
				open={editUpgradeModalOpen}
				onOpenChange={setEditUpgradeModalOpen}
			/>
			<SharingDialog
				isOpen={isSharingDialogOpen}
				onClose={() => setIsSharingDialogOpen(false)}
				capId={cap.id}
				capName={cap.name}
				sharedSpaces={cap.sharedSpaces || []}
				onSharingUpdated={handleSharingUpdated}
				isPublic={cap.public}
				linkOpenToAnyone={cap.settings?.linkAccess === "anyone"}
				hasPassword={passwordProtected}
				inheritedPasswordSources={cap.inheritedPasswordSources}
				onPasswordUpdated={handlePasswordUpdated}
			/>
			<SettingsDialog
				isOpen={isSettingsDialogOpen}
				settingsData={cap.settings ?? undefined}
				inheritedSpaceSettings={cap.inheritedSpaceSettings}
				capId={cap.id}
				onClose={() => setIsSettingsDialogOpen(false)}
				onSaved={() => router.refresh()}
			/>
			<PasswordDialog
				isOpen={isPasswordDialogOpen}
				onClose={() => setIsPasswordDialogOpen(false)}
				videoId={cap.id}
				hasPassword={passwordProtected}
				onPasswordUpdated={handlePasswordUpdated}
			/>
			{moveEnabled && moveLocation && moveRootLabel && (
				<MoveItemsDialog
					open={isMoveDialogOpen}
					onOpenChange={setIsMoveDialogOpen}
					location={moveLocation}
					rootLabel={moveRootLabel}
					item={{
						type: "videos",
						videoIds: [cap.id],
						currentFolderId,
					}}
				/>
			)}
			<fieldset
				aria-label={cap.name}
				draggable={dragEnabled}
				onDragStart={handleDragStart}
				onDragEnd={handleDragEnd}
				className={clsx(
					"flex relative overflow-hidden flex-col w-full h-full rounded-xl cursor-default bg-gray-1 border border-gray-3 group z-10 shadow-[0_1px_2px_rgba(0,0,0,0.03)] transition-[border-color,box-shadow] duration-200",
					isSelected
						? "!border-blue-9 ring-1 ring-blue-9"
						: anyCapSelected
							? "hover:border-blue-9"
							: "hover:border-gray-5 hover:shadow-[0_6px_20px_-8px_rgba(0,0,0,0.12)]",
					isDragging && "opacity-50",
					dragEnabled && "cursor-grab active:cursor-grabbing",
				)}
			>
				{anyCapSelected && !sharedCapCard && (
					<button
						type="button"
						tabIndex={-1}
						aria-hidden="true"
						className="absolute inset-0 z-10"
						onClick={handleSelectClick}
					/>
				)}

				<div
					className={clsx(
						"flex absolute duration-200",
						anyCapSelected
							? "opacity-0 pointer-events-none"
							: isDropdownOpen
								? "opacity-100"
								: "opacity-0 group-hover:opacity-100",
						"top-2.5 right-2.5 flex-row gap-1.5 z-[51]",
					)}
				>
					<CapCardButton
						tooltipContent="Copy link"
						onClick={(e) => {
							e.stopPropagation();
							copyLinkHandler();
						}}
						className="delay-0"
						icon={
							!copyPressed ? (
								<FontAwesomeIcon
									className="text-gray-12 size-4"
									icon={faLink}
								/>
							) : (
								<svg
									xmlns="http://www.w3.org/2000/svg"
									width="24"
									height="24"
									viewBox="0 0 24 24"
									fill="none"
									stroke="currentColor"
									strokeWidth="2"
									strokeLinecap="round"
									strokeLinejoin="round"
									aria-hidden="true"
									className="text-gray-12 size-5 svgpathanimation"
								>
									<path d="M20 6 9 17l-5-5" />
								</svg>
							)
						}
					/>
					{isOwner && (
						<CapCardButton
							tooltipContent="Share"
							onClick={(e) => {
								e.stopPropagation();
								setIsSharingDialogOpen(true);
							}}
							className="delay-0"
							icon={<FontAwesomeIcon icon={faShare} />}
						/>
					)}

					<DropdownMenu modal={false} onOpenChange={setIsDropdownOpen}>
						<DropdownMenuTrigger asChild suppressHydrationWarning>
							<div>
								<CapCardButton
									tooltipContent="More options"
									className="delay-75"
									icon={<FontAwesomeIcon icon={faEllipsis} />}
								/>
							</div>
						</DropdownMenuTrigger>
						<DropdownMenuContent
							align="end"
							sideOffset={5}
							suppressHydrationWarning
						>
							{isOwner && (
								<>
									<DropdownMenuItem
										onClick={(e) => {
											e.stopPropagation();
											setIsSettingsDialogOpen(true);
										}}
										className="flex gap-2 items-center rounded-lg"
									>
										<FontAwesomeIcon className="size-3" icon={faGear} />
										<p className="text-sm text-gray-12">Settings</p>
									</DropdownMenuItem>
									<DropdownMenuItem
										onClick={(e) => {
											e.stopPropagation();
											router.push(capAnalyticsHref(cap.id));
										}}
										className="flex gap-2 items-center rounded-lg"
									>
										<FontAwesomeIcon className="size-3" icon={faChartSimple} />
										<p className="text-sm text-gray-12">View analytics</p>
									</DropdownMenuItem>
								</>
							)}
							<DropdownMenuItem
								onClick={(e) => {
									e.stopPropagation();
									handleDownload();
								}}
								className="flex gap-2 items-center rounded-lg"
							>
								<FontAwesomeIcon icon={faDownload} />
								<p className="text-sm text-gray-12">Download</p>
							</DropdownMenuItem>
							<DropdownMenuItem
								onClick={(e) => {
									e.stopPropagation();
									copyLinkHandler();
								}}
								className="flex gap-2 items-center rounded-lg"
							>
								<FontAwesomeIcon className="size-3" icon={faLink} />
								<p className="text-sm text-gray-12">Copy link</p>
							</DropdownMenuItem>
							<DropdownMenuItem
								onClick={(e) => {
									e.stopPropagation();
									copyLinkHandler(true);
								}}
								className="flex gap-2 items-center rounded-lg"
							>
								<FontAwesomeIcon className="size-3" icon={faLink} />
								<p className="text-sm text-gray-12">Copy plain link</p>
							</DropdownMenuItem>
							{moveEnabled && (
								<DropdownMenuItem
									onClick={(event) => {
										event.stopPropagation();
										setIsMoveDialogOpen(true);
									}}
									className="flex gap-2 items-center rounded-lg"
								>
									<FolderInput className="size-3" />
									<p className="text-sm text-gray-12">Move</p>
								</DropdownMenuItem>
							)}
							{canMoveToOrganization && (
								<DropdownMenuItem
									onClick={(event) => {
										event.stopPropagation();
										setMoveOrganizationDialogMounted(true);
										setMoveOrganizationDialogOpen(true);
									}}
									className="flex gap-2 items-center rounded-lg"
								>
									<Building2 className="size-3" />
									<p className="text-sm text-gray-12">Move to organization</p>
								</DropdownMenuItem>
							)}
							{reorder?.onMoveToStart && (
								<DropdownMenuItem
									onClick={(event) => {
										event.stopPropagation();
										reorder.onMoveToStart?.();
									}}
									className="flex gap-2 items-center rounded-lg"
								>
									<FontAwesomeIcon className="size-3" icon={faBackwardStep} />
									<p className="text-sm text-gray-12">Move to start</p>
								</DropdownMenuItem>
							)}
							{reorder?.onMoveEarlier && (
								<DropdownMenuItem
									onClick={(event) => {
										event.stopPropagation();
										reorder.onMoveEarlier?.();
									}}
									className="flex gap-2 items-center rounded-lg"
								>
									<FontAwesomeIcon className="size-3" icon={faArrowLeft} />
									<p className="flex-1 text-sm text-gray-12">Move earlier</p>
									<kbd className="font-sans text-xs text-gray-9">
										{altKeyLabel()}←
									</kbd>
								</DropdownMenuItem>
							)}
							{reorder?.onMoveLater && (
								<DropdownMenuItem
									onClick={(event) => {
										event.stopPropagation();
										reorder.onMoveLater?.();
									}}
									className="flex gap-2 items-center rounded-lg"
								>
									<FontAwesomeIcon className="size-3" icon={faArrowRight} />
									<p className="flex-1 text-sm text-gray-12">Move later</p>
									<kbd className="font-sans text-xs text-gray-9">
										{altKeyLabel()}→
									</kbd>
								</DropdownMenuItem>
							)}
							{isOwner && (
								<>
									<DropdownMenuItem
										onClick={() => {
											toast.promise(
												duplicateMutation.mutateAsync().then(rejectOnFailure),
												{
													loading: "Duplicating cap...",
													success: "Cap duplicated successfully",
													error: "Failed to duplicate cap",
												},
											);
										}}
										disabled={
											duplicateMutation.isPending || cap.hasActiveUpload
										}
										className="flex gap-2 items-center rounded-lg"
									>
										<FontAwesomeIcon className="size-3" icon={faCopy} />
										<p className="text-sm text-gray-12">Duplicate</p>
									</DropdownMenuItem>
									{canEditVideo && (
										<DropdownMenuItem
											onClick={(e) => {
												e.stopPropagation();
												handleEditVideo();
											}}
											className="flex gap-2 items-center rounded-lg"
										>
											<FontAwesomeIcon className="size-3" icon={faScissors} />
											<p className="text-sm text-gray-12">Edit video</p>
										</DropdownMenuItem>
									)}
									{cap.isScreenshot !== true && (
										<DropdownMenuItem
											onClick={(e) => {
												e.stopPropagation();
												setThumbnailDialogMounted(true);
												setIsThumbnailDialogOpen(true);
											}}
											className="flex gap-2 items-center rounded-lg"
										>
											<FontAwesomeIcon className="size-3" icon={faImage} />
											<p className="text-sm text-gray-12">Thumbnail</p>
										</DropdownMenuItem>
									)}
									<DropdownMenuItem
										onClick={() => {
											if (!user.isPro) setUpgradeModalOpen(true);
											else setIsPasswordDialogOpen(true);
										}}
										className="flex gap-2 items-center rounded-lg"
									>
										<FontAwesomeIcon
											className="size-3"
											icon={effectivePasswordProtected ? faLock : faUnlock}
										/>
										<p className="text-sm text-gray-12">
											{passwordProtected ? "Edit password" : "Add password"}
										</p>
									</DropdownMenuItem>
									{onArchiveToggle && (
										<DropdownMenuItem
											onClick={(e) => {
												e.stopPropagation();
												onArchiveToggle();
											}}
											className="flex gap-2 items-center rounded-lg"
										>
											<FontAwesomeIcon
												className="size-3"
												icon={isArchived ? faBoxOpen : faBoxArchive}
											/>
											<p className="text-sm text-gray-12">
												{isArchived ? "Unarchive" : "Archive"}
											</p>
										</DropdownMenuItem>
									)}
									{onDelete && (
										<DropdownMenuItem
											onClick={(e) => {
												e.stopPropagation();
												setConfirmOpen(true);
											}}
											className="flex gap-2 items-center rounded-lg"
										>
											<FontAwesomeIcon className="size-3" icon={faTrash} />
											<p className="text-sm text-gray-12">Delete Cap</p>
										</DropdownMenuItem>
									)}
								</>
							)}
						</DropdownMenuContent>
					</DropdownMenu>

					{thumbnailDialogMounted && (
						<CustomThumbnailDialog
							open={isThumbnailDialogOpen}
							onOpenChange={setIsThumbnailDialogOpen}
							videoId={cap.id}
							hasCustomThumbnail={customThumbnail !== null}
							canPickFrame={
								!cap.hasActiveUpload &&
								(cap.source?.type === "desktopMP4" ||
									cap.source?.type === "webMP4")
							}
							initialFrameTime={customThumbnail?.time ?? null}
						/>
					)}
					{moveOrganizationDialogMounted && (
						<MoveCapToOrganizationDialog
							open={moveOrganizationDialogOpen}
							onOpenChange={setMoveOrganizationDialogOpen}
							videoId={cap.id}
							hasInheritedPassword={Boolean(cap.hasInheritedPassword)}
							onMoved={() => router.refresh()}
						/>
					)}
					<ConfirmationDialog
						open={confirmOpen}
						icon={<FontAwesomeIcon icon={faVideo} />}
						title="Delete Cap"
						description={`Are you sure you want to delete the cap "${cap.name}"? This action cannot be undone.`}
						confirmLabel={deleteMutation.isPending ? "Deleting..." : "Delete"}
						cancelLabel="Cancel"
						loading={deleteMutation.isPending}
						onConfirm={() => deleteMutation.mutate()}
						onCancel={() => setConfirmOpen(false)}
					/>
				</div>

				{!sharedCapCard && onSelectToggle && (
					<button
						type="button"
						aria-pressed={isSelected}
						aria-label={`Select ${cap.name}`}
						title="Shift-click to select a range"
						className={clsx(
							"absolute top-2.5 left-2.5 z-[49] duration-200 rounded-md focus-visible:opacity-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-9",
							isSelected || anyCapSelected || isDropdownOpen
								? "opacity-100"
								: "group-hover:opacity-100 opacity-0",
						)}
						onClick={(e) => {
							e.stopPropagation();
							handleSelectClick(e);
						}}
					>
						<div
							className={clsx(
								"flex justify-center items-center w-[22px] h-[22px] rounded-md border shadow-sm transition-[background-color,border-color,transform] duration-150 cursor-pointer active:scale-90",
								isSelected
									? "bg-blue-9 border-blue-9"
									: "border-gray-5 bg-gray-1 hover:border-gray-7",
							)}
						>
							<FontAwesomeIcon
								icon={faCheck}
								className={clsx(
									"text-white size-3 transition-[opacity,transform] duration-150 ease-out",
									isSelected ? "opacity-100 scale-100" : "opacity-0 scale-50",
								)}
							/>
						</div>
					</button>
				)}

				<div className="overflow-hidden relative w-full aspect-video">
					<Link
						className={clsx(
							"relative block w-full h-full",
							// "block group",
							anyCapSelected && "cursor-pointer pointer-events-none",
						)}
						onClick={(e) => {
							if (isDeleting) e.preventDefault();
						}}
						href={href ?? `/s/${cap.id}`}
					>
						{hasVisibleUploadProgress && (
							<>
								<div className="absolute inset-0 z-20 transition-all duration-300 bg-black/60" />
								<div className="flex absolute bottom-3 left-3 gap-2 items-center z-30">
									{uploadProgress.status === "failed" ||
									uploadProgress.status === "error" ? (
										<span className="text-sm font-semibold text-red-400">
											{uploadProgress.status === "error"
												? "Processing failed"
												: "Upload failed"}
										</span>
									) : (
										<>
											<span className="text-sm font-semibold text-white">
												{getProgressStatusText(
													uploadProgress.status === "processing"
														? "processing"
														: uploadProgress.status === "generating_thumbnail"
															? "generating_thumbnail"
															: "uploading",
												)}
												{uploadProgress.status === "uploading" &&
													uploadProgress.progress > 0 &&
													` ${Math.round(uploadProgress.progress)}%`}
											</span>
											{(uploadProgress.status === "processing" ||
												uploadProgress.status === "generating_thumbnail") &&
											uploadProgress.progress === 0 ? (
												<svg
													className="w-4 h-4 animate-spin"
													viewBox="0 0 20 20"
													aria-hidden="true"
												>
													<circle
														cx="10"
														cy="10"
														r="8"
														stroke="currentColor"
														strokeWidth="3"
														fill="none"
														className="text-white/30"
													/>
													<circle
														cx="10"
														cy="10"
														r="8"
														stroke="currentColor"
														strokeWidth="3"
														fill="none"
														strokeLinecap="round"
														className="text-white"
														strokeDasharray="12.5 37.5"
													/>
												</svg>
											) : (
												<svg
													className="w-4 h-4 transform -rotate-90"
													viewBox="0 0 20 20"
													aria-hidden="true"
												>
													<circle
														cx="10"
														cy="10"
														r="8"
														stroke="currentColor"
														strokeWidth="3"
														fill="none"
														className="text-white/30"
													/>
													<circle
														cx="10"
														cy="10"
														r="8"
														stroke="currentColor"
														strokeWidth="3"
														fill="none"
														strokeLinecap="round"
														className="text-white transition-all duration-200 ease-out"
														style={{
															strokeDasharray: `${circumference} ${circumference}`,
															strokeDashoffset: `${calculateStrokeDashoffset(
																uploadProgress.progress,
																circumference,
															)}`,
														}}
													/>
												</svg>
											)}
										</>
									)}
								</div>
							</>
						)}

						<VideoThumbnail
							videoDuration={
								hasVisibleUploadProgress || cap.isScreenshot
									? undefined
									: cap.duration
							}
							imageClass={clsx(
								anyCapSelected && !isSelected && "opacity-60",
								"transition-[opacity,transform] duration-300 ease-out group-hover:scale-[1.015]",
							)}
							containerClass="absolute inset-0"
							videoId={cap.id}
							alt={`${cap.name} Thumbnail`}
							imageStatus={imageStatus}
							setImageStatus={setImageStatus}
							showPreview={cap.isScreenshot !== true}
							hasActiveUpload={
								uploadProgress !== null &&
								uploadProgress.status !== "fetching" &&
								uploadProgress.status !== "failed" &&
								uploadProgress.status !== "error"
							}
						/>
						<div
							aria-hidden
							className={clsx(
								"absolute inset-x-0 top-0 z-[11] h-16 bg-gradient-to-b to-transparent transition-opacity duration-200 pointer-events-none from-black/30",
								isDropdownOpen && !anyCapSelected ? "opacity-100" : "opacity-0",
								!anyCapSelected && "group-hover:opacity-100",
							)}
						/>
						{cap.isScreenshot === true && !hasVisibleUploadProgress && (
							<span
								title="Screenshot"
								className="absolute bottom-3 left-3 z-30 flex size-6 items-center justify-center rounded-full bg-black/60 text-white backdrop-blur-sm"
							>
								<FontAwesomeIcon icon={faImage} className="size-3" />
								<span className="sr-only">Screenshot</span>
							</span>
						)}
						{effectivePasswordProtected && (
							<div
								className="flex absolute right-2.5 bottom-2.5 z-10 justify-center items-center text-white rounded-full backdrop-blur-sm size-6 bg-black/60"
								title={
									cap.hasInheritedPassword
										? "Password required by space"
										: "Password protected"
								}
							>
								<FontAwesomeIcon icon={faLock} className="size-3" />
							</div>
						)}
					</Link>
				</div>
				<div
					className={clsx(
						"flex flex-col flex-grow gap-3 px-3.5 pt-3 pb-3.5 w-full",
						!sharedCapCard ? "cursor-pointer" : "cursor-default",
					)}
				>
					<CapCardContent
						cap={cap}
						userId={userId}
						sharedCapCard={sharedCapCard}
						hideSharedStatus={hideSharedStatus}
						isOwner={isOwner}
						setIsSharingDialogOpen={setIsSharingDialogOpen}
					/>
					{children}
					<CapCardAnalytics
						capId={cap.id}
						displayCount={analytics}
						isLoadingAnalytics={isLoadingAnalytics}
						totalComments={cap.totalComments}
						totalReactions={cap.totalReactions}
					/>
				</div>
			</fieldset>
		</>
	);
};
