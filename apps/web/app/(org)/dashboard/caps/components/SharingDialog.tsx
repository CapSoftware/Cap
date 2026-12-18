import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
	Switch,
} from "@cap/ui";
import type { SpaceRuleSource, ViewerSettingKey } from "@cap/web-backend";
import { type ImageUpload, Space, type Video } from "@cap/web-domain";
import { useMutation, useQuery } from "@tanstack/react-query";
import clsx from "clsx";
import { Check, Copy, LoaderCircle, Lock, Search, X } from "lucide-react";
import { useRouter } from "next/navigation";
import {
	forwardRef,
	type KeyboardEvent,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { shareCap } from "@/actions/caps/share";
import { setVideoLinkExpiry } from "@/actions/videos/link-expiry";
import {
	removeVideoPassword,
	setVideoPassword,
} from "@/actions/videos/password";
import {
	getVideoViewerGrants,
	inviteVideoViewer,
	revokeVideoViewer,
} from "@/actions/videos/viewer-invites";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import type { Spaces } from "@/app/(org)/dashboard/dashboard-data";
import type { CurrentUser } from "@/app/Layout/AuthContext";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import {
	DEFAULT_EMBED_TOGGLES,
	EmbedOptionsFields,
	embedTogglesToOptions,
} from "@/components/embed/EmbedOptionsFields";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { getClientErrorMessage } from "@/lib/client-error-message";
import { buildEmbedCode } from "@/lib/embed-code";
import {
	formatExpiryCountdownLong,
	isExpiryDue,
	LINK_EXPIRY_PRESETS,
	type LinkExpiryAction,
	type LinkExpiryPresetId,
	matchPresetForDate,
	normalizeExpiryDate,
	parseDateTimeLocalValue,
	toDateTimeLocalValue,
	validateLinkExpiryInput,
} from "@/lib/link-expiry";
import { videoShareUrl } from "@/lib/video-share-url";
import { usePublicEnv } from "@/utils/public-env";
import { LinkExpirySection } from "./LinkExpirySection";

interface SharingDialogProps {
	isOpen: boolean;
	onClose: () => void;
	capId: Video.VideoId;
	capName: string;
	sharedSpaces: {
		id: string;
		name: string;
		iconUrl?: string | null;
		organizationId: string;
		isOrg?: boolean;
		settings?: Partial<Record<ViewerSettingKey, boolean>> | null;
		hasPassword?: boolean;
	}[];
	onSharingUpdated: (updatedSharedSpaces: string[]) => void;
	isPublic?: boolean;
	spacesData?: Spaces[] | null;
	hasPassword?: boolean;
	allowedEmailDomain?: string | null;
	allowLinkOverride?: boolean;
	linkOpenToAnyone?: boolean;
	inheritedPasswordSources?: SpaceRuleSource[];
	onPasswordUpdated?: (protectedStatus: boolean) => void;
	linkExpiresAt?: Date | string | null;
	linkExpiryAction?: LinkExpiryAction | null;
	linkExpiredAt?: Date | string | null;
	onLinkExpiryUpdated?: (next: {
		linkExpiresAt: Date | null;
		linkExpiryAction: LinkExpiryAction | null;
	}) => void;
	focusExpiry?: boolean;
	user?: CurrentUser | null;
	onUpgradeRequest?: (open: boolean) => void;
	shareUrl?: string;
	/** "access" edits who can watch only, for surfaces that copy and embed elsewhere. */
	mode?: "full" | "access";
}

type SharingSave = {
	capId: Video.VideoId;
	spaceIds: string[];
	public: boolean;
	linkAccess?: "anyone" | "restricted";
	passwordEnabled: boolean;
	passwordValue: string;
	shareChanged: boolean;
	expiryChanged: boolean;
	expiryEnabled: boolean;
	expiryExpiresAt: Date | null;
	expiryAction: LinkExpiryAction | null;
};

const tabs = ["Share", "Embed"] as const;
type Tab = (typeof tabs)[number];

export const SharingDialog: React.FC<SharingDialogProps> = ({
	isOpen,
	onClose,
	capId,
	capName,
	sharedSpaces,
	onSharingUpdated,
	isPublic = false,
	spacesData: propSpacesData = null,
	hasPassword = false,
	allowedEmailDomain: propAllowedEmailDomain,
	allowLinkOverride: propAllowLinkOverride,
	linkOpenToAnyone = false,
	inheritedPasswordSources = [],
	onPasswordUpdated,
	linkExpiresAt = null,
	linkExpiryAction = null,
	linkExpiredAt = null,
	onLinkExpiryUpdated,
	focusExpiry = false,
	user: propUser,
	onUpgradeRequest: propOnUpgradeRequest,
	shareUrl: propShareUrl,
	mode = "full",
}) => {
	const accessOnly = mode === "access";
	const {
		spacesData: contextSpacesData,
		user: contextUser,
		setUpgradeModalOpen,
		activeOrganization,
		organizationSettings,
	} = useDashboardContext() ?? {};
	const spacesData = propSpacesData || contextSpacesData;
	const user = propUser ?? contextUser;
	const onUpgradeRequest = propOnUpgradeRequest ?? setUpgradeModalOpen;
	const allowedEmailDomain =
		propAllowedEmailDomain ??
		activeOrganization?.organization.allowedEmailDomain;
	const canOverrideLink =
		Boolean(allowedEmailDomain?.trim()) &&
		(propAllowLinkOverride ??
			organizationSettings?.allowPublicLinkOverride === true);
	const [selectedSpaces, setSelectedSpaces] = useState<Set<string>>(new Set());
	const [searchTerm, setSearchTerm] = useState("");
	const [initialSelectedSpaces, setInitialSelectedSpaces] = useState<
		Set<string>
	>(new Set());
	const [publicToggle, setPublicToggle] = useState(isPublic);
	const [initialPublicState, setInitialPublicState] = useState(isPublic);
	const [linkAnyone, setLinkAnyone] = useState(linkOpenToAnyone);
	const linkAccessChanged =
		publicToggle && canOverrideLink && linkAnyone !== linkOpenToAnyone;
	const linkRestricted =
		Boolean(allowedEmailDomain?.trim()) && !(canOverrideLink && linkAnyone);
	const [passwordEnabled, setPasswordEnabled] = useState(hasPassword);
	const [passwordValue, setPasswordValue] = useState("");
	const [initialPasswordEnabled, setInitialPasswordEnabled] =
		useState(hasPassword);
	const savedExpiresAt = useMemo(
		() => normalizeExpiryDate(linkExpiresAt),
		[linkExpiresAt],
	);
	const savedExpiredAt = useMemo(
		() => normalizeExpiryDate(linkExpiredAt),
		[linkExpiredAt],
	);
	const savedExpiryAction = linkExpiryAction ?? null;
	const savedHasExpiry = Boolean(savedExpiresAt && savedExpiryAction);
	const isPendingDelete = Boolean(
		savedHasExpiry &&
			savedExpiryAction === "delete" &&
			savedExpiresAt &&
			isExpiryDue(savedExpiresAt),
	);
	const [expiryEnabled, setExpiryEnabled] = useState(savedHasExpiry);
	const [initialExpiryEnabled, setInitialExpiryEnabled] =
		useState(savedHasExpiry);
	const [expiryExpiresAt, setExpiryExpiresAt] = useState<Date | null>(
		savedHasExpiry ? savedExpiresAt : null,
	);
	const [initialExpiryMs, setInitialExpiryMs] = useState<number | null>(
		savedHasExpiry && savedExpiresAt ? savedExpiresAt.getTime() : null,
	);
	const [expiryAction, setExpiryAction] = useState<LinkExpiryAction>(
		savedExpiryAction ?? (isPublic ? "private" : "archive"),
	);
	const [initialExpiryAction, setInitialExpiryAction] =
		useState<LinkExpiryAction | null>(
			savedHasExpiry ? savedExpiryAction : null,
		);
	const [expiryPreset, setExpiryPreset] = useState<
		LinkExpiryPresetId | "custom"
	>(savedHasExpiry ? (matchPresetForDate(savedExpiresAt) ?? "custom") : "7d");
	const [expiryCustomValue, setExpiryCustomValue] = useState(
		savedHasExpiry && savedExpiresAt
			? toDateTimeLocalValue(savedExpiresAt)
			: "",
	);
	const [expiryPresetPicked, setExpiryPresetPicked] = useState(false);
	const expirySectionRef = useRef<HTMLElement>(null);
	const [activeTab, setActiveTab] = useState<Tab>("Share");
	const [viewerEmail, setViewerEmail] = useState("");
	const [confirmDiscard, setConfirmDiscard] = useState(false);
	const saveButtonRef = useRef<HTMLButtonElement>(null);
	const tabRefs = useRef<Partial<Record<Tab, HTMLButtonElement | null>>>({});
	const ids = useId();
	const tabId = (tab: Tab) => `${ids}-tab-${tab}`;
	const panelId = `${ids}-panel`;
	const router = useRouter();
	const { webUrl } = usePublicEnv();
	const shareUrl =
		propShareUrl ??
		videoShareUrl(webUrl, capId, activeOrganization?.organization);
	const viewerGrants = useQuery({
		queryKey: ["video-viewer-grants", capId],
		queryFn: () => getVideoViewerGrants(capId),
		enabled: isOpen,
	});
	const inviteViewer = useMutation({
		mutationFn: () => inviteVideoViewer(capId, viewerEmail),
		onSuccess: async (result) => {
			if (!result.success) {
				toast.error(result.error);
				return;
			}
			await viewerGrants.refetch();
			router.refresh();
			setViewerEmail("");
			if (result.alreadyAdded) {
				toast.info("This viewer already has access");
			} else if (result.emailSent) {
				toast.success("Viewer invited");
			} else {
				toast.warning(
					"Access added, but the invitation email was not sent. Copy the link to share it.",
				);
			}
		},
		onError: (error) => {
			toast.error(getClientErrorMessage(error, "Failed to invite viewer"));
		},
	});
	const revokeViewer = useMutation({
		mutationFn: (email: string) => revokeVideoViewer(capId, email),
		onSuccess: async () => {
			await viewerGrants.refetch();
			router.refresh();
			toast.success("Viewer access removed");
		},
		onError: () => toast.error("Failed to remove viewer access"),
	});
	const copyShareUrl = async () => {
		try {
			await navigator.clipboard.writeText(shareUrl);
			toast.success("Link copied");
		} catch {
			toast.error("Failed to copy link");
		}
	};

	// Everything the save needs travels in the variables, so the toast and
	// onSharingUpdated describe what was sent, not what is on screen now.
	const updateSharing = useMutation({
		mutationFn: async (vars: SharingSave) => {
			let shareCommitted = false;
			if (vars.shareChanged || !vars.expiryChanged) {
				const result = await shareCap({
					capId: vars.capId,
					spaceIds: vars.spaceIds.map((id) => Space.SpaceId.make(id)),
					public: vars.public,
					...(vars.linkAccess ? { linkAccess: vars.linkAccess } : {}),
				});

				if (!result.success) {
					throw new Error(result.error || "Failed to update sharing settings");
				}
				shareCommitted = true;
			}

			if (vars.passwordEnabled && vars.passwordValue.trim()) {
				const pwResult = await setVideoPassword(vars.capId, vars.passwordValue);
				if (!pwResult.success) {
					throw new Error(pwResult.error || "Failed to set password");
				}
			} else if (!vars.passwordEnabled && initialPasswordEnabled) {
				const pwResult = await removeVideoPassword(vars.capId);
				if (!pwResult.success) {
					throw new Error(pwResult.error || "Failed to remove password");
				}
			}

			let savedExpiry: {
				linkExpiresAt: Date | null;
				linkExpiryAction: LinkExpiryAction | null;
			} | null = null;

			if (vars.expiryChanged) {
				const revertShareIfNeeded = async () => {
					if (!shareCommitted || !vars.shareChanged || !vars.expiryEnabled) {
						return { reverted: false, revertFailed: false };
					}
					try {
						const revertResult = await shareCap({
							capId: vars.capId,
							spaceIds: Array.from(initialSelectedSpaces).map((id) =>
								Space.SpaceId.make(id),
							),
							public: initialPublicState,
							...(vars.linkAccess
								? {
										linkAccess: linkOpenToAnyone ? "anyone" : "restricted",
									}
								: {}),
						});
						return {
							reverted: revertResult.success,
							revertFailed: !revertResult.success,
						};
					} catch {
						return { reverted: false, revertFailed: true };
					}
				};

				let expiryResult: Awaited<ReturnType<typeof setVideoLinkExpiry>>;
				try {
					expiryResult = await setVideoLinkExpiry({
						videoId: vars.capId,
						expiresAt:
							vars.expiryEnabled && vars.expiryExpiresAt
								? vars.expiryExpiresAt.toISOString()
								: null,
						action: vars.expiryEnabled ? vars.expiryAction : null,
					});
				} catch (error) {
					const rollback = await revertShareIfNeeded();
					if (rollback.revertFailed) {
						throw new Error(
							"Failed to save link expiration and could not revert sharing changes. Check sharing settings now.",
						);
					}
					if (rollback.reverted) {
						throw new Error(
							"Failed to save link expiration. Sharing changes were not applied.",
						);
					}
					throw error;
				}
				if (!expiryResult.success) {
					const rollback = await revertShareIfNeeded();
					if (rollback.revertFailed) {
						throw new Error(
							`${expiryResult.error || "Failed to update link expiration"} Sharing changes could not be reverted automatically.`,
						);
					}
					if (rollback.reverted) {
						throw new Error(
							`${expiryResult.error || "Failed to update link expiration"} Sharing changes were not applied.`,
						);
					}
					throw new Error(
						expiryResult.error || "Failed to update link expiration",
					);
				}
				savedExpiry = {
					linkExpiresAt: expiryResult.linkExpiresAt
						? new Date(expiryResult.linkExpiresAt)
						: null,
					linkExpiryAction: expiryResult.linkExpiryAction,
				};
			}

			return { savedExpiry };
		},
		onSuccess: (data, vars) => {
			const newSelectedSpaces = vars.spaceIds;
			const initialSpaces = Array.from(initialSelectedSpaces);

			const addedSpaceIds = newSelectedSpaces.filter(
				(id) => !initialSpaces.includes(id),
			);
			const removedSpaceIds = initialSpaces.filter(
				(id) => !newSelectedSpaces.includes(id),
			);

			const visibilityChanged = vars.public !== initialPublicState;
			const publicChanged = visibilityChanged || Boolean(vars.linkAccess);
			const passwordChanged =
				vars.passwordEnabled !== initialPasswordEnabled ||
				(vars.passwordEnabled && vars.passwordValue.trim().length > 0);
			const expiryChanged = vars.expiryChanged;

			if (passwordChanged) {
				onPasswordUpdated?.(vars.passwordEnabled);
			}
			if (data?.savedExpiry) {
				onLinkExpiryUpdated?.(data.savedExpiry);
			}

			if (
				expiryChanged &&
				!publicChanged &&
				addedSpaceIds.length === 0 &&
				removedSpaceIds.length === 0 &&
				!passwordChanged
			) {
				if (
					!vars.expiryEnabled ||
					!vars.expiryExpiresAt ||
					!vars.expiryAction
				) {
					toast.success("Link expiration removed");
				} else {
					const countdown = formatExpiryCountdownLong(vars.expiryExpiresAt);
					const prefix =
						vars.expiryAction === "delete"
							? "Cap will delete"
							: vars.expiryAction === "archive"
								? "Cap will archive"
								: "Link will become private";
					toast.success(`${prefix} ${countdown}`);
				}
			} else if (
				publicChanged &&
				addedSpaceIds.length === 0 &&
				removedSpaceIds.length === 0 &&
				!passwordChanged &&
				!expiryChanged
			) {
				toast.success(
					visibilityChanged
						? vars.public
							? "Video is now public"
							: "Video is now private"
						: vars.linkAccess === "anyone"
							? "Anyone with the link can now view"
							: "Link limited to matching emails",
				);
			} else if (
				passwordChanged &&
				!publicChanged &&
				addedSpaceIds.length === 0 &&
				removedSpaceIds.length === 0 &&
				!expiryChanged
			) {
				toast.success(
					vars.passwordEnabled
						? "Password protection enabled"
						: "Password protection removed",
				);
			} else if (
				addedSpaceIds.length === 1 &&
				removedSpaceIds.length === 0 &&
				!publicChanged &&
				!passwordChanged &&
				!expiryChanged
			) {
				toast.success(`Shared to ${getSpaceName(addedSpaceIds[0] as string)}`);
			} else if (
				removedSpaceIds.length === 1 &&
				addedSpaceIds.length === 0 &&
				!publicChanged &&
				!passwordChanged &&
				!expiryChanged
			) {
				toast.success(
					`Unshared from ${getSpaceName(removedSpaceIds[0] as string)}`,
				);
			} else if (
				addedSpaceIds.length > 0 &&
				removedSpaceIds.length === 0 &&
				!publicChanged &&
				!passwordChanged &&
				!expiryChanged
			) {
				toast.success(`Shared to ${addedSpaceIds.length} spaces`);
			} else if (
				removedSpaceIds.length > 0 &&
				addedSpaceIds.length === 0 &&
				!publicChanged &&
				!passwordChanged &&
				!expiryChanged
			) {
				toast.success(`Unshared from ${removedSpaceIds.length} spaces`);
			} else {
				toast.success("Sharing settings updated");
			}
			onSharingUpdated(newSelectedSpaces);
			onClose();
		},
		onError: (error, vars) => {
			if (vars.shareChanged) {
				router.refresh();
			}
			toast.error(
				getClientErrorMessage(error, "Failed to update sharing settings"),
			);
		},
	});

	const getSpaceName = (id: string) => {
		const space = spacesData?.find((space) => space.id === id);
		return space?.name || `Space ${id}`;
	};

	const handlePasswordToggle = (checked: boolean) => {
		if (checked && user && !user.isPro) {
			onUpgradeRequest?.(true);
			return;
		}
		setPasswordEnabled(checked);
		if (!checked) {
			setPasswordValue("");
		}
	};

	// Reset to the saved settings once each time the dialog opens. Inviting or
	// removing a viewer refreshes the page, which hands in a new sharedSpaces
	// array; resetting on that would drop the edits the user has not saved.
	const initializedForOpen = useRef(false);
	useEffect(() => {
		if (!isOpen) {
			initializedForOpen.current = false;
			return;
		}
		if (sharedSpaces && !initializedForOpen.current) {
			initializedForOpen.current = true;
			const spaceIds = new Set(sharedSpaces.map((space) => space.id));
			setSelectedSpaces(spaceIds);
			setInitialSelectedSpaces(spaceIds);
			setPublicToggle(isPublic);
			setInitialPublicState(isPublic);
			setLinkAnyone(linkOpenToAnyone);
			setPasswordEnabled(hasPassword);
			setPasswordValue("");
			setInitialPasswordEnabled(hasPassword);
			setExpiryEnabled(savedHasExpiry);
			setInitialExpiryEnabled(savedHasExpiry);
			setExpiryExpiresAt(savedHasExpiry ? savedExpiresAt : null);
			setInitialExpiryMs(
				savedHasExpiry && savedExpiresAt ? savedExpiresAt.getTime() : null,
			);
			setExpiryAction(savedExpiryAction ?? (isPublic ? "private" : "archive"));
			setInitialExpiryAction(savedHasExpiry ? savedExpiryAction : null);
			setExpiryPreset(
				savedHasExpiry
					? (matchPresetForDate(savedExpiresAt) ?? "custom")
					: "7d",
			);
			setExpiryCustomValue(
				savedHasExpiry && savedExpiresAt
					? toDateTimeLocalValue(savedExpiresAt)
					: "",
			);
			setExpiryPresetPicked(false);
			setSearchTerm("");
			setViewerEmail("");
			setActiveTab("Share");
			setConfirmDiscard(false);
		}
	}, [
		isOpen,
		sharedSpaces,
		isPublic,
		linkOpenToAnyone,
		hasPassword,
		savedHasExpiry,
		savedExpiresAt,
		savedExpiryAction,
	]);

	useEffect(() => {
		if (!isOpen || !focusExpiry) return;
		setActiveTab("Share");
		const frame = requestAnimationFrame(() => {
			expirySectionRef.current?.scrollIntoView({
				behavior: "smooth",
				block: "center",
			});
			expirySectionRef.current
				?.querySelector<HTMLButtonElement>('[role="switch"]')
				?.focus();
		});
		return () => cancelAnimationFrame(frame);
	}, [isOpen, focusExpiry]);

	const handleExpiryEnabledChange = (checked: boolean) => {
		if (isPendingDelete) return;
		setExpiryEnabled(checked);
		if (!checked) return;
		if (!expiryExpiresAt || isExpiryDue(expiryExpiresAt)) {
			const defaultPreset =
				LINK_EXPIRY_PRESETS.find((preset) => preset.id === "7d") ??
				LINK_EXPIRY_PRESETS[0];
			if (defaultPreset) {
				const nextDate = new Date(Date.now() + defaultPreset.durationMs);
				setExpiryPreset(defaultPreset.id);
				setExpiryPresetPicked(true);
				setExpiryExpiresAt(nextDate);
				setExpiryCustomValue(toDateTimeLocalValue(nextDate));
			}
		}
		if (!publicToggle && expiryAction === "private") {
			setExpiryAction("archive");
		}
	};

	const handleSelectExpiryPreset = (
		nextPreset: LinkExpiryPresetId | "custom",
	) => {
		setExpiryPreset(nextPreset);
		if (nextPreset === "custom") {
			setExpiryPresetPicked(false);
			if (!expiryCustomValue) {
				const seed =
					expiryExpiresAt && !isExpiryDue(expiryExpiresAt)
						? expiryExpiresAt
						: new Date(Date.now() + 24 * 60 * 60 * 1000);
				setExpiryCustomValue(toDateTimeLocalValue(seed));
				setExpiryExpiresAt(seed);
			}
			return;
		}
		const match = LINK_EXPIRY_PRESETS.find(
			(preset) => preset.id === nextPreset,
		);
		if (!match) return;
		setExpiryPresetPicked(true);
		const nextDate = new Date(Date.now() + match.durationMs);
		setExpiryExpiresAt(nextDate);
		setExpiryCustomValue(toDateTimeLocalValue(nextDate));
	};

	const handleCustomExpiryChange = (value: string) => {
		setExpiryPresetPicked(false);
		setExpiryCustomValue(value);
		setExpiryExpiresAt(parseDateTimeLocalValue(value));
	};

	const shareDirty =
		publicToggle !== initialPublicState ||
		linkAccessChanged ||
		selectedSpaces.size !== initialSelectedSpaces.size ||
		[...selectedSpaces].some((id) => !initialSelectedSpaces.has(id));

	const expiryDirty =
		!isPendingDelete &&
		(expiryEnabled !== initialExpiryEnabled ||
			(expiryEnabled &&
				(expiryAction !== initialExpiryAction ||
					(expiryExpiresAt?.getTime() ?? null) !== initialExpiryMs)));

	const expiryValidation =
		expiryEnabled && expiryDirty && !isPendingDelete
			? validateLinkExpiryInput({
					expiresAt: expiryExpiresAt,
					action: expiryAction,
				})
			: null;
	const expiryValidationError =
		expiryValidation && !expiryValidation.ok ? expiryValidation.error : null;

	const isDirty =
		shareDirty ||
		passwordEnabled !== initialPasswordEnabled ||
		(passwordEnabled && passwordValue.trim().length > 0) ||
		expiryDirty;

	// Esc, the overlay and the close button ask before throwing away edits.
	// Asked once, a second Esc or outside click discards.
	const handleOpenChange = (open: boolean) => {
		if (open) return;
		if (isDirty && !confirmDiscard && !updateSharing.isPending) {
			setConfirmDiscard(true);
			return;
		}
		onClose();
	};

	const keepEditing = () => {
		setConfirmDiscard(false);
		requestAnimationFrame(() => saveButtonRef.current?.focus());
	};

	const handleSave = () => {
		if (updateSharing.isPending || !isDirty) return;
		if (passwordEnabled && !initialPasswordEnabled && !passwordValue.trim()) {
			toast.error("Please enter a password");
			return;
		}
		let resolvedExpiryExpiresAt = expiryExpiresAt;
		if (expiryDirty && expiryEnabled) {
			if (expiryPresetPicked && expiryPreset !== "custom") {
				const matchedPreset = LINK_EXPIRY_PRESETS.find(
					(candidate) => candidate.id === expiryPreset,
				);
				if (matchedPreset) {
					resolvedExpiryExpiresAt = new Date(
						Date.now() + matchedPreset.durationMs,
					);
				}
			}
			const validated = validateLinkExpiryInput({
				expiresAt: resolvedExpiryExpiresAt,
				action: expiryAction,
			});
			if (!validated.ok) {
				toast.error(validated.error);
				return;
			}
			if (validated.action === "private" && !publicToggle) {
				toast.error("Turn on link sharing before setting auto-private.");
				return;
			}
		}
		const linkAccess: SharingSave["linkAccess"] = linkAccessChanged
			? linkAnyone
				? "anyone"
				: "restricted"
			: undefined;
		updateSharing.mutate({
			capId,
			spaceIds: Array.from(selectedSpaces),
			public: publicToggle,
			linkAccess,
			passwordEnabled,
			passwordValue,
			shareChanged: shareDirty,
			expiryChanged: expiryDirty,
			expiryEnabled,
			expiryExpiresAt: resolvedExpiryExpiresAt,
			expiryAction: expiryEnabled ? expiryAction : null,
		});
	};

	const handleTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
		const index = tabs.indexOf(activeTab);
		let next: Tab | undefined;
		if (event.key === "ArrowRight") next = tabs[(index + 1) % tabs.length];
		else if (event.key === "ArrowLeft")
			next = tabs[(index - 1 + tabs.length) % tabs.length];
		else if (event.key === "Home") next = tabs[0];
		else if (event.key === "End") next = tabs[tabs.length - 1];
		if (!next) return;
		event.preventDefault();
		setActiveTab(next);
		tabRefs.current[next]?.focus();
	};

	const toggleSpace = (spaceId: string) => {
		setSelectedSpaces((prev) => {
			const newSet = new Set(prev);
			if (newSet.has(spaceId)) {
				newSet.delete(spaceId);
			} else {
				newSet.add(spaceId);
			}
			return newSet;
		});
	};

	const [embedToggles, setEmbedToggles] = useState(DEFAULT_EMBED_TOGGLES);
	const canHideEmbedBranding = Boolean(user?.isPro);
	const embedCode = useEmbedCode(
		capId,
		embedTogglesToOptions({
			...embedToggles,
			showBranding: canHideEmbedBranding ? embedToggles.showBranding : true,
		}),
	);

	const handleCopyEmbedCode = async () => {
		try {
			await navigator.clipboard.writeText(embedCode);
			toast.success("Embed code copied to clipboard");
		} catch (_error) {
			toast.error("Failed to copy embed code");
		}
	};

	// Separate organization entries from real spaces
	const organizationEntries =
		spacesData?.filter(
			(space) => space.id === space.organizationId && space.primary === true,
		) || [];

	const realSpaces =
		spacesData?.filter(
			(space) => !(space.id === space.organizationId && space.primary === true),
		) || [];

	const allShareableItems = [...organizationEntries, ...realSpaces];
	const selectedInheritedPasswordSources = [
		...inheritedPasswordSources.filter((source) =>
			selectedSpaces.has(source.id),
		),
		...sharedSpaces
			.filter((space) => selectedSpaces.has(space.id) && space.hasPassword)
			.map((space) => ({ id: space.id, name: space.name })),
		...allShareableItems
			.filter((space) => selectedSpaces.has(space.id) && space.hasPassword)
			.map((space) => ({ id: space.id, name: space.name })),
	].filter(
		(source, index, sources) =>
			sources.findIndex((item) => item.id === source.id) === index,
	);
	const inheritedPasswordLabel =
		selectedInheritedPasswordSources.length === 1
			? `Required by ${selectedInheritedPasswordSources[0]?.name}`
			: selectedInheritedPasswordSources.length > 1
				? `Required by ${selectedInheritedPasswordSources.length} spaces`
				: null;

	const filteredSpaces = searchTerm
		? allShareableItems.filter((space) =>
				space.name.toLowerCase().includes(searchTerm.toLowerCase()),
			)
		: allShareableItems;

	const hasEmailRule = Boolean(allowedEmailDomain?.trim());
	const matchingEmails = allowedEmailDomain?.trim().includes(",")
		? "emails"
		: "email";
	const accessOptions: { key: AccessKey; label: string; hint: string }[] = [
		...(!hasEmailRule || canOverrideLink
			? [
					{
						key: "anyone" as const,
						label: "Anyone with the link",
						hint: "Anyone on the internet with the link can view",
					},
				]
			: []),
		...(hasEmailRule
			? [
					{
						key: "matching" as const,
						label: "People with a matching email",
						hint: `Only users with matching ${matchingEmails} can view`,
					},
				]
			: []),
		{
			key: "private",
			label: "Only people with access",
			hint: "People you invite and members of the spaces below",
		},
	];
	const currentAccess: AccessKey = !publicToggle
		? "private"
		: linkRestricted
			? "matching"
			: "anyone";
	const accessRefs = useRef(new Map<AccessKey, HTMLButtonElement>());
	const selectAccess = (key: AccessKey) => {
		if (key === "private") {
			setPublicToggle(false);
			if (expiryEnabled && expiryAction === "private") {
				setExpiryEnabled(false);
			}
			return;
		}
		setPublicToggle(true);
		if (canOverrideLink) setLinkAnyone(key === "anyone");
	};

	const removingEmail = revokeViewer.isPending
		? revokeViewer.variables
		: undefined;

	return (
		<Dialog open={isOpen} onOpenChange={handleOpenChange}>
			<DialogContent
				className={clsx(
					"flex overflow-hidden flex-col p-0 w-[calc(100%-32px)] max-w-md",
					// The Share and Embed tabs keep one height so switching does not jump.
					accessOnly
						? "max-h-[min(720px,calc(100dvh-32px))]"
						: "h-[min(720px,calc(100dvh-32px))]",
				)}
			>
				<DialogHeader className="shrink-0">
					<DialogTitle>
						{accessOnly || activeTab === "Share" ? "Who can watch" : "Embed"}
					</DialogTitle>
					<DialogDescription
						title={capName}
						className="p-0 truncate text-caption text-fg-2"
					>
						{capName}
					</DialogDescription>
				</DialogHeader>

				{!accessOnly && (
					<div
						role="tablist"
						aria-label="Share options"
						className="flex gap-4 px-5 border-b shrink-0 border-app-line"
					>
						{tabs.map((tab) => (
							<button
								type="button"
								role="tab"
								key={tab}
								ref={(node) => {
									tabRefs.current[tab] = node;
								}}
								id={tabId(tab)}
								aria-selected={activeTab === tab}
								aria-controls={panelId}
								tabIndex={activeTab === tab ? 0 : -1}
								className={clsx(
									"relative px-1 h-10 font-medium rounded-md transition-colors duration-150 text-ui focus-ring",
									activeTab === tab ? "text-fg-1" : "text-fg-2 hover:text-fg-1",
								)}
								onClick={() => setActiveTab(tab)}
								onKeyDown={handleTabKeyDown}
							>
								{tab}
								{activeTab === tab && (
									<span className="absolute inset-x-1 -bottom-px h-0.5 rounded-full bg-fg-1" />
								)}
							</button>
						))}
					</div>
				)}

				{/* Going back into the form answers the discard prompt. */}
				{/* biome-ignore lint/a11y/noStaticElementInteractions: focus moving back into the form dismisses the discard prompt. */}
				<div
					className="overflow-y-auto flex-1 min-h-0 overscroll-contain"
					onFocus={() => setConfirmDiscard(false)}
				>
					{/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the label is only set when the role is tabpanel. */}
					<div
						role={accessOnly ? undefined : "tabpanel"}
						id={accessOnly ? undefined : panelId}
						aria-labelledby={accessOnly ? undefined : tabId(activeTab)}
						className="p-5"
					>
						{accessOnly || activeTab === "Share" ? (
							<fieldset
								disabled={updateSharing.isPending}
								className="flex flex-col [&>section~section]:border-t [&>section~section]:border-app-line"
							>
								<legend className="sr-only">Sharing settings</legend>
								<section className="pb-5">
									<div
										role="radiogroup"
										aria-label="Link access"
										className="flex flex-col gap-0.5 -mx-2.5"
										onKeyDown={(event) => {
											const step =
												event.key === "ArrowDown" || event.key === "ArrowRight"
													? 1
													: event.key === "ArrowUp" || event.key === "ArrowLeft"
														? -1
														: 0;
											if (!step) return;
											event.preventDefault();
											const index = accessOptions.findIndex(
												(option) => option.key === currentAccess,
											);
											const next =
												accessOptions[
													(index + step + accessOptions.length) %
														accessOptions.length
												];
											if (!next) return;
											selectAccess(next.key);
											accessRefs.current.get(next.key)?.focus();
										}}
									>
										{accessOptions.map((option) => (
											<AccessOption
												key={option.key}
												ref={(node) => {
													if (node) accessRefs.current.set(option.key, node);
													else accessRefs.current.delete(option.key);
												}}
												label={option.label}
												hint={option.hint}
												checked={currentAccess === option.key}
												onSelect={() => selectAccess(option.key)}
											/>
										))}
									</div>
								</section>

								<LinkExpirySection
									sectionRef={expirySectionRef}
									enabled={expiryEnabled}
									onEnabledChange={handleExpiryEnabledChange}
									preset={expiryPreset}
									onSelectPreset={handleSelectExpiryPreset}
									customValue={expiryCustomValue}
									onCustomValueChange={handleCustomExpiryChange}
									expiresAt={expiryExpiresAt}
									action={expiryAction}
									onActionChange={setExpiryAction}
									isPublic={publicToggle}
									previouslyExpiredAt={savedExpiredAt}
									pendingDelete={isPendingDelete}
									validationError={expiryValidationError}
								/>

								<section className="py-5">
									<div className="flex gap-2 justify-between items-center mb-2">
										<h3 className="font-medium text-ui text-fg-1">
											People with access
										</h3>
										{!accessOnly && (
											<AppButton
												size="sm"
												variant="ghost"
												className="-mr-2"
												onClick={copyShareUrl}
											>
												<Icon icon={Copy} size={14} />
												Copy link
											</AppButton>
										)}
									</div>
									<div className="flex gap-2">
										<Input
											className="flex-1 min-w-0"
											type="email"
											aria-label="Invite by email"
											placeholder="Email address"
											value={viewerEmail}
											disabled={inviteViewer.isPending}
											onChange={(event) => setViewerEmail(event.target.value)}
										/>
										<AppButton
											variant="secondary"
											className="h-9 shrink-0"
											disabled={
												inviteViewer.isPending ||
												!viewerEmail.trim() ||
												publicToggle !== initialPublicState
											}
											onClick={() => inviteViewer.mutate()}
										>
											{inviteViewer.isPending && (
												<Icon
													icon={LoaderCircle}
													size={14}
													className="animate-spin"
												/>
											)}
											Invite
										</AppButton>
									</div>
									{publicToggle !== initialPublicState && (
										<p className="mt-2 text-caption text-fg-2">
											Save the link access change before inviting viewers.
										</p>
									)}
									{viewerGrants.isError && (
										<p className="mt-2 text-caption text-app-danger-text">
											Could not load invited viewers.
										</p>
									)}
									{viewerGrants.data && viewerGrants.data.length > 0 && (
										<ul className="mt-2 -mx-2.5">
											{viewerGrants.data.map(({ email }) => (
												<li
													key={email}
													className="flex gap-2 items-center px-2.5 h-9 rounded-lg [@media(pointer:coarse)]:h-10"
												>
													<span
														className="flex-1 min-w-0 truncate text-ui text-fg-1"
														title={email}
													>
														{email}
													</span>
													<button
														type="button"
														aria-label={`Remove ${email}`}
														disabled={removingEmail === email}
														onClick={() => revokeViewer.mutate(email)}
														className="grid place-items-center -mr-1.5 rounded-md transition-colors duration-150 shrink-0 size-7 text-fg-3 hover:bg-app-hover hover:text-fg-1 focus-ring disabled:opacity-50 disabled:pointer-events-none [@media(pointer:coarse)]:size-10"
													>
														<Icon icon={X} size={14} />
													</button>
												</li>
											))}
										</ul>
									)}
								</section>

								<section className="py-5">
									<h3 className="mb-1 font-medium text-ui text-fg-1">Spaces</h3>
									<p className="mb-2 text-caption text-fg-2">
										Members of a selected space can watch it there.
									</p>
									{allShareableItems.length > SPACE_SEARCH_THRESHOLD && (
										<div className="relative mb-2">
											<Icon
												icon={Search}
												size={16}
												className="absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none text-fg-3"
											/>
											<Input
												type="text"
												placeholder="Search spaces"
												aria-label="Search spaces"
												value={searchTerm}
												className="pl-9"
												onChange={(e) => setSearchTerm(e.target.value)}
											/>
										</div>
									)}
									<div className="-mx-2.5">
										{filteredSpaces.length > 0 ? (
											filteredSpaces.map((space) => (
												<SpaceRow
													key={space.id}
													space={space}
													selected={selectedSpaces.has(space.id)}
													onToggle={() => toggleSpace(space.id)}
												/>
											))
										) : (
											<p className="px-2.5 py-3 text-ui text-fg-2">
												{allShareableItems.length > 0
													? "No spaces match your search"
													: "No spaces yet"}
											</p>
										)}
									</div>
								</section>

								<section className="pt-5">
									<ToggleRow
										title={
											inheritedPasswordLabel
												? "Add another password"
												: "Require a password"
										}
										description={
											passwordEnabled
												? inheritedPasswordLabel
													? "Viewers can use this password or a space password"
													: "Viewers must enter a password to view"
												: "Restrict access with a password"
										}
										checked={passwordEnabled}
										onCheckedChange={handlePasswordToggle}
									/>
									{inheritedPasswordLabel && (
										<p className="mt-1 text-caption text-fg-2">
											Already required: {inheritedPasswordLabel}
										</p>
									)}
									{passwordEnabled && (
										<div className="mt-3">
											<Input
												type="password"
												aria-label="Password"
												placeholder={
													initialPasswordEnabled
														? "Enter new password"
														: "Set a password"
												}
												value={passwordValue}
												onChange={(e) => setPasswordValue(e.target.value)}
											/>
											{initialPasswordEnabled && !passwordValue && (
												<p className="mt-1.5 text-caption text-fg-2">
													Leave blank to keep existing password
												</p>
											)}
										</div>
									)}
								</section>
							</fieldset>
						) : (
							<div className="space-y-4">
								<textarea
									readOnly
									rows={3}
									value={embedCode}
									aria-label="Embed code"
									onFocus={(e) => e.currentTarget.select()}
									className="block p-3 w-full font-mono break-words rounded-lg border resize-none border-app-line bg-app-sunken text-caption text-fg-2 focus-ring"
								/>
								<EmbedOptionsFields
									value={embedToggles}
									onChange={setEmbedToggles}
									canHideBranding={canHideEmbedBranding}
								/>
							</div>
						)}
					</div>
				</div>

				{confirmDiscard ? (
					// biome-ignore lint/a11y/useSemanticElements: DialogFooter renders its own element.
					<DialogFooter
						role="group"
						aria-labelledby={`${ids}-discard`}
						className="flex-row flex-wrap items-center shrink-0"
					>
						<p
							id={`${ids}-discard`}
							className="mr-auto font-medium text-ui text-fg-1"
						>
							Discard changes?
						</p>
						<AppButton
							variant="secondary"
							className="h-9"
							autoFocus
							onClick={keepEditing}
						>
							Keep editing
						</AppButton>
						<AppButton variant="danger" className="h-9" onClick={onClose}>
							Discard
						</AppButton>
					</DialogFooter>
				) : (
					<DialogFooter className="shrink-0">
						{accessOnly || activeTab === "Share" ? (
							<>
								<AppButton
									variant="secondary"
									className="h-9"
									onClick={onClose}
								>
									Cancel
								</AppButton>
								<AppButton
									ref={saveButtonRef}
									disabled={!isDirty || updateSharing.isPending}
									aria-busy={updateSharing.isPending || undefined}
									variant={
										expiryDirty && expiryEnabled && expiryAction === "delete"
											? "danger"
											: "primary"
									}
									className="h-9 aria-busy:pointer-events-none"
									onClick={handleSave}
								>
									{updateSharing.isPending && (
										<Icon
											icon={LoaderCircle}
											size={14}
											className="animate-spin"
										/>
									)}
									{expiryDirty && expiryEnabled && expiryAction === "delete"
										? "Schedule deletion"
										: "Save"}
								</AppButton>
							</>
						) : (
							<>
								<AppButton
									variant="secondary"
									className="h-9"
									onClick={onClose}
								>
									Close
								</AppButton>
								<AppButton
									variant="primary"
									className="h-9"
									onClick={handleCopyEmbedCode}
								>
									<Icon icon={Copy} size={14} />
									Copy embed code
								</AppButton>
							</>
						)}
					</DialogFooter>
				)}
			</DialogContent>
		</Dialog>
	);
};

