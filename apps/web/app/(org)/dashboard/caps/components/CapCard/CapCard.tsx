"use client";

import type { videos as videosSchema } from "@cap/database/schema";
import type { VideoMetadata } from "@cap/database/types";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuShortcut,
	DropdownMenuTrigger,
} from "@cap/ui";
import { calculateStrokeDashoffset, getProgressCircleConfig } from "@cap/utils";
import type { SpaceRuleSource, ViewerSettingKey } from "@cap/web-backend";
import { getCustomThumbnailMetadata } from "@cap/web-backend/src/Storage/custom-thumbnail";
import type { Folder, ImageUpload, Video } from "@cap/web-domain";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { Effect, Option } from "effect";
import { useExpiryNow } from "hooks/use-expiry-now";
import {
	Archive,
	ArchiveRestore,
	ArrowLeft,
	ArrowRight,
	ChartColumn,
	Check,
	ChevronFirst,
	Clock,
	Copy,
	Download,
	Ellipsis,
	FolderInput,
	ImageIcon,
	LinkIcon,
	Lock,
	LockOpen,
	Scissors,
	Settings,
	Share,
	SquareCheck,
	Trash2,
} from "lucide-react";
import dynamic from "next/dynamic";
import Link from "next/link";
import { useRouter } from "next/navigation";
import {
	Fragment,
	type PropsWithChildren,
	type ReactNode,
	useEffect,
	useId,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { DeleteCapsDialog } from "@/app/(org)/dashboard/_components/DeleteCapsDialog";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { useUploadProgress } from "@/app/s/[videoId]/_components/ProgressCircle";
import {
	canRetryFailedProcessing,
	getUploadFailureMessage,
} from "@/app/s/[videoId]/_components/upload-progress";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { useLiquidGlass } from "@/components/app-ui/use-liquid-glass";
import { UpgradeModal } from "@/components/UpgradeModal";
import {
	formatDuration,
	type ImageLoadingStatus,
	VideoThumbnail,
} from "@/components/VideoThumbnail";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { rejectOnFailure } from "@/lib/effect-react-query";
import {
	formatExpiryBadge,
	formatExpiryCountdown,
	formatExpiryTooltip,
	isExpiryUrgent,
	type LinkExpiryAction,
	normalizeExpiryDate,
} from "@/lib/link-expiry";
import {
	CAP_DRAG_TYPE,
	MAX_MOVE_ITEMS,
	type MoveLocation,
	serializeCapDrag,
} from "@/lib/move-items";
import { ThumbnailRequest } from "@/lib/Requests/ThumbnailRequest";
import { startBrowserDownload } from "@/lib/start-browser-download";
import {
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
		archivedAt?: Date | null;
		linkExpiresAt?: Date | null;
		linkExpiryAction?: Video.LinkExpiryAction | null;
		linkExpiredAt?: Date | null;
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
	onDelete?: (() => Promise<unknown>) | (() => void);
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
	const { activeOrganization } = useDashboardContext();

	const [isSharingDialogOpen, setIsSharingDialogOpen] = useState(false);
	const [focusSharingExpiry, setFocusSharingExpiry] = useState(false);
	const [linkExpiresAt, setLinkExpiresAt] = useState<Date | null>(() =>
		normalizeExpiryDate(cap.linkExpiresAt),
	);
	const [linkExpiryAction, setLinkExpiryAction] =
		useState<LinkExpiryAction | null>(cap.linkExpiryAction ?? null);
	const openSharingDialog = (focusExpiry = false) => {
		setFocusSharingExpiry(focusExpiry);
		setIsSharingDialogOpen(true);
	};
	const [isPasswordDialogOpen, setIsPasswordDialogOpen] = useState(false);
	const [showLens, setShowLens] = useState(false);
	const lensTimer = useRef<ReturnType<typeof setTimeout> | undefined>(
		undefined,
	);
	const prefetchTimer = useRef<ReturnType<typeof setTimeout> | undefined>(
		undefined,
	);
	useEffect(
		() => () => {
			clearTimeout(lensTimer.current);
			clearTimeout(prefetchTimer.current);
		},
		[],
	);
	const revealLens = () => {
		clearTimeout(lensTimer.current);
		setShowLens(true);
	};
	const hideLens = (card: HTMLElement) => {
		clearTimeout(lensTimer.current);
		lensTimer.current = setTimeout(() => {
			if (
				!card.matches(":hover") &&
				!card.querySelector(".dashboard-card-actions:focus-within")
			)
				setShowLens(false);
		}, 165);
	};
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
	const { user, setUpgradeModalOpen } = useDashboardContext();
	const [editUpgradeModalOpen, setEditUpgradeModalOpen] = useState(false);

	const [confirmOpen, setConfirmOpen] = useState(false);
	const cardId = useId();
	const linkDescriptionId = `${cardId}-meta`;

	const router = useRouter();
	const rpc = useRpcClient();

	const downloadMutation = useEffectMutation({
		mutationFn: () =>
			Effect.gen(function* () {
				const result = yield* rpc.VideoGetDownloadInfo(cap.id);
				if (Option.isSome(result)) {
					startBrowserDownload(result.value.downloadUrl);
				} else {
					throw new Error("Couldn't start the download. Try again.");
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

	useEffect(() => {
		setLinkExpiresAt(normalizeExpiryDate(cap.linkExpiresAt));
		setLinkExpiryAction(cap.linkExpiryAction ?? null);
	}, [cap.linkExpiresAt, cap.linkExpiryAction]);

	const handleLinkExpiryUpdated = (next: {
		linkExpiresAt: Date | null;
		linkExpiryAction: LinkExpiryAction | null;
	}) => {
		setLinkExpiresAt(next.linkExpiresAt);
		setLinkExpiryAction(next.linkExpiryAction);
		router.refresh();
	};

	const expiryNow = useExpiryNow(Boolean(linkExpiresAt && linkExpiryAction));
	const expiryBadge = formatExpiryBadge(
		linkExpiresAt,
		linkExpiryAction,
		expiryNow,
	);
	const expiryTooltip = formatExpiryTooltip(
		linkExpiresAt,
		linkExpiryAction,
		expiryNow,
	);
	const expiryCountdown =
		linkExpiresAt && linkExpiryAction
			? formatExpiryCountdown(linkExpiresAt, expiryNow)
			: null;
	const expiryUrgent = isExpiryUrgent(linkExpiresAt, expiryNow);
	const ExpiryIcon =
		linkExpiryAction === "delete"
			? Trash2
			: linkExpiryAction === "archive"
				? Archive
				: linkExpiryAction === "private"
					? Lock
					: Clock;

	const isOwner = userId === cap.ownerId;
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
	const uploadFailed =
		hasVisibleUploadProgress &&
		(uploadProgress.status === "failed" || uploadProgress.status === "error");
	const failureMessage = uploadFailed
		? getUploadFailureMessage(uploadProgress, isOwner)
		: null;
	const canRetry =
		uploadFailed && canRetryFailedProcessing(uploadProgress, isOwner);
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
				"px-2 py-1.5 text-ui font-medium rounded-lg shadow-app-md text-gray-1 bg-gray-12";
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

	const handleCopy = async (text: string) => {
		try {
			await copyRichVideoLink({
				url: text,
				title: cap.name || "Cap Recording",
				previewImageUrl: videoPreviewImageUrl(webUrl, cap.id),
			});
		} catch (error) {
			console.error("Failed to copy link:", error);
			toast.error("Couldn't copy the link. Please try again.");
			return;
		}
		toast.success("Link copied to clipboard");
		setCopyPressed(true);
		setTimeout(() => {
			setCopyPressed(false);
		}, 2000);
	};

	const handleDownload = async () => {
		if (downloadMutation.isPending) return;

		toast.promise(downloadMutation.mutateAsync().then(rejectOnFailure), {
			loading: "Preparing download",
			success: "Download started",
			error: "Couldn't start the download. Try again.",
		});
	};

	const handleSelectClick = (e: React.MouseEvent) => {
		e.preventDefault();
		e.stopPropagation();
		if (onSelectToggle) {
			onSelectToggle({ shiftKey: e.shiftKey });
		}
	};

	const copyLinkHandler = () => {
		void handleCopy(
			videoShareUrl(webUrl, cap.id, activeOrganization?.organization),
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

	const inSharedLibrary = moveLocation && moveLocation.type !== "personal";
	const menuGroups: { id: string; items: ReactNode[] }[] = [];
	const addGroup = (
		id: string,
		items: (ReactNode | false | null | undefined)[],
	) => {
		const present = items.filter(Boolean) as ReactNode[];
		if (present.length > 0) menuGroups.push({ id, items: present });
	};
	const iconClass = "text-fg-3";

	if (isOwner && onArchiveToggle && isArchived) {
		addGroup("unarchive", [
			<DropdownMenuItem
				key="unarchive"
				onClick={(e) => {
					e.stopPropagation();
					onArchiveToggle();
				}}
			>
				<Icon icon={ArchiveRestore} size={14} className={iconClass} />
				Unarchive
			</DropdownMenuItem>,
		]);
	}
	addGroup("select", [
		!sharedCapCard && onSelectToggle && (
			<DropdownMenuItem
				key="select"
				onClick={(e) => {
					e.stopPropagation();
					onSelectToggle();
				}}
			>
				<Icon icon={SquareCheck} size={14} className={iconClass} />
				Select
			</DropdownMenuItem>
		),
	]);
	addGroup("share", [
		<DropdownMenuItem
			key="copy-link"
			onClick={(e) => {
				e.stopPropagation();
				copyLinkHandler();
			}}
		>
			<Icon icon={LinkIcon} size={14} className={iconClass} />
			Copy link
		</DropdownMenuItem>,
		isOwner && (
			<DropdownMenuItem
				key="manage-sharing"
				onClick={(event) => {
					event.stopPropagation();
					openSharingDialog(false);
				}}
			>
				<Icon icon={Share} size={14} className={iconClass} />
				Manage sharing
			</DropdownMenuItem>
		),
		isOwner && (
			<DropdownMenuItem
				key="auto-expire"
				onClick={(event) => {
					event.stopPropagation();
					openSharingDialog(true);
				}}
			>
				<Icon icon={Clock} size={14} className={iconClass} />
				Auto-expire
				{expiryCountdown && (
					<span
						className={clsx(
							"ml-auto pl-3 tabular-nums text-caption",
							linkExpiryAction === "delete"
								? "text-app-danger-text"
								: "text-fg-3",
						)}
					>
						{expiryCountdown}
					</span>
				)}
			</DropdownMenuItem>
		),
		<DropdownMenuItem
			key="download"
			onClick={(e) => {
				e.stopPropagation();
				handleDownload();
			}}
		>
			<Icon icon={Download} size={14} className={iconClass} />
			Download
		</DropdownMenuItem>,
		isOwner && (
			<DropdownMenuItem
				key="duplicate"
				onClick={() => {
					toast.promise(duplicateMutation.mutateAsync().then(rejectOnFailure), {
						loading: "Duplicating",
						success: (duplicatedId) => ({
							message: "Duplicated",
							action: {
								label: "Open",
								onClick: () => router.push(`/s/${duplicatedId}`),
							},
						}),
						error: "Couldn't duplicate. Try again.",
					});
				}}
				disabled={duplicateMutation.isPending || cap.hasActiveUpload}
			>
				<Icon icon={Copy} size={14} className={iconClass} />
				Duplicate
			</DropdownMenuItem>
		),
	]);
	if (isOwner) {
		addGroup("edit", [
			canEditVideo && (
				<DropdownMenuItem
					key="edit"
					onClick={(e) => {
						e.stopPropagation();
						handleEditVideo();
					}}
				>
					<Icon icon={Scissors} size={14} className={iconClass} />
					Edit video
				</DropdownMenuItem>
			),
			cap.isScreenshot !== true && (
				<DropdownMenuItem
					key="thumbnail"
					onClick={(e) => {
						e.stopPropagation();
						setThumbnailDialogMounted(true);
						setIsThumbnailDialogOpen(true);
					}}
				>
					<Icon icon={ImageIcon} size={14} className={iconClass} />
					Thumbnail
				</DropdownMenuItem>
			),
			<DropdownMenuItem
				key="settings"
				onClick={(e) => {
					e.stopPropagation();
					setIsSettingsDialogOpen(true);
				}}
			>
				<Icon icon={Settings} size={14} className={iconClass} />
				Settings
			</DropdownMenuItem>,
			<DropdownMenuItem
				key="password"
				onClick={() => {
					if (!user.isPro) setUpgradeModalOpen(true);
					else setIsPasswordDialogOpen(true);
				}}
			>
				<Icon
					icon={effectivePasswordProtected ? Lock : LockOpen}
					size={14}
					className={iconClass}
				/>
				{passwordProtected ? "Edit password" : "Add password"}
			</DropdownMenuItem>,
			<DropdownMenuItem
				key="analytics"
				onClick={(e) => {
					e.stopPropagation();
					router.push(capAnalyticsHref(cap.id));
				}}
			>
				<Icon icon={ChartColumn} size={14} className={iconClass} />
				View analytics
			</DropdownMenuItem>,
		]);
	}
	addGroup("organise", [
		moveEnabled && (
			<DropdownMenuItem
				key="move"
				onClick={(event) => {
					event.stopPropagation();
					setIsMoveDialogOpen(true);
				}}
			>
				<Icon icon={FolderInput} size={14} className={iconClass} />
				Move
			</DropdownMenuItem>
		),
		reorder?.onMoveToStart && (
			<DropdownMenuItem
				key="move-start"
				onClick={(event) => {
					event.stopPropagation();
					reorder.onMoveToStart?.();
				}}
			>
				<Icon icon={ChevronFirst} size={14} className={iconClass} />
				Move to start
			</DropdownMenuItem>
		),
		reorder?.onMoveEarlier && (
			<DropdownMenuItem
				key="move-earlier"
				onClick={(event) => {
					event.stopPropagation();
					reorder.onMoveEarlier?.();
				}}
			>
				<Icon icon={ArrowLeft} size={14} className={iconClass} />
				Move earlier
				<DropdownMenuShortcut>{altKeyLabel()}←</DropdownMenuShortcut>
			</DropdownMenuItem>
		),
		reorder?.onMoveLater && (
			<DropdownMenuItem
				key="move-later"
				onClick={(event) => {
					event.stopPropagation();
					reorder.onMoveLater?.();
				}}
			>
				<Icon icon={ArrowRight} size={14} className={iconClass} />
				Move later
				<DropdownMenuShortcut>{altKeyLabel()}→</DropdownMenuShortcut>
			</DropdownMenuItem>
		),
		isOwner && onArchiveToggle && !isArchived && (
			<DropdownMenuItem
				key="archive"
				onClick={(e) => {
					e.stopPropagation();
					onArchiveToggle();
				}}
			>
				<Icon icon={Archive} size={14} className={iconClass} />
				Archive
			</DropdownMenuItem>
		),
	]);
	addGroup("delete", [
		isOwner && onDelete && (
			<DropdownMenuItem
				key="delete"
				variant="danger"
				onClick={(e) => {
					e.stopPropagation();
					setConfirmOpen(true);
				}}
			>
				<Icon icon={Trash2} size={14} />
				{inSharedLibrary ? "Delete everywhere" : "Delete"}
			</DropdownMenuItem>
		),
	]);

	const progressLabel =
		hasVisibleUploadProgress && !uploadFailed
			? `${getProgressStatusText(
					uploadProgress.status === "processing"
						? "processing"
						: uploadProgress.status === "generating_thumbnail"
							? "generating_thumbnail"
							: "uploading",
				)}${
					uploadProgress.status === "uploading" && uploadProgress.progress > 0
						? ` ${Math.round(uploadProgress.progress)}%`
						: ""
				}`
			: null;
	const failureLabel = uploadFailed
		? uploadProgress.status === "error"
			? "Processing failed"
			: "Upload failed"
		: null;
	const failureDetail =
		failureMessage && failureMessage !== "Processing failed."
			? failureMessage
			: null;
	const linkDescription = [
		failureLabel,
		failureDetail,
		progressLabel,
		!hasVisibleUploadProgress &&
			(cap.isScreenshot === true
				? "Screenshot"
				: cap.duration
					? formatDuration(cap.duration)
					: null),
		effectivePasswordProtected && "Password protected",
		isOwner && expiryBadge,
	]
		.filter(Boolean)
		.join(", ");
	const failureAction = !uploadFailed
		? null
		: canRetry
			? "retry"
			: uploadProgress.status === "failed" && isOwner && onDelete
				? "delete"
				: null;

	return (
		<>
			<UpgradeModal
				open={editUpgradeModalOpen}
				onOpenChange={setEditUpgradeModalOpen}
			/>
			<SharingDialog
				isOpen={isSharingDialogOpen}
				onClose={() => {
					setIsSharingDialogOpen(false);
					setFocusSharingExpiry(false);
				}}
				capId={cap.id}
				capName={cap.name}
				sharedSpaces={cap.sharedSpaces || []}
				onSharingUpdated={handleSharingUpdated}
				isPublic={cap.public}
				linkOpenToAnyone={cap.settings?.linkAccess === "anyone"}
				hasPassword={passwordProtected}
				inheritedPasswordSources={cap.inheritedPasswordSources}
				onPasswordUpdated={handlePasswordUpdated}
				linkExpiresAt={linkExpiresAt}
				linkExpiryAction={linkExpiryAction}
				linkExpiredAt={cap.linkExpiredAt}
				onLinkExpiryUpdated={handleLinkExpiryUpdated}
				focusExpiry={focusSharingExpiry}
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
			{thumbnailDialogMounted && (
				<CustomThumbnailDialog
					open={isThumbnailDialogOpen}
					onOpenChange={setIsThumbnailDialogOpen}
					videoId={cap.id}
					hasCustomThumbnail={customThumbnail !== null}
					canPickFrame={
						!cap.hasActiveUpload &&
						(cap.source?.type === "desktopMP4" || cap.source?.type === "webMP4")
					}
					initialFrameTime={customThumbnail?.time ?? null}
				/>
			)}
			<DeleteCapsDialog
				open={confirmOpen}
				count={1}
				loading={deleteMutation.isPending}
				onConfirm={() => deleteMutation.mutate()}
				onCancel={() => setConfirmOpen(false)}
			/>
			<fieldset
				aria-label={cap.name}
				draggable={dragEnabled}
				onDragStart={handleDragStart}
				onPointerEnter={() => clearTimeout(lensTimer.current)}
				onPointerLeave={(event) => hideLens(event.currentTarget)}
				onPointerCancel={() => setShowLens(false)}
				onDragEnd={handleDragEnd}
				className={clsx(
					"dashboard-cap-card flex relative flex-col w-full h-full min-w-0 rounded-xl cursor-default group z-10",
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
					data-thumbnail-hover=""
					onPointerEnter={(event) => {
						if (event.pointerType !== "mouse" || anyCapSelected) return;
						const thumbnail = event.currentTarget;
						clearTimeout(prefetchTimer.current);
						prefetchTimer.current = setTimeout(() => {
							if (thumbnail.querySelector(":scope > a:hover"))
								router.prefetch(href ?? `/s/${cap.id}`);
						}, 150);
					}}
					onPointerLeave={() => clearTimeout(prefetchTimer.current)}
					onPointerCancel={() => clearTimeout(prefetchTimer.current)}
					className={clsx(
						"overflow-hidden relative w-full rounded-xl aspect-video bg-app-sunken transition-[box-shadow] duration-200 ease-app",
						"has-[>a:focus-visible]:ring-2 has-[>a:focus-visible]:ring-app-accent has-[>a:focus-visible]:ring-offset-2 has-[>a:focus-visible]:ring-offset-app-surface",
						isSelected
							? "ring-2 ring-app-accent ring-offset-2 ring-offset-app-surface"
							: anyCapSelected
								? "ring-1 ring-app-line group-hover:ring-2 group-hover:ring-blue-8"
								: "ring-1 ring-app-line group-hover:ring-app-line-strong group-hover:shadow-app-md",
					)}
				>
					<Link
						aria-label={cap.name}
						aria-describedby={linkDescription ? linkDescriptionId : undefined}
						className={clsx(
							"relative block w-full h-full outline-none",
							anyCapSelected && "cursor-pointer pointer-events-none",
						)}
						onClick={(e) => {
							if (isDeleting) e.preventDefault();
						}}
						href={href ?? `/s/${cap.id}`}
						prefetch={false}
						onFocus={() => router.prefetch(href ?? `/s/${cap.id}`)}
					>
						{linkDescription && (
							<span id={linkDescriptionId} className="sr-only">
								{linkDescription}
							</span>
						)}
						{hasVisibleUploadProgress && (
							<>
								<div className="absolute inset-0 z-20 transition-colors duration-300 bg-black/60" />
								{uploadFailed ? (
									<div
										aria-hidden
										className={clsx(
											"flex absolute inset-x-3 z-30 flex-col gap-0.5 min-w-0",
											failureAction ? "bottom-[52px]" : "bottom-3",
										)}
									>
										<span className="font-medium text-white text-ui">
											{failureLabel}
										</span>
										{failureDetail && (
											<span className="text-caption text-white/70 line-clamp-2">
												{failureDetail}
											</span>
										)}
									</div>
								) : (
									<div
										aria-hidden
										className="flex absolute bottom-3 left-3 z-30 gap-2 items-center"
									>
										<span className="font-medium text-white text-ui tabular-nums">
											{progressLabel}
										</span>
										{(uploadProgress.status === "processing" ||
											uploadProgress.status === "generating_thumbnail") &&
										uploadProgress.progress === 0 ? (
											<svg
												className="w-4 h-4 animate-spin motion-reduce:animate-none"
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
													className="text-white transition-all duration-200 ease-out motion-reduce:transition-none"
													style={{
														strokeDasharray: `${circumference} ${circumference}`,
														strokeDashoffset: `${calculateStrokeDashoffset(
															"progress" in uploadProgress
																? uploadProgress.progress
																: 0,
															circumference,
														)}`,
													}}
												/>
											</svg>
										)}
									</div>
								)}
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
								"transition-opacity duration-150 motion-reduce:transition-none",
							)}
							containerClass="absolute inset-0"
							videoId={cap.id}
							alt=""
							imageStatus={imageStatus}
							setImageStatus={setImageStatus}
							showPreview={!anyCapSelected && cap.isScreenshot !== true}
							isScreenshot={cap.isScreenshot === true}
							hasActiveUpload={hasVisibleUploadProgress && !uploadFailed}
							showUploadSpinner={false}
							uploadProgress={
								uploadProgress?.status === "uploading"
									? uploadProgress.progress
									: undefined
							}
						/>
						{cap.isScreenshot === true && !hasVisibleUploadProgress && (
							<span
								aria-hidden
								title="Screenshot"
								className="flex absolute bottom-2.5 left-2.5 z-30 justify-center items-center rounded-md size-5 cap-media-badge"
							>
								<Icon icon={ImageIcon} size={12} />
							</span>
						)}
						{((isOwner && expiryBadge && !hasVisibleUploadProgress) ||
							effectivePasswordProtected) && (
							<div className="flex absolute right-2.5 bottom-2.5 z-20 gap-1.5 items-center">
								{isOwner && expiryBadge && !hasVisibleUploadProgress && (
									<span
										aria-hidden
										title={expiryTooltip ?? expiryBadge}
										className="inline-flex gap-1 items-center px-1.5 h-5 rounded-md text-micro tabular-nums cap-media-badge"
									>
										<Icon
											icon={ExpiryIcon}
											size={12}
											className={clsx(
												"shrink-0",
												linkExpiryAction === "delete"
													? "text-red-400"
													: expiryUrgent
														? "text-amber-300"
														: "text-white/80",
											)}
										/>
										<span>{expiryBadge}</span>
									</span>
								)}
								{effectivePasswordProtected && (
									<div
										aria-hidden
										className="flex justify-center items-center rounded-md size-5 cap-media-badge"
										title={
											cap.hasInheritedPassword
												? "Password required by space"
												: "Password protected"
										}
									>
										<Icon icon={Lock} size={12} />
									</div>
								)}
							</div>
						)}
					</Link>
					{failureAction && (
						<div
							className={clsx(
								"flex absolute bottom-3 left-3 z-30",
								anyCapSelected && "invisible",
							)}
						>
							{failureAction === "retry" ? (
								<AppButton
									asChild
									size="md"
									variant="secondary"
									className="[@media(pointer:coarse)]:h-10"
								>
									<Link href={`/s/${cap.id}`} prefetch={false}>
										Retry
									</Link>
								</AppButton>
							) : (
								<AppButton
									size="md"
									variant="secondary"
									className="[@media(pointer:coarse)]:h-10"
									onClick={(e) => {
										e.stopPropagation();
										setConfirmOpen(true);
									}}
								>
									Delete
								</AppButton>
							)}
						</div>
					)}

					{!sharedCapCard && onSelectToggle && (
						<button
							type="button"
							aria-pressed={isSelected}
							aria-label={`Select ${cap.name}`}
							data-cap-select={cap.id}
							title="Shift-click to select a range"
							className={clsx(
								"group/select flex absolute top-[5px] left-[5px] z-[49] justify-center items-center rounded-lg transition-opacity duration-150 motion-reduce:transition-none size-8 focus-visible:outline-none [&:focus-visible>span]:outline [&:focus-visible>span]:outline-2 [&:focus-visible>span]:outline-offset-2 [&:focus-visible>span]:outline-app-accent [@media(pointer:coarse)]:size-10 [@media(pointer:coarse)]:top-px [@media(pointer:coarse)]:left-px",
								isSelected || anyCapSelected || isDropdownOpen
									? "opacity-100"
									: "opacity-0 group-focus-within:opacity-100 focus-visible:opacity-100 [@media(hover:none)]:pointer-events-none",
							)}
							onClick={(e) => {
								e.stopPropagation();
								handleSelectClick(e);
							}}
						>
							<span
								className={clsx(
									"flex justify-center items-center rounded-md border transition-[background-color,border-color] duration-150 size-[22px]",
									isSelected
										? "bg-app-accent-fill border-app-accent-fill"
										: "bg-[#081629]/60 border-white/60 group-hover/select:border-white/90",
								)}
							>
								<Icon
									icon={Check}
									size={14}
									className={clsx(
										"text-white transition-opacity duration-150",
										isSelected ? "opacity-100" : "opacity-0",
									)}
								/>
							</span>
						</button>
					)}

					<fieldset
						aria-label="Cap actions"
						inert={anyCapSelected || undefined}
						data-open={isDropdownOpen || undefined}
						data-glass-host=""
						onPointerEnter={(event) => {
							if (event.pointerType === "mouse" && !anyCapSelected)
								revealLens();
						}}
						onFocus={(event) => {
							if (event.target.matches(":focus-visible")) revealLens();
						}}
						onBlur={(event) => {
							if (!event.currentTarget.contains(event.relatedTarget)) {
								const card = event.currentTarget.closest<HTMLElement>(
									".dashboard-cap-card",
								);
								if (card) hideLens(card);
							}
						}}
						className={clsx(
							"[@media(prefers-reduced-transparency:reduce)_and_(hover:hover)_and_(pointer:fine)]:!bg-[#1b2029] [@media(prefers-reduced-transparency:reduce)]:!backdrop-filter-none",
							"dashboard-card-actions flex absolute m-0 min-w-0 border-0 top-2 right-2 z-[51] flex-row gap-1.5 transition-[opacity,visibility] duration-150 ease-out motion-reduce:transition-none",
							anyCapSelected
								? "invisible opacity-0 pointer-events-none"
								: isDropdownOpen
									? "opacity-100"
									: "opacity-0 group-focus-within:opacity-100 [@media(hover:none)]:opacity-100",
						)}
					>
						{(showLens || isDropdownOpen) && !anyCapSelected && <ActionLens />}
						<CapCardButton
							tooltipContent={copyPressed ? "Copied" : "Copy link"}
							onClick={(e) => {
								e.stopPropagation();
								copyLinkHandler();
							}}
							className="hit [@media(hover:none)]:hidden"
							icon={<Icon icon={copyPressed ? Check : LinkIcon} size={16} />}
						/>
						{isOwner && (
							<CapCardButton
								tooltipContent="Share"
								onClick={(e) => {
									e.stopPropagation();
									openSharingDialog(false);
								}}
								className="hit [@media(hover:none)]:hidden"
								icon={<Icon icon={Share} size={16} />}
							/>
						)}

						<DropdownMenu modal={false} onOpenChange={setIsDropdownOpen}>
							<DropdownMenuTrigger asChild suppressHydrationWarning>
								<CapCardButton
									tooltipContent="More options"
									className="hit"
									icon={<Icon icon={Ellipsis} size={16} />}
								/>
							</DropdownMenuTrigger>
							<DropdownMenuContent
								align="end"
								sideOffset={5}
								collisionPadding={{ top: 72, bottom: 88, left: 16, right: 16 }}
								className="min-w-48 max-h-[var(--radix-dropdown-menu-content-available-height)] overflow-y-auto custom-scroll"
								suppressHydrationWarning
							>
								{menuGroups.map((group, index) => (
									<Fragment key={group.id}>
										{index > 0 && <DropdownMenuSeparator />}
										{group.items}
									</Fragment>
								))}
							</DropdownMenuContent>
						</DropdownMenu>
					</fieldset>
				</div>

				<div
					className={clsx(
						"flex flex-col flex-grow gap-2 px-0.5 pt-3 pb-1 w-full",
						!sharedCapCard ? "cursor-pointer" : "cursor-default",
					)}
				>
					<CapCardContent
						cap={cap}
						userId={userId}
						sharedCapCard={sharedCapCard}
						hideSharedStatus={hideSharedStatus || uploadFailed}
						isOwner={isOwner}
						setIsSharingDialogOpen={(open) => {
							if (open) openSharingDialog(false);
							else {
								setIsSharingDialogOpen(false);
								setFocusSharingExpiry(false);
							}
						}}
						archivedAt={isArchived ? (cap.archivedAt ?? null) : undefined}
						metaEnd={
							uploadFailed ? undefined : (
								<CapCardAnalytics
									capId={cap.id}
									displayCount={analytics}
									isLoadingAnalytics={isLoadingAnalytics}
									totalComments={cap.totalComments}
									totalReactions={cap.totalReactions}
								/>
							)
						}
					/>
					{children}
				</div>
			</fieldset>
		</>
	);
};

const actionOptics = {
	tintColor: "#081629",
	shadow: 0.43,
	mirror: 0.62,
	bevel: 0.61,
	rim: 1.18,
	reflection: 0.62,
	inner: 0.44,
	bendDepth: 0.82,
	bendCurve: 2.35,
};

function ActionLens() {
	const glass = useLiquidGlass();
	if (!glass || !window.matchMedia("(hover:hover) and (pointer:fine)").matches)
		return null;
	return (
		<glass.GlassLayer
			backdrop="[data-thumbnail-hover]"
			except=".dashboard-card-actions"
			tint={0.69}
			blur={2}
			pull={false}
			optics={actionOptics}
		/>
	);
}
