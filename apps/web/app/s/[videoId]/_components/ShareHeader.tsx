"use client";

import { buildEnv, NODE_ENV } from "@cap/env";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
	Logo,
} from "@cap/ui";
import type { ViewerSettingKey } from "@cap/web-backend";
import { getCustomThumbnailMetadata } from "@cap/web-backend/src/Storage/custom-thumbnail";
import { Video } from "@cap/web-domain";
import { skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { useExpiryNow } from "hooks/use-expiry-now";
import {
	Archive,
	ChartColumn,
	Check,
	Clock,
	Copy,
	Download,
	Ellipsis,
	FolderInput,
	Globe2,
	ImageIcon,
	Lock,
	LockOpen,
	MousePointer2,
	Pencil,
	Scissors,
	Settings,
	Share,
	Trash2,
	Users,
	X,
} from "lucide-react";
import dynamic from "next/dynamic";
import Image from "next/image";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { Suspense, use, useEffect, useId, useRef, useState } from "react";
import { toast } from "sonner";
import {
	hideShareableLinkCapLogo,
	selectShareableLinkBrandingOrganization,
} from "@/actions/organization/shareable-link-icon";
import { editTitle } from "@/actions/videos/edit-title";
import type { VideoStatusResult } from "@/actions/videos/get-status";
import { capAnalyticsHref } from "@/app/(org)/dashboard/caps/components/CapCard/CapCardAnalytics";
import { useDashboardContext } from "@/app/(org)/dashboard/DashboardContext";
import type { Spaces } from "@/app/(org)/dashboard/dashboard-data";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { AppButton, appButtonVariants } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { Tooltip } from "@/components/Tooltip";
import { getClientErrorMessage } from "@/lib/client-error-message";
import {
	formatExpiryBadge,
	formatExpiryCountdown,
	formatExpiryDateTime,
	formatExpiryTooltip,
	isExpiryUrgent,
	type LinkExpiryAction,
	normalizeExpiryDate,
} from "@/lib/link-expiry";
import { formatClock } from "@/lib/player-time";
import type { ShareDashboardDestination } from "@/lib/share-dashboard-destination";
import {
	copyRichVideoLink,
	videoPreviewImageUrl,
} from "@/lib/video-share-clipboard";
import { usePublicEnv } from "@/utils/public-env";
import { navigateWithTransition } from "@/utils/view-transition";
import type { SeenByViewer } from "../seen-by-types";
import type { SharePageBranding, VideoData } from "../types";
import { DashboardBackLink } from "./DashboardBackLink";
import { RelativeTime } from "./RelativeTime";
import { SeenBy } from "./SeenBy";
import { describeShareAudience } from "./share-audience";
import { useVideoDownload } from "./use-video-download";
import { fromNow } from "./utils/from-now";
import { VideoDownloadMenu } from "./VideoDownloadMenu";

/**
 * Off the header's critical path: brand SVGs and the embed snippet are dead
 * weight for the (many) viewers who never open the share sheet. Hovering the
 * button warms the chunk, so the click still feels instant.
 */
const importShareLinkDialog = () => import("./ShareLinkDialog");
const ShareLinkDialog = dynamic(importShareLinkDialog, { ssr: false });

/**
 * Same treatment for the rest of the header's interaction-only surfaces. The
 * owner dialogs and the upgrade modal (which carries the Rive animation
 * runtime) are mounted behind latches; the two RPC-backed pieces additionally
 * keep the Effect runtime chunk out of every plain page view.
 */
const importUpgradeModal = () =>
	import("@/components/UpgradeModal").then((m) => m.UpgradeModal);
const UpgradeModal = dynamic(importUpgradeModal, { ssr: false });
const SharingDialog = dynamic(
	() =>
		import("@/app/(org)/dashboard/caps/components/SharingDialog").then(
			(m) => m.SharingDialog,
		),
	{ ssr: false },
);
const MoveItemsDialog = dynamic(
	() =>
		import("@/app/(org)/dashboard/caps/components/MoveItemsDialog").then(
			(m) => m.MoveItemsDialog,
		),
	{ ssr: false },
);
const SettingsDialog = dynamic(
	() =>
		import("@/app/(org)/dashboard/caps/components/SettingsDialog").then(
			(m) => m.SettingsDialog,
		),
	{ ssr: false },
);
const PasswordDialog = dynamic(
	() =>
		import("@/app/(org)/dashboard/caps/components/PasswordDialog").then(
			(m) => m.PasswordDialog,
		),
	{ ssr: false },
);
const DeleteCapDialog = dynamic(() => import("./DeleteCapDialog"), {
	ssr: false,
});
const CallToActionDialog = dynamic(
	() =>
		import("./call-to-action/CallToActionDialog").then(
			(m) => m.CallToActionDialog,
		),
	{ ssr: false },
);
const CustomThumbnailDialog = dynamic(
	() => import("@/components/custom-thumbnail/CustomThumbnailDialog"),
	{ ssr: false },
);
const DuplicateCapMenuItem = dynamic(() => import("./DuplicateCapMenuItem"), {
	ssr: false,
});
const HideLogoDialog = dynamic(() => import("./HideLogoDialog"), {
	ssr: false,
});

const SIGNED_OUT_LINKS = [
	{ label: "Get the app", href: "/download" },
	{ label: "Blog", href: "/blog" },
	{ label: "Pricing", href: "/pricing" },
];

/**
 * Shared by the heading and the rename field. Renaming is meant to read as a
 * caret appearing in the title, so both have to render the same glyphs at the
 * same size on the same baseline. The line heights are spelled out because a
 * bare `h1` and a bare `textarea` each pick up a different one from the base layer.
 */
const TITLE_TEXT_CLASS = "text-title font-medium text-fg-1 sm:text-title-lg";

const TITLE_PLACEHOLDER = "Cap title";

const HEADER_BUTTON_CLASS = "min-w-0 max-sm:h-10";

export const ShareHeader = ({
	data,
	customDomain,
	domainVerified,
	allowedEmailDomain,
	allowLinkOverride = false,
	linkOpenToAnyone = false,
	sharedOrganizations = [],
	sharedSpaces = [],
	viewerCount = 0,
	spacesData = null,
	branding,
	canManageSharePageBranding = false,
	brandColor = null,
	canDownload = false,
	canViewAnalytics = false,
	canMoveToFolder = false,
	hasEdits = false,
	views,
	dashboardDestination = null,
	seenBy = null,
	part = "bar",
}: {
	seenBy?: Promise<SeenByViewer[]> | null;
	part?: "bar" | "title";
	data: VideoData;
	customDomain?: string | null;
	domainVerified?: boolean;
	allowedEmailDomain?: string | null;
	allowLinkOverride?: boolean;
	linkOpenToAnyone?: boolean;
	sharedOrganizations?: { id: string; name: string }[];
	viewerCount?: number;
	sharedSpaces?: {
		id: string;
		name: string;
		iconUrl?: string;
		organizationId: string;
		settings?: Partial<Record<ViewerSettingKey, boolean>> | null;
		hasPassword?: boolean;
	}[];
	userSpaces?: {
		id: string;
		name: string;
		iconUrl?: string;
		organizationId: string;
		settings?: Partial<Record<ViewerSettingKey, boolean>> | null;
		hasPassword?: boolean;
	}[];
	spacesData?: Spaces[] | null;
	branding?: SharePageBranding | null;
	canManageSharePageBranding?: boolean;
	brandColor?: string | null;
	canDownload?: boolean;
	canViewAnalytics?: boolean;
	canMoveToFolder?: boolean;
	hasEdits?: boolean;
	views?: MaybePromise<number | null>;
	dashboardDestination?: ShareDashboardDestination | null;
}) => {
	const user = useCurrentUser();
	const { push, refresh } = useRouter();
	const queryClient = useQueryClient();
	const { data: videoStatus } = useQuery<VideoStatusResult>({
		queryKey: ["videoStatus", data.id],
		queryFn: skipToken,
	});
	const [moveDialogOpen, setMoveDialogOpen] = useState(false);
	const [moveDialogMounted, setMoveDialogMounted] = useState(false);
	const [isEditing, setIsEditing] = useState(false);
	const [displayTitle, setDisplayTitle] = useState(data.name);
	const [editValue, setEditValue] = useState(data.name);
	const [isTitleRevealing, setIsTitleRevealing] = useState(false);
	const [upgradeModalOpen, setUpgradeModalOpenRaw] = useState(false);
	const [isSharingDialogOpen, setIsSharingDialogOpenRaw] = useState(false);
	const [isShareLinkDialogOpen, setIsShareLinkDialogOpen] = useState(false);
	// Latched so each lazy chunk is only ever pulled in once, and so a dialog
	// keeps its exit animation instead of being torn out of the tree on close.
	const [shareLinkDialogMounted, setShareLinkDialogMounted] = useState(false);
	const [upgradeModalMounted, setUpgradeModalMounted] = useState(false);
	const [sharingDialogMounted, setSharingDialogMounted] = useState(false);
	const [settingsDialogMounted, setSettingsDialogMounted] = useState(false);
	const [passwordDialogMounted, setPasswordDialogMounted] = useState(false);
	const [deleteDialogMounted, setDeleteDialogMounted] = useState(false);
	const [ctaDialogMounted, setCtaDialogMounted] = useState(false);
	const [isCtaDialogOpen, setIsCtaDialogOpenRaw] = useState(false);
	const [thumbnailDialogMounted, setThumbnailDialogMounted] = useState(false);
	const [isThumbnailDialogOpen, setIsThumbnailDialogOpenRaw] = useState(false);
	const [isSettingsDialogOpen, setIsSettingsDialogOpenRaw] = useState(false);
	const [isPasswordDialogOpen, setIsPasswordDialogOpenRaw] = useState(false);
	const [isDeleteDialogOpen, setIsDeleteDialogOpenRaw] = useState(false);
	const setUpgradeModalOpen = (open: boolean) => {
		if (open) setUpgradeModalMounted(true);
		setUpgradeModalOpenRaw(open);
	};
	const setIsSharingDialogOpen = (open: boolean) => {
		if (open) setSharingDialogMounted(true);
		setIsSharingDialogOpenRaw(open);
	};
	const setIsSettingsDialogOpen = (open: boolean) => {
		if (open) setSettingsDialogMounted(true);
		setIsSettingsDialogOpenRaw(open);
	};
	const setIsPasswordDialogOpen = (open: boolean) => {
		if (open) setPasswordDialogMounted(true);
		setIsPasswordDialogOpenRaw(open);
	};
	const setIsDeleteDialogOpen = (open: boolean) => {
		if (open) setDeleteDialogMounted(true);
		setIsDeleteDialogOpenRaw(open);
	};
	const setIsCtaDialogOpen = (open: boolean) => {
		if (open) setCtaDialogMounted(true);
		setIsCtaDialogOpenRaw(open);
	};
	const setIsThumbnailDialogOpen = (open: boolean) => {
		if (open) setThumbnailDialogMounted(true);
		setIsThumbnailDialogOpenRaw(open);
	};
	const [passwordProtected, setPasswordProtected] = useState(
		Boolean(data.hasPassword),
	);
	const [linkExpiresAt, setLinkExpiresAt] = useState<Date | null>(() =>
		normalizeExpiryDate(data.linkExpiresAt),
	);
	const [linkExpiryAction, setLinkExpiryAction] =
		useState<LinkExpiryAction | null>(data.linkExpiryAction ?? null);
	const [focusSharingExpiry, setFocusSharingExpiry] = useState(false);
	const openSharingDialog = (focusExpiry = false) => {
		setFocusSharingExpiry(focusExpiry);
		setIsSharingDialogOpen(true);
	};
	const [linkCopied, setLinkCopied] = useState(false);
	// A copy that also raises a toast is announced by the toast region, so the
	// button's own status line stays quiet to avoid saying it twice.
	const [announceCopy, setAnnounceCopy] = useState(false);
	const copiedTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
	const [isHidingBranding, setIsHidingBranding] = useState(false);
	const [hideLogoDialogMounted, setHideLogoDialogMounted] = useState(false);
	const [isHideLogoDialogOpen, setIsHideLogoDialogOpen] = useState(false);
	const [isOpeningBrandingSettings, setIsOpeningBrandingSettings] =
		useState(false);
	const renameHintId = useId();
	const titleInputRef = useRef<HTMLTextAreaElement>(null);
	const titleButtonRef = useRef<HTMLButtonElement>(null);
	/**
	 * The name a rename put on screen before the server had it. Held until the
	 * server agrees, so the effect below can't shimmer the stale title back in
	 * over the one the owner just typed.
	 */
	const pendingTitleRef = useRef<string | null>(null);
	const cancelTitleEditRef = useRef(false);
	const restoreTitleFocusRef = useRef(false);
	const titleSwapTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(
		null,
	);
	const titleRevealEndTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(
		null,
	);

	const contextData = useDashboardContext();
	const contextSharedSpaces = contextData?.sharedSpaces || null;
	const effectiveSharedSpaces = contextSharedSpaces || sharedSpaces;

	const isOwner = user && user.id === data.owner.id;

	useEffect(() => {
		if (!isOwner) return;
		const url = new URL(window.location.href);
		if (url.searchParams.get("share") !== "1") return;
		url.searchParams.delete("share");
		window.history.replaceState(window.history.state, "", url);
		setSharingDialogMounted(true);
		setIsSharingDialogOpenRaw(true);
	}, [isOwner]);

	const { webUrl } = usePublicEnv();
	const { download, isDownloading } = useVideoDownload(data.id);
	const downloadLabel = data.isScreenshot ? "Download image" : "Download";

	const resolvedTitle = videoStatus?.name ?? data.name;
	const effectivePasswordProtected =
		passwordProtected || Boolean(data.hasInheritedPassword);

	useEffect(() => {
		setPasswordProtected(Boolean(data.hasPassword));
	}, [data.hasPassword]);

	useEffect(() => {
		setLinkExpiresAt(normalizeExpiryDate(data.linkExpiresAt));
		setLinkExpiryAction(data.linkExpiryAction ?? null);
	}, [data.linkExpiresAt, data.linkExpiryAction]);

	useEffect(() => {
		if (isEditing) return;

		if (pendingTitleRef.current !== null) {
			// Hold the owner's own edit until the server echoes it back; anything
			// else arriving in the meantime is a value we already know is stale.
			if (resolvedTitle !== pendingTitleRef.current) return;
			pendingTitleRef.current = null;
		}

		if (resolvedTitle === displayTitle) return;

		const prefersReducedMotion =
			typeof window !== "undefined" &&
			window.matchMedia("(prefers-reduced-motion: reduce)").matches;

		if (prefersReducedMotion) {
			setDisplayTitle(resolvedTitle);
			return;
		}

		setIsTitleRevealing(true);
		if (titleSwapTimeoutRef.current) clearTimeout(titleSwapTimeoutRef.current);
		if (titleRevealEndTimeoutRef.current)
			clearTimeout(titleRevealEndTimeoutRef.current);

		titleSwapTimeoutRef.current = setTimeout(() => {
			setDisplayTitle(resolvedTitle);
		}, 160);
		titleRevealEndTimeoutRef.current = setTimeout(() => {
			setIsTitleRevealing(false);
		}, 1000);
	}, [resolvedTitle, displayTitle, isEditing]);

	useEffect(
		() => () => {
			if (titleSwapTimeoutRef.current)
				clearTimeout(titleSwapTimeoutRef.current);
			if (titleRevealEndTimeoutRef.current)
				clearTimeout(titleRevealEndTimeoutRef.current);
			if (copiedTimeoutRef.current) clearTimeout(copiedTimeoutRef.current);
		},
		[],
	);

	const startEditing = () => {
		setEditValue(displayTitle);
		setIsEditing(true);
	};

	/**
	 * Opening the field focuses and selects it: clicking a title is a request to
	 * rename it, not to go hunting for the caret. Closing it hands focus back to
	 * the title, but only when the keyboard closed it: a click elsewhere has
	 * already chosen where focus should land.
	 */
	useEffect(() => {
		if (isEditing) {
			titleInputRef.current?.focus();
			titleInputRef.current?.select();
			return;
		}
		if (!restoreTitleFocusRef.current) return;
		restoreTitleFocusRef.current = false;
		titleButtonRef.current?.focus();
	}, [isEditing]);

	const setTitleEverywhere = (name: string) => {
		setDisplayTitle(name);
		queryClient.setQueryData<VideoStatusResult>(
			["videoStatus", data.id],
			(old) => (old ? { ...old, name } : old),
		);
	};

	const commitTitle = async () => {
		setIsEditing(false);
		const next = editValue.trim();
		if (next === "" || next === displayTitle) return;

		// The new name lands on the heading immediately and the write catches up
		// behind it. A rename that waits on a round-trip before showing anything
		// (and then announces itself with a toast) feels like a form submission,
		// not like editing the title in place.
		const previous = displayTitle;
		pendingTitleRef.current = next;
		setTitleEverywhere(next);

		try {
			await editTitle(data.id, next);
			refresh();
		} catch (error) {
			pendingTitleRef.current = null;
			setTitleEverywhere(previous);
			toast.error(
				getClientErrorMessage(
					error,
					"Failed to update title - please try again.",
				),
			);
		}
	};

	// Blur is the only path that writes, so Enter and the click-away it causes
	// can't both fire the same rename.
	const handleTitleBlur = () => {
		if (cancelTitleEditRef.current) {
			cancelTitleEditRef.current = false;
			setEditValue(displayTitle);
			setIsEditing(false);
			return;
		}
		void commitTitle();
	};

	const handleTitleKeyDown = (
		event: React.KeyboardEvent<HTMLTextAreaElement>,
	) => {
		if (event.key === "Enter" || event.key === "Escape") {
			event.preventDefault();
			cancelTitleEditRef.current = event.key === "Escape";
			restoreTitleFocusRef.current = true;
			titleInputRef.current?.blur();
		}
	};

	const getVideoLink = () => {
		if (
			(NODE_ENV === "development" || buildEnv.NEXT_PUBLIC_IS_CAP) &&
			customDomain &&
			domainVerified
		) {
			return `https://${customDomain}/s/${data.id}`;
		}
		return `${webUrl}/s/${data.id}`;
	};

	const copyShareLink = (url: string) =>
		copyRichVideoLink({
			url,
			title: displayTitle || "Cap Recording",
			previewImageUrl: videoPreviewImageUrl(webUrl, data.id),
		});

	const showCopied = (announce: boolean) => {
		setAnnounceCopy(announce);
		setLinkCopied(true);
		if (copiedTimeoutRef.current) clearTimeout(copiedTimeoutRef.current);
		copiedTimeoutRef.current = setTimeout(() => setLinkCopied(false), 2000);
	};

	const copyLinkAt = async (seconds: number) => {
		try {
			await copyShareLink(`${getVideoLink()}?t=${seconds}`);
			toast.success(`Link at ${formatClock(seconds)} copied`);
		} catch {
			toast.error("Couldn't copy the link");
		}
	};

	/**
	 * Copy link always copies the plain link in one click. Once the viewer is
	 * part way in, the link from where they are is one more click away on the
	 * confirmation toast rather than a choice asked up front.
	 */
	const handleCopyClick = async () => {
		const video = document.querySelector("video");
		const seconds = video ? Math.floor(video.currentTime) : 0;

		try {
			await copyShareLink(getVideoLink());
		} catch {
			toast.error("Couldn't copy the link");
			return;
		}

		if (seconds > 3) {
			showCopied(false);
			toast.success("Link copied", {
				action: {
					label: `Copy at ${formatClock(seconds)}`,
					onClick: () => {
						void copyLinkAt(seconds);
					},
				},
			});
			return;
		}
		showCopied(true);
	};

	const openShareLinkDialog = () => {
		setShareLinkDialogMounted(true);
		setIsShareLinkDialogOpen(true);
	};

	const handleSharingUpdated = () => {
		refresh();
	};

	const handlePasswordUpdated = (protectedStatus: boolean) => {
		setPasswordProtected(protectedStatus);
		refresh();
	};

	const handleLinkExpiryUpdated = (next: {
		linkExpiresAt: Date | null;
		linkExpiryAction: LinkExpiryAction | null;
	}) => {
		setLinkExpiresAt(next.linkExpiresAt);
		setLinkExpiryAction(next.linkExpiryAction);
		refresh();
	};

	const expiryNow = useExpiryNow(Boolean(linkExpiresAt));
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
	const viewerExpiryCountdown =
		!isOwner && linkExpiresAt
			? formatExpiryCountdown(linkExpiresAt, expiryNow)
			: null;
	const viewerExpiryBadge =
		viewerExpiryCountdown && viewerExpiryCountdown !== "now"
			? `Expires in ${viewerExpiryCountdown}`
			: !isOwner && linkExpiresAt && viewerExpiryCountdown === "now"
				? "Link expired"
				: null;
	const viewerExpiryTooltip =
		!isOwner && linkExpiresAt
			? viewerExpiryCountdown === "now"
				? "This shareable link has expired."
				: `This shareable link expires on ${formatExpiryDateTime(linkExpiresAt, expiryNow)}`
			: null;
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

	/**
	 * Who can actually watch this, in words. "Shared" on its own told the owner
	 * nothing: not whether the link is public, not who it reaches. The label
	 * names the widest audience and the tooltip spells out what that means.
	 */
	const audience = describeShareAudience({
		isPublic: Boolean(data.public),
		allowedEmailDomain:
			allowLinkOverride && linkOpenToAnyone ? null : allowedEmailDomain,
		passwordProtected: effectivePasswordProtected,
		audienceNames: [
			...(sharedOrganizations ?? []).map((org) => org.name),
			...(effectiveSharedSpaces ?? [])
				.filter(
					(space) => !sharedOrganizations.some((org) => org.id === space.id),
				)
				.map((space) => space.name),
		],
		viewerCount,
	});

	const renderSharedStatus = () => {
		const AudienceIcon =
			audience.kind === "public"
				? Globe2
				: audience.kind === "spaces" || audience.kind === "people"
					? Users
					: Lock;

		return (
			<Tooltip content={audience.tooltip} position="bottom">
				<AppButton
					variant="ghost"
					className="px-2.5 min-w-0 max-w-full max-sm:h-10"
					aria-label={`Sharing: ${audience.label}`}
					aria-haspopup="dialog"
					onClick={() => openSharingDialog(false)}
				>
					<Icon icon={AudienceIcon} size={16} className="shrink-0 text-fg-3" />
					<span className="truncate">{audience.label}</span>
				</AppButton>
			</Tooltip>
		);
	};

	/**
	 * Distribution, next to the audience pill that says who it can reach. The
	 * pill answers "who can see this"; this answers "get it in front of them".
	 * Signed-out viewers get it too on a public Cap: passing a link on is the
	 * one thing they can usefully do here.
	 */
	const renderShareButton = (className?: string, iconOnlyOnPhone = false) => (
		<AppButton
			className={clsx(className, iconOnlyOnPhone && "max-sm:w-10 max-sm:px-0")}
			variant="secondary"
			aria-label="Share this Cap"
			onClick={openShareLinkDialog}
			onPointerEnter={() => {
				void importShareLinkDialog();
			}}
			onFocus={() => {
				void importShareLinkDialog();
			}}
		>
			<Icon icon={Share} size={16} className="text-fg-3" />
			<span className={clsx(iconOnlyOnPhone && "max-sm:hidden")}>Share</span>
		</AppButton>
	);

	const renderCopyLinkControl = () => (
		<div className="w-full min-w-0">
			<AppButton
				variant="primary"
				className={clsx(HEADER_BUTTON_CLASS, "w-full")}
				onClick={() => {
					void handleCopyClick();
				}}
			>
				<Icon
					icon={linkCopied ? Check : Copy}
					size={16}
					className={clsx(
						"shrink-0",
						linkCopied &&
							"svgpathanimation motion-reduce:!animate-none motion-reduce:![stroke-dasharray:none]",
					)}
				/>
				{/* Both labels hold the same cell so the button keeps its width
				    when it swaps to the confirmation. */}
				<span className="grid min-w-0">
					<span
						className={clsx(
							"col-start-1 row-start-1 truncate",
							linkCopied && "invisible",
						)}
					>
						Copy link
					</span>
					<span
						className={clsx(
							"col-start-1 row-start-1 truncate",
							!linkCopied && "invisible",
						)}
					>
						Copied
					</span>
				</span>
			</AppButton>
			<output className="sr-only">
				{linkCopied && announceCopy ? "Link copied" : ""}
			</output>
		</div>
	);

	const userIsOwnerAndNotPro = user?.id === data.owner.id && !data.owner.isPro;
	const canEditVideo =
		isOwner &&
		!data.isScreenshot &&
		!data.hasActiveUpload &&
		(data.source.type === "desktopMP4" || data.source.type === "webMP4");
	const customThumbnail = getCustomThumbnailMetadata(data.metadata);
	const canPickThumbnailFrame =
		!data.hasActiveUpload &&
		(data.source.type === "desktopMP4" || data.source.type === "webMP4");
	const handleEditVideo = () => {
		if (userIsOwnerAndNotPro) {
			setUpgradeModalOpen(true);
			return;
		}

		navigateWithTransition("edit-enter", () => push(`/s/${data.id}/edit`));
	};

	// Hiding the logo changes every share link in the workspace and there is
	// no one-click way back, so it is confirmed first.
	const requestHideBranding = () => {
		if (!user?.isPro) {
			setUpgradeModalOpen(true);
			return;
		}
		setHideLogoDialogMounted(true);
		setIsHideLogoDialogOpen(true);
	};

	const handleHideBranding = async () => {
		setIsHidingBranding(true);

		try {
			await hideShareableLinkCapLogo(data.orgId);
			setIsHideLogoDialogOpen(false);
			toast.success("Cap logo hidden");
			refresh();
		} catch (error) {
			toast.error(getClientErrorMessage(error, "Failed to hide Cap logo"));
		} finally {
			setIsHidingBranding(false);
		}
	};

	const handleEditBranding = async () => {
		if (!user?.isPro) {
			setUpgradeModalOpen(true);
			return;
		}

		setIsOpeningBrandingSettings(true);

		try {
			await selectShareableLinkBrandingOrganization(data.orgId);
			push("/dashboard/settings/organization");
		} catch (error) {
			toast.error(
				getClientErrorMessage(error, "Failed to open organization settings"),
			);
			setIsOpeningBrandingSettings(false);
		}
	};

	/**
	 * A quiet way out for signed-out viewers. A shared Cap is often someone's
	 * first sight of the product, and until now the page offered them nowhere
	 * to go. Deliberately understated: muted text links and one small button,
	 * not a marketing bar competing with the video.
	 *
	 * Only shown alongside Cap's own logo. An org paying to white-label or hide
	 * the branding has bought the right not to be advertised at.
	 */
	const showSignedOutNav = user === null && branding?.type === "cap";

	// Signing in or up from a shared Cap lands the viewer back on it.
	const returnPath = encodeURIComponent(`/s/${data.id}`);

	const renderSignedOutAuth = () => (
		<div className="flex items-center gap-3">
			<a
				href={`/login?next=${returnPath}`}
				className="inline-flex h-10 items-center rounded-md px-2 -mx-2 text-caption text-fg-2 transition-colors duration-150 hover:text-fg-1 focus-ring max-[374px]:hidden sm:h-8"
			>
				Log in
			</a>
			<AppButton variant="primary" className="max-sm:h-10" asChild>
				<a href={`/signup?ref=video_${data.id}&next=${returnPath}`}>
					Get Cap free
				</a>
			</AppButton>
		</div>
	);

	const renderViewerMenu = () => (
		<DropdownMenu modal={false}>
			<DropdownMenuTrigger asChild>
				<AppButton
					variant="ghost"
					square
					className="max-sm:size-10"
					aria-label="More options"
				>
					<Icon icon={Ellipsis} />
				</AppButton>
			</DropdownMenuTrigger>
			<DropdownMenuContent
				align="end"
				className="min-w-44 max-h-[var(--radix-dropdown-menu-content-available-height)] overflow-y-auto"
			>
				{canDownload && (
					<>
						<DropdownMenuItem
							disabled={isDownloading}
							onSelect={() => download("current")}
						>
							<Icon icon={Download} size={14} />
							{downloadLabel}
						</DropdownMenuItem>
						<DropdownMenuSeparator />
					</>
				)}
				{SIGNED_OUT_LINKS.map((link) => (
					<DropdownMenuItem key={link.href} asChild>
						<a href={`${link.href}?ref=video_${data.id}`}>{link.label}</a>
					</DropdownMenuItem>
				))}
				<DropdownMenuItem className="min-[375px]:hidden" asChild>
					<a href={`/login?next=${returnPath}`}>Log in</a>
				</DropdownMenuItem>
			</DropdownMenuContent>
		</DropdownMenu>
	);

	const renderBranding = () => {
		if (!branding) return null;

		const logoClassName = "inline-flex h-11 items-center rounded-lg focus-ring";

		return (
			<div className="group relative inline-flex shrink-0 items-center">
				{branding.type === "custom" ? (
					<div className="inline-flex h-11 max-w-56 items-center justify-center">
						<Image
							src={branding.imageUrl}
							alt={`${branding.name} logo`}
							width={176}
							height={32}
							unoptimized
							className="max-h-8 w-auto max-w-44 object-contain"
						/>
					</div>
				) : user ? (
					// Signed in, the home page only redirects to the dashboard, so go
					// there directly and keep it in this tab.
					<Link
						href="/dashboard"
						aria-label="Cap dashboard"
						className={logoClassName}
					>
						<Logo className="h-6 w-auto min-[375px]:h-7" />
					</Link>
				) : (
					<a
						target="_blank"
						rel="noreferrer"
						href={`/?ref=video_${data.id}`}
						aria-label="Cap (opens in a new tab)"
						className={logoClassName}
					>
						<Logo className="h-6 w-auto min-[375px]:h-7" />
					</a>
				)}
				{canManageSharePageBranding && (
					<div className="pointer-events-none absolute left-0 top-full z-10 pt-1 opacity-0 transition-opacity duration-150 group-hover:pointer-events-auto group-hover:opacity-100 group-focus-within:pointer-events-auto group-focus-within:opacity-100">
						<div className="flex gap-1 items-center p-1 rounded-xl bg-app-raised shadow-app-pop">
							<AppButton
								variant="ghost"
								size="sm"
								disabled={isOpeningBrandingSettings}
								onClick={handleEditBranding}
							>
								<Icon icon={Pencil} size={14} className="text-fg-3" />
								Change logo
							</AppButton>
							{branding.type === "cap" && (
								<AppButton
									variant="ghost"
									size="sm"
									aria-haspopup="dialog"
									disabled={isHidingBranding}
									onClick={requestHideBranding}
								>
									<Icon icon={X} size={14} className="text-fg-3" />
									Hide logo
								</AppButton>
							)}
						</div>
					</div>
				)}
			</div>
		);
	};

	if (part === "title") {
		return (
			<div className="min-w-0">
				<div
					className={clsx(
						"group relative -ml-1.5 -my-0.5 inline-grid min-w-0 max-w-full grid-cols-[minmax(0,max-content)] items-center rounded-md px-1.5 py-0.5 align-middle transition-[background-color,box-shadow] duration-150",
						isEditing
							? "bg-app-surface shadow-[0_0_0_1px_var(--app-line-strong)]"
							: isOwner &&
									"cursor-text hover:bg-app-hover has-[:focus-visible]:bg-app-hover has-[:focus-visible]:shadow-app-ring",
					)}
				>
					{/* Sizes the cell for both the heading and the field, so a long
					    title keeps its lines while it is being renamed. */}
					<span
						aria-hidden
						className={clsx(
							TITLE_TEXT_CLASS,
							"invisible col-start-1 row-start-1 whitespace-pre-wrap break-words",
							!isEditing && "line-clamp-2",
						)}
					>
						{(isEditing ? editValue : displayTitle) || TITLE_PLACEHOLDER}{" "}
					</span>
					{isEditing ? (
						<textarea
							ref={titleInputRef}
							value={editValue}
							rows={1}
							maxLength={255}
							spellCheck={false}
							autoComplete="off"
							aria-label="Cap title"
							placeholder={TITLE_PLACEHOLDER}
							// Titles are one line of text, so pasted line breaks
							// become spaces.
							onChange={(e) =>
								setEditValue(e.target.value.replace(/\r?\n/g, " "))
							}
							onBlur={handleTitleBlur}
							onKeyDown={handleTitleKeyDown}
							className={clsx(
								TITLE_TEXT_CLASS,
								"col-start-1 row-start-1 w-full min-w-0 self-stretch resize-none overflow-hidden border-0 bg-transparent p-0 outline-none placeholder:text-fg-3",
							)}
						/>
					) : (
						<h1
							title={displayTitle}
							className={clsx(
								TITLE_TEXT_CLASS,
								"col-start-1 row-start-1 min-w-0",
								!isOwner && "line-clamp-2",
							)}
						>
							{isOwner ? (
								<button
									ref={titleButtonRef}
									type="button"
									aria-describedby={renameHintId}
									// `leading-[inherit]` and `tracking-[inherit]`: the base
									// layer gives every bare button its own line height and
									// letter spacing, which would set the heading apart from
									// the field and bump the text every time you clicked it.
									className="w-full cursor-text text-left leading-[inherit] tracking-[inherit] outline-none line-clamp-2"
									onClick={startEditing}
								>
									{displayTitle}
									<Icon
										icon={Pencil}
										size={14}
										className="ml-2 inline align-middle text-fg-3 opacity-0 transition-opacity duration-150 group-hover:opacity-100 group-has-[:focus-visible]:opacity-100 max-sm:opacity-100"
									/>
								</button>
							) : (
								displayTitle
							)}
						</h1>
					)}
					{isTitleRevealing && (
						<span aria-hidden className="ai-title-skeleton" />
					)}
				</div>
				{isOwner && (
					<span id={renameHintId} className="sr-only">
						Rename
					</span>
				)}
				<div className="flex flex-wrap gap-x-2 gap-y-1 items-center mt-2 min-w-0 text-ui text-fg-2">
					{/* The name gives up its space first, so the date and view
					    count always read in full. */}
					<div className="flex gap-2 items-center min-w-0 max-w-full">
						<SignedImageUrl
							name={data.owner.name ?? "Someone"}
							image={data.owner.image}
							className="size-6 shrink-0"
							letterClass="text-micro"
						/>
						<span className="min-w-0 font-medium truncate text-fg-1">
							{data.owner.name}
						</span>
						<span className="whitespace-nowrap shrink-0 text-fg-2">
							<RelativeTime date={data.createdAt} format={fromNow} />
							{views !== undefined && (
								<Suspense fallback={null}>
									<ViewCount views={views} />
								</Suspense>
							)}
						</span>
					</div>
					{user && canViewAnalytics && (
						<Link
							href={capAnalyticsHref(data.id)}
							target="_blank"
							rel="noopener noreferrer"
							className="inline-flex items-center gap-1 rounded-md px-1.5 -mx-1.5 -my-1 h-8 text-ui font-medium text-fg-2 hover:bg-app-hover hover:text-fg-1 focus-ring max-sm:h-10 max-sm:-my-2"
							aria-label="View analytics"
						>
							<Icon icon={ChartColumn} size={14} />
							<span className="max-sm:sr-only">Analytics</span>
						</Link>
					)}
					{seenBy && (
						<Suspense fallback={null}>
							<SeenBy viewers={seenBy} />
						</Suspense>
					)}
					{(data.hasPassword || data.hasInheritedPassword) && (
						<span title="Password protected" className="inline-flex shrink-0">
							<Icon icon={Lock} size={14} className="text-amber-600" />
							<span className="sr-only">Password protected</span>
						</span>
					)}
					{isOwner && expiryBadge && expiryTooltip && (
						<Tooltip content={expiryTooltip} position="bottom">
							<span
								className={clsx(
									"inline-flex gap-1 items-center px-2 h-6 rounded-full font-medium tabular-nums text-caption md:hidden",
									linkExpiryAction === "delete"
										? "bg-app-danger-soft text-app-danger-text ring-1 ring-inset ring-app-danger-line"
										: expiryUrgent
											? "bg-amber-3 text-amber-11 ring-1 ring-inset ring-amber-6"
											: "bg-app-sunken text-fg-2 ring-1 ring-inset ring-app-line",
								)}
							>
								<Icon icon={ExpiryIcon} size={12} />
								{expiryBadge}
							</span>
						</Tooltip>
					)}
					{!isOwner && viewerExpiryBadge && viewerExpiryTooltip && (
						<Tooltip content={viewerExpiryTooltip} position="bottom">
							<span
								className={clsx(
									"inline-flex gap-1 items-center px-2 h-6 rounded-full font-medium tabular-nums text-caption",
									expiryUrgent
										? "bg-amber-3 text-amber-11 ring-1 ring-inset ring-amber-6"
										: "bg-app-sunken text-fg-2 ring-1 ring-inset ring-app-line",
								)}
							>
								<Icon icon={Clock} size={12} />
								{viewerExpiryBadge}
							</span>
						</Tooltip>
					)}
				</div>
			</div>
		);
	}

	return (
		<>
			{/* Over a limit, the player already explains it with its own upgrade,
			    so the line would only repeat it. */}
			{userIsOwnerAndNotPro &&
				!data.ownerIsOverShareLimit &&
				!data.ownerIsOverDurationLimit && (
					<div className="flex gap-2 justify-center items-center px-4 -mx-4 h-9 border-b border-app-line bg-app-sunken text-caption text-fg-2 lg:-mx-6">
						<p className="min-w-0 truncate">
							Free plan
							<span className="max-sm:hidden">
								{" "}
								links play the first{" "}
								{Video.FREE_PLAN_MAX_RECORDING_SECONDS / 60} minutes.
							</span>
						</p>
						<AppButton
							variant="primary"
							size="sm"
							className="shrink-0"
							onClick={() => setUpgradeModalOpen(true)}
						>
							Upgrade
						</AppButton>
					</div>
				)}
			{sharingDialogMounted && (
				<SharingDialog
					isOpen={isSharingDialogOpen}
					onClose={() => {
						setIsSharingDialogOpen(false);
						setFocusSharingExpiry(false);
					}}
					capId={data.id}
					capName={data.name}
					sharedSpaces={effectiveSharedSpaces || []}
					onSharingUpdated={handleSharingUpdated}
					isPublic={data.public}
					allowedEmailDomain={allowedEmailDomain}
					allowLinkOverride={allowLinkOverride}
					linkOpenToAnyone={linkOpenToAnyone}
					spacesData={spacesData}
					hasPassword={passwordProtected}
					inheritedPasswordSources={data.inheritedPasswordSources}
					onPasswordUpdated={handlePasswordUpdated}
					linkExpiresAt={linkExpiresAt}
					linkExpiryAction={linkExpiryAction}
					linkExpiredAt={data.linkExpiredAt}
					onLinkExpiryUpdated={handleLinkExpiryUpdated}
					focusExpiry={focusSharingExpiry}
					user={user}
					onUpgradeRequest={setUpgradeModalOpen}
					shareUrl={getVideoLink()}
					mode="access"
				/>
			)}
			{shareLinkDialogMounted && (
				<ShareLinkDialog
					open={isShareLinkDialogOpen}
					onOpenChange={setIsShareLinkDialogOpen}
					videoId={data.id}
					videoTitle={displayTitle}
					shareUrl={getVideoLink()}
					isPublic={Boolean(data.public)}
					canManageAccess={Boolean(isOwner)}
					onManageAccess={() => {
						setIsShareLinkDialogOpen(false);
						openSharingDialog(false);
					}}
					linkExpiresAt={linkExpiresAt}
					linkExpiryAction={linkExpiryAction}
					onManageExpiry={() => {
						setIsShareLinkDialogOpen(false);
						openSharingDialog(true);
					}}
					ownerIsPro={data.owner.isPro}
					isScreenshot={data.isScreenshot === true}
				/>
			)}
			{isOwner && (
				<>
					{moveDialogMounted && (
						<MoveItemsDialog
							open={moveDialogOpen}
							onOpenChange={setMoveDialogOpen}
							location={{ type: "personal" }}
							rootLabel="My Caps"
							organizationId={data.orgId ?? undefined}
							item={{
								type: "videos",
								videoIds: [data.id],
								currentFolderId: data.folderId,
							}}
						/>
					)}
					{settingsDialogMounted && (
						<SettingsDialog
							isOpen={isSettingsDialogOpen}
							onClose={() => setIsSettingsDialogOpen(false)}
							capId={data.id}
							settingsData={data.videoSettings ?? undefined}
							inheritedSpaceSettings={data.inheritedSpaceSettings}
							user={user}
							organizationSettings={data.orgSettings}
							onSaved={refresh}
							isScreenshot={Boolean(data.isScreenshot)}
						/>
					)}
					{passwordDialogMounted && (
						<PasswordDialog
							isOpen={isPasswordDialogOpen}
							onClose={() => setIsPasswordDialogOpen(false)}
							videoId={data.id}
							hasPassword={passwordProtected}
							onPasswordUpdated={handlePasswordUpdated}
						/>
					)}
					{ctaDialogMounted && (
						<CallToActionDialog
							open={isCtaDialogOpen}
							onOpenChange={setIsCtaDialogOpen}
							target={{
								kind: "video",
								videoId: data.id,
								source: data.callToActionSource ?? null,
								workspaceCallToAction: data.workspaceCallToAction ?? null,
							}}
							callToAction={data.callToAction ?? null}
							onSaved={refresh}
							onUpgradeRequest={() => setUpgradeModalOpen(true)}
							brandColor={brandColor}
						/>
					)}
					{thumbnailDialogMounted && (
						<CustomThumbnailDialog
							open={isThumbnailDialogOpen}
							onOpenChange={setIsThumbnailDialogOpen}
							videoId={data.id}
							hasCustomThumbnail={customThumbnail !== null}
							canPickFrame={canPickThumbnailFrame}
							initialFrameTime={customThumbnail?.time ?? null}
						/>
					)}
					{deleteDialogMounted && (
						<DeleteCapDialog
							open={isDeleteDialogOpen}
							videoId={data.id}
							videoTitle={displayTitle}
							onClose={() => setIsDeleteDialogOpen(false)}
						/>
					)}
				</>
			)}
			{hideLogoDialogMounted && (
				<HideLogoDialog
					open={isHideLogoDialogOpen}
					onOpenChange={setIsHideLogoDialogOpen}
					hiding={isHidingBranding}
					onConfirm={() => {
						void handleHideBranding();
					}}
				/>
			)}
			{/* Phones get at most two rows: identity (and, for the owner, who can
			    watch) on the first, the actions on the second. Signed-out
			    viewers get one. */}
			<div className="flex flex-wrap gap-x-3 gap-y-2 items-center py-3 sm:flex-nowrap sm:justify-between lg:py-0 lg:h-16">
				<div className="flex gap-3 items-center min-w-0">
					{(dashboardDestination || branding) && (
						<div className="flex gap-3 items-center shrink-0">
							{dashboardDestination && (
								<DashboardBackLink destination={dashboardDestination} compact />
							)}
							<div
								className={clsx(
									"contents",
									dashboardDestination &&
										"[@media(orientation:landscape)_and_(max-height:500px)]:hidden",
								)}
							>
								{renderBranding()}
							</div>
						</div>
					)}
				</div>
				{user !== null ? (
					<div className="contents sm:flex sm:flex-row sm:items-center sm:gap-2 lg:shrink-0">
						{isOwner && (
							<div className="flex gap-1.5 items-center min-w-0 max-sm:ml-auto max-sm:max-w-[55%] sm:max-w-[20rem] xl:max-w-md">
								{renderSharedStatus()}
								{expiryBadge && expiryTooltip && (
									<Tooltip content={expiryTooltip} position="bottom">
										<button
											type="button"
											aria-haspopup="dialog"
											aria-label={`Auto-expire: ${expiryBadge}`}
											onClick={() => openSharingDialog(true)}
											className={clsx(
												"hidden md:inline-flex gap-1.5 items-center px-2.5 h-7 rounded-full shrink-0 font-medium tabular-nums text-caption transition-colors duration-150 ease-snap focus-ring",
												linkExpiryAction === "delete"
													? "bg-app-danger-soft text-app-danger-text ring-1 ring-inset ring-app-danger-line hover:bg-app-danger-soft/80"
													: expiryUrgent
														? "bg-amber-3 text-amber-11 ring-1 ring-inset ring-amber-6 hover:bg-amber-4"
														: "bg-app-sunken text-fg-2 ring-1 ring-inset ring-app-line hover:bg-app-hover hover:text-fg-1",
											)}
										>
											<Icon icon={ExpiryIcon} size={12} />
											<span>{expiryBadge}</span>
										</button>
									</Tooltip>
								)}
							</div>
						)}
						<div className="flex flex-1 gap-2 items-center max-sm:basis-full lg:flex-none">
							{isOwner && (
								<>
									{canEditVideo && (
										<AppButton
											variant="ghost"
											className="hidden sm:inline-flex"
											onClick={handleEditVideo}
										>
											<Icon icon={Scissors} size={16} className="text-fg-3" />
											Edit
										</AppButton>
									)}
									<DropdownMenu modal={false}>
										<DropdownMenuTrigger asChild>
											<AppButton
												variant="secondary"
												square
												aria-label="Manage Cap"
												className="max-sm:size-10"
											>
												<Icon icon={Ellipsis} size={16} className="text-fg-2" />
											</AppButton>
										</DropdownMenuTrigger>
										<DropdownMenuContent
											align="start"
											sideOffset={6}
											className="min-w-56"
										>
											{canEditVideo && (
												<DropdownMenuItem
													onClick={handleEditVideo}
													className="flex items-center gap-2 rounded-lg sm:hidden"
												>
													<Icon icon={Scissors} size={14} />
													<span>Edit video</span>
												</DropdownMenuItem>
											)}
											<DropdownMenuItem
												onClick={() => {
													push(capAnalyticsHref(data.id));
												}}
												className="flex items-center gap-2 rounded-lg"
											>
												<Icon icon={ChartColumn} size={14} />
												<span>View analytics</span>
											</DropdownMenuItem>
											<DropdownMenuSeparator />
											<DropdownMenuItem
												onClick={() => openSharingDialog(false)}
												className="flex items-center gap-2 rounded-lg"
											>
												<Icon icon={Users} size={14} />
												<span>Access</span>
											</DropdownMenuItem>
											<DropdownMenuItem
												onClick={() => openSharingDialog(true)}
												className="flex items-center gap-2 rounded-lg"
											>
												<Icon icon={Clock} size={14} />
												<span>Auto-expire link</span>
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
											{canMoveToFolder && (
												<DropdownMenuItem
													onClick={() => {
														setMoveDialogMounted(true);
														setMoveDialogOpen(true);
													}}
													className="flex items-center gap-2 rounded-lg"
												>
													<Icon icon={FolderInput} size={14} />
													<span>Move or add to space</span>
												</DropdownMenuItem>
											)}
											<DropdownMenuItem
												onClick={() => setIsSettingsDialogOpen(true)}
												className="flex items-center gap-2 rounded-lg"
											>
												<Icon icon={Settings} size={14} />
												<span>
													{data.isScreenshot ? "Settings" : "Video settings"}
												</span>
											</DropdownMenuItem>
											{userIsOwnerAndNotPro && (
												<DropdownMenuItem
													onClick={() => setUpgradeModalOpen(true)}
													className="flex items-center gap-2 rounded-lg"
												>
													<Icon icon={Globe2} size={14} />
													<span>Connect a custom domain</span>
													<span className="ml-auto pl-3 text-caption text-fg-3">
														Pro
													</span>
												</DropdownMenuItem>
											)}
											{!data.isScreenshot && (
												<DropdownMenuItem
													onClick={() => {
														if (!data.owner.isPro) setUpgradeModalOpen(true);
														else setIsCtaDialogOpen(true);
													}}
													className="flex items-center gap-2 rounded-lg"
												>
													<Icon icon={MousePointer2} size={14} />
													<span>
														{data.callToAction
															? "Edit call to action"
															: "Add call to action"}
													</span>
													{!data.owner.isPro ? (
														<span className="ml-auto pl-3 text-caption text-fg-3">
															Pro
														</span>
													) : data.callToActionSource === "workspace" ? (
														<span className="ml-auto pl-3 text-caption text-fg-3">
															Default
														</span>
													) : data.callToAction ? (
														<span className="ml-auto pl-3 text-caption text-fg-3">
															On
														</span>
													) : data.callToActionSource === "off" &&
														data.workspaceCallToAction ? (
														<span className="ml-auto pl-3 text-caption text-fg-3">
															Off
														</span>
													) : null}
												</DropdownMenuItem>
											)}
											{!data.isScreenshot && (
												<DropdownMenuItem
													onClick={() => setIsThumbnailDialogOpen(true)}
													className="flex items-center gap-2 rounded-lg"
												>
													<Icon icon={ImageIcon} size={14} />
													<span>Thumbnail</span>
													{customThumbnail && (
														<span className="ml-auto pl-3 text-caption text-fg-3">
															Custom
														</span>
													)}
												</DropdownMenuItem>
											)}
											<DropdownMenuItem
												onClick={() => {
													if (!user.isPro) setUpgradeModalOpen(true);
													else setIsPasswordDialogOpen(true);
												}}
												className="flex items-center gap-2 rounded-lg"
											>
												<Icon
													icon={effectivePasswordProtected ? Lock : LockOpen}
													size={14}
												/>
												<span>
													{passwordProtected ? "Edit password" : "Add password"}
												</span>
											</DropdownMenuItem>
											<DuplicateCapMenuItem
												videoId={data.id}
												disabled={data.hasActiveUpload}
											/>
											{/* Downloads used to live behind a second dots button next to
												    the link. There is one "everything else about this Cap"
												    menu, and this is it. */}
											{canDownload && (
												<>
													<DropdownMenuSeparator />
													<DropdownMenuItem
														onClick={() => download("current")}
														disabled={isDownloading}
														className="flex items-center gap-2 rounded-lg"
													>
														<Icon icon={Download} size={14} />
														<span>
															{data.isScreenshot
																? "Download image"
																: hasEdits
																	? "Download current video"
																	: "Download video"}
														</span>
													</DropdownMenuItem>
													{hasEdits && !data.isScreenshot && (
														<DropdownMenuItem
															onClick={() => download("original")}
															disabled={isDownloading}
															className="flex items-center gap-2 rounded-lg"
														>
															<Icon icon={Download} size={14} />
															<span>Download original video</span>
														</DropdownMenuItem>
													)}
												</>
											)}
											<DropdownMenuSeparator />
											<DropdownMenuItem
												onClick={() => setIsDeleteDialogOpen(true)}
												variant="danger"
												className="flex items-center gap-2 rounded-lg"
											>
												<Icon icon={Trash2} size={14} />
												<span>Delete Cap</span>
											</DropdownMenuItem>
										</DropdownMenuContent>
									</DropdownMenu>
								</>
							)}
							{/* Space and org members can download someone else's
									    Cap, and they never see "Manage Cap", so the action
									    has to stand on its own for them. */}
							{!isOwner &&
								canDownload &&
								(hasEdits && !data.isScreenshot ? (
									<VideoDownloadMenu
										videoId={data.id}
										hasEdits
										triggerLabel="Download"
										triggerClassName={clsx(
											HEADER_BUTTON_CLASS,
											"max-[374px]:w-10 max-[374px]:px-0",
											appButtonVariants({ variant: "secondary" }),
										)}
										trigger={
											<>
												<Icon icon={Download} size={14} aria-hidden />
												<span className="max-[374px]:hidden">Download</span>
											</>
										}
									/>
								) : (
									<AppButton
										variant="secondary"
										aria-label={downloadLabel}
										className={clsx(
											HEADER_BUTTON_CLASS,
											"max-[374px]:w-10 max-[374px]:px-0",
										)}
										disabled={isDownloading}
										onClick={() => download("current")}
									>
										<Icon icon={Download} size={16} className="text-fg-3" />
										<span className="max-[374px]:hidden">
											Download
											{data.isScreenshot && (
												<span className="max-sm:hidden"> image</span>
											)}
										</span>
									</AppButton>
								))}
							{renderShareButton(
								clsx(HEADER_BUTTON_CLASS, "flex-1 sm:flex-none"),
							)}
							<div className="flex-1 min-w-max sm:flex-none">
								{renderCopyLinkControl()}
							</div>
						</div>
					</div>
				) : (
					<div className="flex gap-2 items-center ml-auto min-w-0 sm:gap-4">
						{showSignedOutNav
							? renderViewerMenu()
							: canDownload && (
									<AppButton
										variant="secondary"
										aria-label={downloadLabel}
										className={clsx(
											HEADER_BUTTON_CLASS,
											"max-sm:w-10 max-sm:px-0",
										)}
										disabled={isDownloading}
										onClick={() => download("current")}
									>
										<Icon icon={Download} size={16} className="text-fg-3" />
										<span className="max-sm:hidden">{downloadLabel}</span>
									</AppButton>
								)}
						{data.public && renderShareButton(HEADER_BUTTON_CLASS, true)}
						{showSignedOutNav && renderSignedOutAuth()}
					</div>
				)}
			</div>
			{upgradeModalMounted && (
				<UpgradeModal
					open={upgradeModalOpen}
					onOpenChange={setUpgradeModalOpen}
					organizationId={data.orgId ?? undefined}
				/>
			)}
		</>
	);
};

/**
 * Suspends on the count alone, inside the meta line, so the rest of the header
 * paints immediately. A failed lookup resolves to null and simply says nothing
 * rather than taking the header down with it.
 */
function ViewCount({ views }: { views: MaybePromise<number | null> }) {
	const count = views instanceof Promise ? use(views) : views;
	if (count === null || count === undefined) return null;
	return <>{` · ${count} ${count === 1 ? "view" : "views"}`}</>;
}