const SPACE_SEARCH_THRESHOLD = 6;

type AccessKey = "anyone" | "matching" | "private";

// One radio of the link access group: a single tab stop (the checked one),
// arrow keys move the choice from the group.
const AccessOption = forwardRef<
	HTMLButtonElement,
	{
		label: string;
		hint: string;
		checked: boolean;
		onSelect: () => void;
	}
>(({ label, hint, checked, onSelect }, ref) => (
	// biome-ignore lint/a11y/useSemanticElements: a full-row button that acts as one radio of the group.
	<button
		ref={ref}
		type="button"
		role="radio"
		aria-checked={checked}
		tabIndex={checked ? 0 : -1}
		onClick={onSelect}
		className="flex gap-3 items-start px-2.5 py-2 w-full text-left rounded-lg transition-colors duration-150 hover:bg-app-hover focus-ring"
	>
		<span
			aria-hidden
			className={clsx(
				"grid place-items-center mt-px rounded-full border transition-colors duration-150 size-4 shrink-0",
				checked
					? "border-app-accent bg-app-accent"
					: "border-app-line-strong bg-app-surface",
			)}
		>
			{checked && <span className="bg-white rounded-full size-1.5" />}
		</span>
		<span className="min-w-0">
			<span className="block font-medium text-ui text-fg-1">{label}</span>
			<span className="block text-caption text-fg-2">{hint}</span>
		</span>
	</button>
));
AccessOption.displayName = "AccessOption";

