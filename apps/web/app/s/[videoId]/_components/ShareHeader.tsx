"use client";

import { buildEnv, NODE_ENV } from "@cap/env";
import {
	Button,
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
	Logo,
} from "@cap/ui";
import type { ViewerSettingKey } from "@cap/web-backend";
import { getCustomThumbnailMetadata } from "@cap/web-backend/src/Storage/custom-thumbnail";
import { faChartSimple } from "@fortawesome/free-solid-svg-icons/faChartSimple";
import { faChevronDown } from "@fortawesome/free-solid-svg-icons/faChevronDown";
import { faEllipsis } from "@fortawesome/free-solid-svg-icons/faEllipsis";
import { faGear } from "@fortawesome/free-solid-svg-icons/faGear";
import { faLock } from "@fortawesome/free-solid-svg-icons/faLock";
import { faShare } from "@fortawesome/free-solid-svg-icons/faShare";
import { faTrash } from "@fortawesome/free-solid-svg-icons/faTrash";
import { faUnlock } from "@fortawesome/free-solid-svg-icons/faUnlock";
import { skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import {
	Check,
	Clock,
	Copy,
	Download,
	FolderInput,
	Globe2,
	ImageIcon,
	Lock,
	MousePointer2,
	Pencil,
	Scissors,
	Users,
	X,
} from "lucide-react";
import dynamic from "next/dynamic";
import Image from "next/image";
import { useRouter } from "next/navigation";
import { Suspense, use, useEffect, useRef, useState } from "react";
import {
	hideShareableLinkCapLogo,
	selectShareableLinkBrandingOrganization,
} from "@/actions/organization/shareable-link-icon";
import { editTitle } from "@/actions/videos/edit-title";
import type { VideoStatusResult } from "@/actions/videos/get-status";
import { useDashboardContext } from "@/app/(org)/dashboard/DashboardContext";
import type { Spaces } from "@/app/(org)/dashboard/dashboard-data";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import { toast } from "@/components/lazy-toast";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { Tooltip } from "@/components/Tooltip";
import { getClientErrorMessage } from "@/lib/client-error-message";
import type { ShareDashboardDestination } from "@/lib/share-dashboard-destination";
import {
	copyRichVideoLink,
	videoPreviewImageUrl,
} from "@/lib/video-share-clipboard";
import { usePublicEnv } from "@/utils/public-env";
import { navigateWithTransition } from "@/utils/view-transition";
import type { SharePageBranding, VideoData } from "../types";
import { DashboardBackLink } from "./DashboardBackLink";
import { RelativeTime } from "./RelativeTime";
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
const MoveCapToOrganizationMenuItem = dynamic(
	() =>
		import(
			"@/components/move-cap-to-organization/MoveCapToOrganizationMenuItem"
		),
	{ ssr: false },
);
const MoveCapToOrganizationDialog = dynamic(
	() =>
		import("@/components/move-cap-to-organization/MoveCapToOrganizationDialog"),
	{ ssr: false },
);

/**
 * Where a signed-out viewer can go next. Three, not the full site nav: this
 * shares the row with the video's title and has to stay out of its way.
 */
const SIGNED_OUT_LINKS = [
	{ label: "Download", href: "/download" },
	{ label: "Blog", href: "/blog" },
	{ label: "Pricing", href: "/pricing" },
];

/**
 * Shared by the heading and the rename field. Renaming is meant to read as a
 * caret appearing in the title, so both have to render the same glyphs at the
 * same size on the same baseline — the line heights are spelled out because a
 * bare `h1` and a bare `input` each pick up a different one from the base layer.
 */
const TITLE_TEXT_CLASS =
	"text-xl leading-7 font-normal sm:text-2xl sm:leading-8";

const TITLE_PLACEHOLDER = "Cap title";

const ACTION_BAR_BUTTON_CLASS =
	"h-10 min-w-0 gap-1.5 rounded-full px-3 text-[13px] sm:h-8 sm:px-2.5 sm:text-xs";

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
	canMoveToFolder = false,
	hasEdits = false,
	views,
	dashboardDestination = null,
}: {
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
	canMoveToFolder?: boolean;
	hasEdits?: boolean;
	/**
	 * Shown to every viewer, not just the owner. The sidebar's analytics row is
	 * members-only, which left a shared link with no sense of reach at all.
	 * Resolves late and never blocks the header (see `ViewCount`).
	 */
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
	const [moveOrganizationDialogOpen, setMoveOrganizationDialogOpen] =
		useState(false);
	const [moveOrganizationDialogMounted, setMoveOrganizationDialogMounted] =
		useState(false);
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
	const [linkCopied, setLinkCopied] = useState(false);
	const [showCopyOptions, setShowCopyOptions] = useState(false);
	const [capturedTime, setCapturedTime] = useState(0);
	const [isHidingBranding, setIsHidingBranding] = useState(false);
	const [isOpeningBrandingSettings, setIsOpeningBrandingSettings] =
		useState(false);
	const titleInputRef = useRef<HTMLInputElement>(null);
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

	useEffect(() => {
		if (!showCopyOptions) return;
		// The control renders twice (full link on desktop, compact button below
		// it) with only one visible, so "outside" means outside either copy.
		const handler = (e: MouseEvent) => {
			if (
				e.target instanceof Element &&
				e.target.closest("[data-copy-link-control]")
			) {
				return;
			}
			setShowCopyOptions(false);
		};
		document.addEventListener("mousedown", handler);
		return () => document.removeEventListener("mousedown", handler);
	}, [showCopyOptions]);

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

	const resolvedTitle = videoStatus?.name ?? data.name;
	const effectivePasswordProtected =
		passwordProtected || Boolean(data.hasInheritedPassword);

	useEffect(() => {
		setPasswordProtected(Boolean(data.hasPassword));
	}, [data.hasPassword]);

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
		},
		[],
	);

	const startEditing = () => {
		setEditValue(displayTitle);
		setIsEditing(true);
	};

	/**
	 * Opening the field focuses and selects it — clicking a title is a request to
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

	const handleTitleKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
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

	const getDisplayLink = () => {
		if (
			(NODE_ENV === "development" || buildEnv.NEXT_PUBLIC_IS_CAP) &&
			customDomain &&
			domainVerified
		) {
			return `${customDomain}/s/${data.id}`;
		}
		return `${webUrl}/s/${data.id}`;
	};

	const formatTimestamp = (seconds: number): string => {
		const h = Math.floor(seconds / 3600);
		const m = Math.floor((seconds % 3600) / 60);
		const s = seconds % 60;
		if (h > 0)
			return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
		return `${m}:${String(s).padStart(2, "0")}`;
	};

	const copyShareLink = (url: string) =>
		copyRichVideoLink({
			url,
			title: displayTitle || "Cap Recording",
			previewImageUrl: videoPreviewImageUrl(webUrl, data.id),
		});

	const handleCopyClick = () => {
		const video = document.querySelector("video");
		const currentTime = video ? Math.floor(video.currentTime) : 0;

		if (currentTime > 3) {
			setCapturedTime(currentTime);
			setShowCopyOptions(true);
		} else {
			copyShareLink(getVideoLink());
			setLinkCopied(true);
			setTimeout(() => setLinkCopied(false), 2000);
		}
	};

	const handleCopyLink = (withTimestamp: boolean) => {
		const link = withTimestamp
			? `${getVideoLink()}?t=${capturedTime}`
			: getVideoLink();
		copyShareLink(link);
		setShowCopyOptions(false);
		setLinkCopied(true);
		setTimeout(() => setLinkCopied(false), 2000);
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
		if (!isOwner) {
			return (
				<span className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-full border border-gray-4 px-3 text-xs font-medium text-gray-11">
					<Users className="size-3.5 text-gray-10" aria-hidden />
					Shared with you
				</span>
			);
		}

		const AudienceIcon =
			audience.kind === "public"
				? Globe2
				: audience.kind === "spaces" || audience.kind === "people"
					? Users
					: Lock;

		return (
			<Tooltip content={audience.tooltip} position="bottom">
				<Button
					className="min-w-0 max-w-full gap-1.5 px-3"
					size="xs"
					variant="outline"
					aria-label={`Sharing: ${audience.label}. Click to manage access.`}
					onClick={() => setIsSharingDialogOpen(true)}
				>
					<AudienceIcon className="size-3.5 shrink-0 text-gray-11" />
					<span className="truncate">{audience.label}</span>
					<FontAwesomeIcon
						className="size-2.5 shrink-0 text-gray-10"
						icon={faChevronDown}
					/>
				</Button>
			</Tooltip>
		);
	};

	/**
	 * Distribution, next to the audience pill that says who it can reach. The
	 * pill answers "who can see this"; this answers "get it in front of them".
	 * Signed-out viewers get it too on a public Cap — passing a link on is the
	 * one thing they can usefully do here.
	 */
	const renderShareButton = (className?: string) => (
		<Button
			className={clsx("gap-1.5 px-3", className)}
			size="xs"
			variant="blue"
			aria-label="Share this Cap"
			onClick={openShareLinkDialog}
			onPointerEnter={() => {
				void importShareLinkDialog();
			}}
			onFocus={() => {
				void importShareLinkDialog();
			}}
		>
			<FontAwesomeIcon className="size-3" icon={faShare} />
			Share
		</Button>
	);

	const renderCopyLinkControl = (variant: "link" | "button") => (
		<div
			className={clsx("relative", variant === "button" && "min-w-0")}
			data-copy-link-control
		>
			{variant === "link" ? (
				<Button
					variant="white"
					className="max-w-full px-3"
					onClick={handleCopyClick}
				>
					<span className="max-w-96 truncate">{getDisplayLink()}</span>
					{linkCopied ? (
						<Check className="ml-2 w-4 h-4 svgpathanimation" />
					) : (
						<Copy className="ml-2 w-4 h-4" />
					)}
				</Button>
			) : (
				<Button
					variant="gray"
					size="xs"
					className={clsx(ACTION_BAR_BUTTON_CLASS, "w-full")}
					aria-label="Copy link"
					onClick={handleCopyClick}
				>
					{linkCopied ? (
						<Check className="size-3.5 shrink-0 svgpathanimation" />
					) : (
						<Copy className="size-3.5 shrink-0" />
					)}
					<span className="truncate">
						{linkCopied ? "Copied" : "Copy link"}
					</span>
				</Button>
			)}
			{showCopyOptions && (
				<div
					className={clsx(
						"absolute top-full z-50 mt-1 min-w-full w-max overflow-hidden rounded-lg border border-gray-6 bg-white shadow-lg",
						variant === "link" ? "right-0" : "left-1/2 -translate-x-1/2",
					)}
				>
					<button
						type="button"
						className="flex w-full items-center gap-2 px-3 py-2 text-sm text-gray-12 transition-colors hover:bg-gray-3"
						onClick={() => handleCopyLink(false)}
					>
						<Copy className="w-3.5 h-3.5 shrink-0" />
						Copy link
					</button>
					<button
						type="button"
						className="flex w-full items-center gap-2 px-3 py-2 text-sm text-gray-12 transition-colors hover:bg-gray-3"
						onClick={() => handleCopyLink(true)}
					>
						<Clock className="w-3.5 h-3.5 shrink-0" />
						Copy link at {formatTimestamp(capturedTime)}
					</button>
				</div>
			)}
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

	const handleHideBranding = async () => {
		if (!user?.isPro) {
			setUpgradeModalOpen(true);
			return;
		}

		setIsHidingBranding(true);

		try {
			await hideShareableLinkCapLogo(data.orgId);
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
	const renderSignedOutNav = () => {
		if (user !== null || branding?.type !== "cap") return null;

		return (
			<nav
				aria-label="Cap"
				className="flex shrink-0 flex-wrap items-center justify-end gap-x-5 gap-y-2"
			>
				<div className="hidden items-center gap-5 md:flex">
					{SIGNED_OUT_LINKS.map((link) => (
						<a
							key={link.href}
							href={`${link.href}?ref=video_${data.id}`}
							className="text-[13px] text-gray-10 transition-colors hover:text-gray-12"
						>
							{link.label}
						</a>
					))}
				</div>
				<div className="flex items-center gap-3">
					<a
						href="/login"
						className="text-[13px] text-gray-11 transition-colors hover:text-gray-12"
					>
						Log in
					</a>
					<Button
						variant="dark"
						size="xs"
						href={`/signup?ref=video_${data.id}`}
						className="h-8 rounded-full px-3 text-xs"
					>
						Get Cap free
					</Button>
				</div>
			</nav>
		);
	};

	const renderBranding = () => {
		if (!branding) return null;

		return (
			<div className="group relative inline-flex shrink-0 items-center">
				{canManageSharePageBranding && (
					<div className="pointer-events-none absolute left-0 top-full z-10 pt-1 opacity-0 transition-opacity group-hover:pointer-events-auto group-hover:opacity-100 group-focus-within:pointer-events-auto group-focus-within:opacity-100">
						<div className="flex items-center gap-1 rounded-full border border-gray-5 bg-white p-1 shadow-sm">
							<Button
								variant="gray"
								size="xs"
								aria-label="Edit shareable link branding"
								className="h-7 gap-1 whitespace-nowrap rounded-full px-2 text-[11px]"
								disabled={isOpeningBrandingSettings}
								onClick={handleEditBranding}
							>
								<Pencil className="size-3.5 text-gray-12" />
								Change logo
							</Button>
							{branding.type === "cap" && (
								<Button
									variant="gray"
									size="xs"
									aria-label="Hide Cap logo"
									className="h-7 gap-1 whitespace-nowrap rounded-full px-2 text-[11px]"
									disabled={isHidingBranding}
									onClick={handleHideBranding}
								>
									<X className="size-3.5 text-gray-12" />
									Remove
								</Button>
							)}
						</div>
					</div>
				)}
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
				) : (
					<a
						target="_blank"
						rel="noreferrer"
						href={`/?ref=video_${data.id}`}
						className="inline-flex h-11 items-center"
					>
						<Logo className="h-7 w-auto" />
					</a>
				)}
			</div>
		);
	};

	return (
		<>
			{userIsOwnerAndNotPro && (
				<div className="flex sticky flex-col sm:flex-row inset-x-0 top-0 z-10 gap-4 justify-center items-center px-3 py-2 mx-auto w-[calc(100%-20px)] max-w-fit rounded-b-xl border bg-gray-4 border-gray-6">
					<p className="text-center text-gray-12">
						Shareable links are limited to 5 mins on the free plan.
					</p>
					<Button
						type="button"
						onClick={() => setUpgradeModalOpen(true)}
						size="sm"
						variant="blue"
					>
						Upgrade to Cap Pro
					</Button>
				</div>
			)}
			{sharingDialogMounted && (
				<SharingDialog
					isOpen={isSharingDialogOpen}
					onClose={() => setIsSharingDialogOpen(false)}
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
					user={user}
					onUpgradeRequest={setUpgradeModalOpen}
					shareUrl={getVideoLink()}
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
						setIsSharingDialogOpen(true);
					}}
					ownerIsPro={data.owner.isPro}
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
					{moveOrganizationDialogMounted && (
						<MoveCapToOrganizationDialog
							open={moveOrganizationDialogOpen}
							onOpenChange={setMoveOrganizationDialogOpen}
							videoId={data.id}
							hasInheritedPassword={Boolean(data.hasInheritedPassword)}
							onMoved={refresh}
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
			{/* Sits in the page bar above both panes, so the spacing is the bar's
			    own padding rather than a top margin against the video. */}
			<div
				className={clsx(
					"pb-4",
					dashboardDestination || (isOwner && canMoveToFolder)
						? "pt-2"
						: "pt-4",
				)}
			>
				{(dashboardDestination || (isOwner && canMoveToFolder)) && (
					<div className="flex flex-wrap gap-1 items-center -ml-1.5 mb-1.5 min-w-0">
						{dashboardDestination && (
							<DashboardBackLink destination={dashboardDestination} />
						)}
						{isOwner && canMoveToFolder && (
							<button
								type="button"
								onClick={() => {
									setMoveDialogMounted(true);
									setMoveDialogOpen(true);
								}}
								className="inline-flex gap-1.5 items-center px-3 h-8 text-[13px] rounded-full border transition-colors border-gray-4 bg-gray-1 text-gray-11 hover:border-gray-6 hover:bg-gray-3 hover:text-gray-12 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-9"
							>
								<FolderInput className="size-3.5 shrink-0" aria-hidden />
								Move to folder or space
							</button>
						)}
					</div>
				)}
				<div className="flex flex-col gap-4">
					<div className="flex flex-col gap-4 lg:flex-row lg:items-center lg:justify-between">
						{/* The title takes the row's slack rather than splitting it with
						    the link button: `justify-between` on two shrinkable items had
						    both of them truncating at once, so the title ran out of room
						    while there was still empty header to its right. */}
						<div className="flex min-w-0 items-center gap-3 lg:min-w-[400px] lg:flex-1">
							{renderBranding()}
							{branding && <div className="h-7 w-px shrink-0 bg-gray-6" />}
							<div className="min-w-0 flex-1">
								{/*
								 * Heading and rename field are the same box: same width, same
								 * type, same position, so opening the field changes nothing on
								 * screen but the caret.
								 *
								 * The box is as wide as the words and no wider, and it grows as
								 * you type until it runs out of header — `minmax(0, max-content)`
								 * is what caps it there, and the hidden sizer is what gives it
								 * its width. The field can't size itself: an input is 20
								 * characters wide whatever it holds, which is what collapsed the
								 * title into a stub the moment you clicked it.
								 *
								 * The negative margins let the surface behind the text breathe
								 * without moving the text off the header's alignment.
								 */}
								<div
									className={clsx(
										"relative -ml-2 -my-1 inline-grid min-w-0 max-w-full grid-cols-[minmax(0,max-content)] items-center rounded-lg px-2 py-1 align-middle ring-1 ring-transparent transition duration-150",
										isEditing
											? "bg-gray-1 ring-blue-500/50"
											: isOwner &&
													"cursor-text hover:bg-gray-3 has-[:focus-visible]:bg-gray-3 has-[:focus-visible]:ring-blue-500/50",
									)}
								>
									<span
										aria-hidden
										className={clsx(
											TITLE_TEXT_CLASS,
											"invisible col-start-1 row-start-1 overflow-hidden whitespace-pre",
										)}
									>
										{(isEditing ? editValue : displayTitle) ||
											TITLE_PLACEHOLDER}
									</span>
									{isEditing ? (
										<input
											ref={titleInputRef}
											value={editValue}
											// Sized by the grid track, not by this — but the browser's
											// 20-character default would otherwise be the track's floor
											// and short titles would get a box far wider than the word.
											size={1}
											maxLength={255}
											spellCheck={false}
											autoComplete="off"
											aria-label="Cap title"
											placeholder={TITLE_PLACEHOLDER}
											onChange={(e) => setEditValue(e.target.value)}
											onBlur={handleTitleBlur}
											onKeyDown={handleTitleKeyDown}
											className={clsx(
												TITLE_TEXT_CLASS,
												"col-start-1 row-start-1 w-full min-w-0 border-0 bg-transparent p-0 outline-none placeholder:text-gray-9",
											)}
										/>
									) : (
										<h1
											className={clsx(
												TITLE_TEXT_CLASS,
												"col-start-1 row-start-1 min-w-0 truncate",
											)}
										>
											{isOwner ? (
												<button
													ref={titleButtonRef}
													type="button"
													// `leading-[inherit]`: the base layer gives every bare
													// button a 1.5rem line height, which would leave the
													// heading stubbier than the field and bump the text
													// every time you clicked it.
													className="block w-full cursor-text truncate text-left leading-[inherit] outline-none"
													onClick={startEditing}
												>
													{displayTitle}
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
							</div>
						</div>
						{user !== null && (
							// Holds its own width so the title, not this, absorbs what the
							// row has left over. Its own link label already truncates.
							<div className="hidden lg:block lg:shrink-0">
								<div className="flex gap-2 items-center">
									{(data.hasPassword || data.hasInheritedPassword) && (
										<FontAwesomeIcon
											className="text-amber-600 size-4"
											icon={faLock}
										/>
									)}
									{renderCopyLinkControl("link")}
								</div>
								{userIsOwnerAndNotPro && (
									<button
										type="button"
										className="flex items-center mt-2 mb-3 text-sm text-gray-400 duration-200 cursor-pointer hover:text-blue-500"
										onClick={() => setUpgradeModalOpen(true)}
									>
										<Globe2 className="mr-1 w-4 h-4" />
										Connect a custom domain
									</button>
								)}
							</div>
						)}
						{renderSignedOutNav()}
					</div>
					<div className="flex flex-col gap-3 lg:flex-row lg:items-center">
						<div className="flex min-w-0 items-center justify-between gap-3 lg:justify-start lg:gap-5">
							<div className="flex min-w-0 items-center gap-2">
								{data.name && (
									<SignedImageUrl
										name={data.name}
										image={data.owner.image}
										className="size-8 shrink-0"
										letterClass="text-base"
									/>
								)}
								<div className="flex min-w-0 flex-col text-left">
									<p className="truncate text-sm text-gray-12">
										{data.owner.name}
									</p>
									<p className="truncate text-xs text-gray-10">
										<RelativeTime date={data.createdAt} format={fromNow} />
										{views !== undefined && (
											<Suspense fallback={null}>
												<ViewCount views={views} />
											</Suspense>
										)}
									</p>
								</div>
							</div>
							{user !== null ? (
								<div className="flex min-w-0 max-w-[60%] justify-end lg:max-w-xs">
									{renderSharedStatus()}
								</div>
							) : canDownload ? (
								<div className="flex shrink-0 items-center gap-2">
									<Button
										variant="gray"
										size="xs"
										className="gap-1.5 px-3"
										disabled={isDownloading}
										onClick={() => download("current")}
									>
										<Download className="size-3.5 text-gray-12" />
										Download
									</Button>
									{data.public && renderShareButton()}
								</div>
							) : (
								data.public && renderShareButton("shrink-0")
							)}
						</div>
						{user !== null && (
							<div className="grid auto-cols-fr grid-flow-col gap-2 sm:flex sm:items-center lg:flex-1">
								{renderShareButton(ACTION_BAR_BUTTON_CLASS)}
								<div className="min-w-0 lg:hidden">
									{renderCopyLinkControl("button")}
								</div>
								<div className="contents sm:ml-auto sm:flex sm:items-center sm:gap-2">
									{isOwner && (
										<>
											{canEditVideo && (
												<Button
													variant="gray"
													size="xs"
													className={clsx(
														ACTION_BAR_BUTTON_CLASS,
														"hidden sm:flex",
													)}
													onClick={handleEditVideo}
												>
													<Scissors className="size-3.5 text-gray-12" />
													Edit video
												</Button>
											)}
											<Button
												variant="gray"
												size="xs"
												className={clsx(
													ACTION_BAR_BUTTON_CLASS,
													"hidden sm:flex",
												)}
												onClick={() => {
													push(`/dashboard/analytics?capId=${data.id}`);
												}}
											>
												<FontAwesomeIcon
													className="size-3.5 text-gray-12"
													icon={faChartSimple}
												/>
												View analytics
											</Button>
											<DropdownMenu modal={false}>
												<DropdownMenuTrigger asChild>
													<Button
														variant="dark"
														size="xs"
														aria-label="Manage Cap"
														className={clsx(ACTION_BAR_BUTTON_CLASS, "sm:px-3")}
													>
														<FontAwesomeIcon
															className="size-3.5 shrink-0"
															icon={faEllipsis}
														/>
														<span className="truncate sm:hidden">Manage</span>
														<span className="hidden sm:inline">Manage Cap</span>
													</Button>
												</DropdownMenuTrigger>
												<DropdownMenuContent
													align="end"
													sideOffset={6}
													className="min-w-56"
												>
													{/* The header buttons phones don't show. Hidden from
												    `sm` up so nothing is offered twice. Share and copy
												    link keep their own buttons at every width. */}
													{canEditVideo && (
														<DropdownMenuItem
															onClick={handleEditVideo}
															className="flex items-center gap-2 rounded-lg sm:hidden"
														>
															<Scissors className="size-3.5" />
															<p className="text-sm text-gray-12">Edit video</p>
														</DropdownMenuItem>
													)}
													<DropdownMenuItem
														onClick={() => {
															push(`/dashboard/analytics?capId=${data.id}`);
														}}
														className="flex items-center gap-2 rounded-lg sm:hidden"
													>
														<FontAwesomeIcon
															className="size-3"
															icon={faChartSimple}
														/>
														<p className="text-sm text-gray-12">
															View analytics
														</p>
													</DropdownMenuItem>
													<DropdownMenuSeparator className="sm:hidden" />
													<DropdownMenuItem
														onClick={() => setIsSharingDialogOpen(true)}
														className="flex items-center gap-2 rounded-lg"
													>
														<FontAwesomeIcon
															className="size-3"
															icon={faShare}
														/>
														<p className="text-sm text-gray-12">
															Sharing & access
														</p>
													</DropdownMenuItem>
													{canMoveToFolder && (
														<DropdownMenuItem
															onClick={() => {
																setMoveDialogMounted(true);
																setMoveDialogOpen(true);
															}}
															className="flex items-center gap-2 rounded-lg"
														>
															<FolderInput className="size-3" />
															<p className="text-sm text-gray-12">
																Move or add to space
															</p>
														</DropdownMenuItem>
													)}
													<MoveCapToOrganizationMenuItem
														videoId={data.id}
														onSelect={() => {
															setMoveOrganizationDialogMounted(true);
															setMoveOrganizationDialogOpen(true);
														}}
													/>
													<DropdownMenuItem
														onClick={() => setIsSettingsDialogOpen(true)}
														className="flex items-center gap-2 rounded-lg"
													>
														<FontAwesomeIcon className="size-3" icon={faGear} />
														<p className="text-sm text-gray-12">
															Video settings
														</p>
													</DropdownMenuItem>
													<DropdownMenuItem
														onClick={() => {
															if (!data.owner.isPro) setUpgradeModalOpen(true);
															else setIsCtaDialogOpen(true);
														}}
														className="flex items-center gap-2 rounded-lg"
													>
														<MousePointer2 className="size-3.5" />
														<p className="text-sm text-gray-12">
															{data.callToAction
																? "Edit call to action"
																: "Add call to action"}
														</p>
														{!data.owner.isPro ? (
															<span className="ml-auto pl-3 text-xs text-gray-10">
																Pro
															</span>
														) : data.callToActionSource === "workspace" ? (
															<span className="ml-auto pl-3 text-xs text-gray-10">
																Default
															</span>
														) : data.callToAction ? (
															<span className="ml-auto pl-3 text-xs text-gray-10">
																On
															</span>
														) : data.callToActionSource === "off" &&
															data.workspaceCallToAction ? (
															<span className="ml-auto pl-3 text-xs text-gray-10">
																Off
															</span>
														) : null}
													</DropdownMenuItem>
													{!data.isScreenshot && (
														<DropdownMenuItem
															onClick={() => setIsThumbnailDialogOpen(true)}
															className="flex items-center gap-2 rounded-lg"
														>
															<ImageIcon className="size-3.5" />
															<p className="text-sm text-gray-12">Thumbnail</p>
															{customThumbnail && (
																<span className="ml-auto pl-3 text-xs text-gray-10">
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
														<FontAwesomeIcon
															className="size-3"
															icon={
																effectivePasswordProtected ? faLock : faUnlock
															}
														/>
														<p className="text-sm text-gray-12">
															{passwordProtected
																? "Edit password"
																: "Add password"}
														</p>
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
																<Download className="size-3.5" />
																<p className="text-sm text-gray-12">
																	{hasEdits
																		? "Download current video"
																		: "Download video"}
																</p>
															</DropdownMenuItem>
															{hasEdits && (
																<DropdownMenuItem
																	onClick={() => download("original")}
																	disabled={isDownloading}
																	className="flex items-center gap-2 rounded-lg"
																>
																	<Download className="size-3.5" />
																	<p className="text-sm text-gray-12">
																		Download original video
																	</p>
																</DropdownMenuItem>
															)}
														</>
													)}
													<DropdownMenuSeparator />
													<DropdownMenuItem
														onClick={() => setIsDeleteDialogOpen(true)}
														className="flex items-center gap-2 rounded-lg text-red-500 focus:text-red-600"
													>
														<FontAwesomeIcon
															className="size-3"
															icon={faTrash}
														/>
														<p className="text-sm text-inherit">Delete Cap</p>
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
										(hasEdits ? (
											<VideoDownloadMenu
												videoId={data.id}
												hasEdits
												triggerLabel="Download"
												triggerClassName={clsx(
													ACTION_BAR_BUTTON_CLASS,
													"flex items-center justify-center border border-gray-5 bg-gray-3 text-gray-12 transition hover:bg-gray-6",
												)}
												trigger={
													<>
														<Download className="size-3.5" aria-hidden />
														Download
													</>
												}
											/>
										) : (
											<Button
												variant="gray"
												size="xs"
												className={ACTION_BAR_BUTTON_CLASS}
												disabled={isDownloading}
												onClick={() => download("current")}
											>
												<Download className="size-3.5 text-gray-12" />
												Download
											</Button>
										))}
								</div>
							</div>
						)}
					</div>
				</div>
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