// The whole row is the switch's label, so the title and caption are part of
// the target and name the switch.
const ToggleRow = ({
	title,
	description,
	ariaLabel,
	checked,
	onCheckedChange,
}: {
	title: string;
	description: string;
	ariaLabel?: string;
	checked: boolean;
	onCheckedChange: (checked: boolean) => void;
}) => {
	const id = useId();
	return (
		<label
			htmlFor={`${id}-switch`}
			className="flex gap-3 justify-between items-center cursor-pointer"
		>
			<span className="flex flex-col min-w-0">
				<span id={`${id}-title`} className="font-medium text-ui text-fg-1">
					{title}
				</span>
				<span id={`${id}-desc`} className="text-caption text-fg-2">
					{description}
				</span>
			</span>
			<Switch
				id={`${id}-switch`}
				aria-label={ariaLabel}
				aria-labelledby={ariaLabel ? undefined : `${id}-title`}
				aria-describedby={`${id}-desc`}
				checked={checked}
				onCheckedChange={onCheckedChange}
			/>
		</label>
	);
};

const SpaceRow = ({
	space,
	selected,
	onToggle,
}: {
	space: {
		id: string;
		name: string;
		iconUrl?: ImageUpload.ImageUrl | null;
		hasPassword?: boolean;
	};
	selected: boolean;
	onToggle: () => void;
}) => (
	// biome-ignore lint/a11y/useSemanticElements: a full-row toggle button that acts as a checkbox.
	<button
		type="button"
		role="checkbox"
		aria-checked={selected}
		title={space.name}
		onClick={onToggle}
		className="flex gap-3 items-center px-2.5 w-full h-9 text-left rounded-lg transition-colors duration-150 hover:bg-app-hover focus-ring [@media(pointer:coarse)]:h-10"
	>
		<span aria-hidden className="shrink-0">
			<SignedImageUrl
				image={space.iconUrl}
				name={space.name}
				letterClass="text-[11px]"
				className="dashboard-space-icon flex-shrink-0 size-5"
			/>
		</span>
		<span className="flex-1 min-w-0 truncate text-ui text-fg-1">
			{space.name}
		</span>
		{space.hasPassword && (
			<Icon
				icon={Lock}
				size={14}
				role="img"
				aria-hidden={false}
				aria-label="Password protected"
				className="shrink-0 text-fg-3"
			/>
		)}
		<span
			aria-hidden
			className={clsx(
				"flex justify-center items-center rounded border transition-colors duration-150 size-4 shrink-0",
				selected
					? "bg-app-accent border-app-accent"
					: "border-app-line-strong bg-app-surface",
			)}
		>
			{selected && <Check className="text-white" size={11} strokeWidth={3} />}
		</span>
	</button>
);

function useEmbedCode(
	capId: Video.VideoId,
	options: ReturnType<typeof embedTogglesToOptions>,
) {
	const publicEnv = usePublicEnv();
	const { showTitle, showOwner, showBranding, autoplay, muted } = options;

	return useMemo(
		() =>
			buildEmbedCode({
				webUrl: publicEnv.webUrl,
				videoId: capId,
				options: { showTitle, showOwner, showBranding, autoplay, muted },
			}),
		[
			publicEnv.webUrl,
			capId,
			showTitle,
			showOwner,
			showBranding,
			autoplay,
			muted,
		],
	);
}
