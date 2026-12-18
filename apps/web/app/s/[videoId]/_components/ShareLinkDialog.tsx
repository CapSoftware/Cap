"use client";

import {
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import clsx from "clsx";
import { useExpiryNow } from "hooks/use-expiry-now";
import { Check, Clock, CodeXml, Link2, Lock } from "lucide-react";
import {
	type KeyboardEvent,
	useCallback,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";
import {
	DEFAULT_EMBED_TOGGLES,
	EmbedOptionsFields,
	embedTogglesToOptions,
} from "@/components/embed/EmbedOptionsFields";
import {
	FacebookIcon,
	GoogleIcon,
	LinkedInIcon,
	XIcon,
} from "@/components/icons/Social";
import { buildEmbedCode } from "@/lib/embed-code";
import {
	formatExpiryBadge,
	formatExpiryDateTime,
	isExpiryUrgent,
	type LinkExpiryAction,
} from "@/lib/link-expiry";
import {
	type ShareTargetId,
	shareTargetHref,
	socialShareUrl,
} from "@/lib/social-share";
import {
	copyRichVideoLink,
	videoPreviewImageUrl,
} from "@/lib/video-share-clipboard";
import { usePublicEnv } from "@/utils/public-env";
import { useOptionalPlayback } from "./playback/PlaybackContext";
import { formatClock } from "./timeline/timeline-format";

type ShareTab = "social" | "embed";

/**
 * Order matters: it's the order people actually reach for, not alphabetical.
 * Each icon carries its own sizing because the brand marks have wildly
 * different amounts of padding baked into their viewBoxes. The dialog is
 * already titled Share, so targets show the bare name and keep the full
 * action as their accessible name.
 */
const SHARE_TARGETS: {
	id: ShareTargetId;
	name: string;
	label: string;
	Icon: (props: { className?: string }) => React.JSX.Element;
	iconClassName: string;
}[] = [
	{
		id: "linkedin",
		name: "LinkedIn",
		label: "Share on LinkedIn",
		Icon: LinkedInIcon,
		iconClassName: "size-[22px]",
	},
	{
		id: "x",
		name: "X",
		label: "Share on X",
		Icon: XIcon,
		iconClassName: "size-[18px] text-fg-1",
	},
	{
		id: "facebook",
		name: "Facebook",
		label: "Share on Facebook",
		Icon: FacebookIcon,
		iconClassName: "size-[22px]",
	},
	{
		id: "gmail",
		name: "Gmail",
		label: "Share in Gmail",
		Icon: GoogleIcon,
		iconClassName: "size-5",
	},
];

const TABS: { id: ShareTab; label: string }[] = [
	{ id: "social", label: "Link" },
	{ id: "embed", label: "Embed" },
];

/**
 * Where the video is *right now*, for the "share at this moment" option.
 * Prefers the playback store (already tracking the element) and falls back to
 * the DOM so the dialog still works in trees without a provider.
 */
const readCurrentTime = (currentTime: number | undefined): number => {
	const fromStore = currentTime ?? document.querySelector("video")?.currentTime;
	return Number.isFinite(fromStore) && (fromStore as number) > 0
		? Math.floor(fromStore as number)
		: 0;
};

export const ShareLinkDialog = ({
	open,
	onOpenChange,
	videoId,
	videoTitle,
	shareUrl,
	isPublic,
	canManageAccess = false,
	onManageAccess,
	linkExpiresAt = null,
	linkExpiryAction = null,
	onManageExpiry,
	ownerIsPro = false,
	isScreenshot = false,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	videoId: string;
	videoTitle: string;
	/** Custom-domain aware share link, without any query string. */
	shareUrl: string;
	isPublic: boolean;
	canManageAccess?: boolean;
	onManageAccess?: () => void;
	linkExpiresAt?: Date | string | null;
	linkExpiryAction?: LinkExpiryAction | null;
	onManageExpiry?: () => void;
	ownerIsPro?: boolean;
	/** Screenshots can't be embedded and have no playhead to share from. */
	isScreenshot?: boolean;
}) => {
	const { webUrl } = usePublicEnv();
	const playback = useOptionalPlayback();
	const [selectedTab, setTab] = useState<ShareTab>("social");
	const [withTimestamp, setWithTimestamp] = useState(false);
	const [startTime, setStartTime] = useState(0);
	const [copied, setCopied] = useState(false);
	const [embedToggles, setEmbedToggles] = useState(DEFAULT_EMBED_TOGGLES);
	const tab: ShareTab = isScreenshot ? "social" : selectedTab;
	const tabsId = useId();
	const tabRefs = useRef<Partial<Record<ShareTab, HTMLButtonElement | null>>>(
		{},
	);
	const tabId = (id: ShareTab) => `${tabsId}-tab-${id}`;
	const panelId = `${tabsId}-panel`;

	const handleTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
		const index = TABS.findIndex(({ id }) => id === tab);
		let next: ShareTab | undefined;
		if (event.key === "ArrowRight") next = TABS[(index + 1) % TABS.length]?.id;
		else if (event.key === "ArrowLeft")
			next = TABS[(index - 1 + TABS.length) % TABS.length]?.id;
		else if (event.key === "Home") next = TABS[0]?.id;
		else if (event.key === "End") next = TABS[TABS.length - 1]?.id;
		if (!next) return;
		event.preventDefault();
		setTab(next);
		tabRefs.current[next]?.focus();
	};

	// The offset is sampled once, when the dialog opens. Subscribing would
	// re-render the dialog at frame rate while the video plays on behind it, and
	// a label that ticks while you're reading it is worse than one that doesn't.
	useEffect(() => {
		if (!open) return;
		setStartTime(
			isScreenshot ? 0 : readCurrentTime(playback?.getCurrentTime()),
		);
		setTab("social");
		setWithTimestamp(false);
		setCopied(false);
		setEmbedToggles(DEFAULT_EMBED_TOGGLES);
	}, [open, playback, isScreenshot]);

	useEffect(() => {
		if (!copied) return;
		const timer = setTimeout(() => setCopied(false), 2000);
		return () => clearTimeout(timer);
	}, [copied]);

	const canShareFromTime = !isScreenshot && startTime > 0;
	const timestamp = canShareFromTime && withTimestamp ? startTime : null;
	const expiryNow = useExpiryNow(Boolean(open && linkExpiresAt));
	const expiryBadge = formatExpiryBadge(
		linkExpiresAt,
		linkExpiryAction,
		expiryNow,
	);
	const expiryDateLabel = linkExpiresAt
		? formatExpiryDateTime(linkExpiresAt, expiryNow)
		: "";
	const expiryUrgent = isExpiryUrgent(linkExpiresAt, expiryNow);
	const handleManageExpiry = onManageExpiry ?? onManageAccess;

	const targetUrl = useMemo(
		() => socialShareUrl({ url: shareUrl, timestamp }),
		[shareUrl, timestamp],
	);
	const displayUrl = targetUrl.replace(/^https?:\/\//, "");

	const embedCode = useMemo(
		() =>
			buildEmbedCode({
				webUrl,
				videoId,
				startTime: timestamp,
				options: embedTogglesToOptions({
					...embedToggles,
					showBranding: ownerIsPro ? embedToggles.showBranding : true,
				}),
			}),
		[webUrl, videoId, timestamp, embedToggles, ownerIsPro],
	);

	const handleCopy = useCallback(async () => {
		try {
			if (tab === "embed") {
				await navigator.clipboard.writeText(embedCode);
			} else {
				await copyRichVideoLink({
					url: targetUrl,
					title: videoTitle || "Cap Recording",
					previewImageUrl: videoPreviewImageUrl(webUrl, videoId),
				});
			}
			setCopied(true);
		} catch {
			toast.error(
				tab === "embed"
					? "Couldn't copy the embed code. Try again."
					: "Couldn't copy the link. Try again.",
			);
		}
	}, [tab, embedCode, targetUrl, videoTitle, webUrl, videoId]);

	const startAtControl = canShareFromTime && (
		<label className="flex w-fit min-h-8 cursor-pointer items-center gap-2 text-ui text-fg-2 select-none max-sm:min-h-10">
			<input
				type="checkbox"
				checked={withTimestamp}
				onChange={(event) => setWithTimestamp(event.target.checked)}
				className="peer sr-only"
			/>
			<span
				aria-hidden
				className={clsx(
					"flex size-4 shrink-0 items-center justify-center rounded border transition-colors duration-150 ease-snap",
					"peer-focus-visible:outline peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-app-accent",
					withTimestamp
						? "border-app-accent-fill bg-app-accent-fill text-white"
						: "border-app-line-strong bg-app-surface",
				)}
			>
				{withTimestamp && <Check className="size-3" strokeWidth={3} />}
			</span>
			Start at {formatClock(startTime)}
		</label>
	);

	const copyButton = (
		<AppButton
			variant="primary"
			onClick={handleCopy}
			className="shrink-0 max-sm:h-10"
		>
			{copied ? (
				<Check className="size-4" strokeWidth={1.5} aria-hidden />
			) : tab === "embed" ? (
				<CodeXml className="size-4" strokeWidth={1.5} aria-hidden />
			) : (
				<Link2 className="size-4" strokeWidth={1.5} aria-hidden />
			)}
			{copied ? "Copied" : tab === "embed" ? "Copy embed code" : "Copy link"}
		</AppButton>
	);

	return (
		<Dialog open={open} onOpenChange={onOpenChange}>
			<DialogContent
				aria-describedby={undefined}
				// Hangs from a fixed top edge on wider screens, so switching tabs
				// grows the dialog downwards instead of moving its header.
				className="max-w-md sm:top-[max(1rem,12vh)] sm:translate-y-0"
			>
				<DialogHeader>
					<DialogTitle>
						{isScreenshot ? "Share screenshot" : "Share"}
					</DialogTitle>
				</DialogHeader>

				{!isScreenshot && (
					<div
						role="tablist"
						aria-label="Share options"
						className="flex gap-4 px-5 border-b border-app-line"
					>
						{TABS.map(({ id, label }) => {
							const active = tab === id;
							return (
								<button
									key={id}
									ref={(node) => {
										tabRefs.current[id] = node;
									}}
									type="button"
									role="tab"
									id={tabId(id)}
									aria-selected={active}
									aria-controls={panelId}
									tabIndex={active ? 0 : -1}
									onClick={() => setTab(id)}
									onKeyDown={handleTabKeyDown}
									className={clsx(
										"relative px-1 h-10 font-medium rounded-md transition-colors duration-150 text-ui focus-ring",
										active ? "text-fg-1" : "text-fg-2 hover:text-fg-1",
									)}
								>
									{label}
									{active && (
										<span className="absolute inset-x-1 -bottom-px h-0.5 rounded-full bg-fg-1" />
									)}
								</button>
							);
						})}
					</div>
				)}

				<div
					className="p-5"
					{...(isScreenshot
						? {}
						: {
								role: "tabpanel",
								id: panelId,
								"aria-labelledby": tabId(tab),
							})}
				>
					{tab === "social" ? (
						<div className="flex flex-col divide-y divide-app-line">
							<section className="flex flex-col gap-2 pb-5">
								<div className="flex gap-2 items-center">
									<p
										title={targetUrl}
										className="flex flex-1 items-center px-3 h-8 min-w-0 rounded-lg border border-app-line-strong bg-app-surface text-ui text-fg-2 max-sm:h-10"
									>
										<span className="truncate select-all">{displayUrl}</span>
									</p>
									{copyButton}
								</div>
								{startAtControl}
								{!isPublic && (
									<div className="flex gap-2 items-center min-h-8">
										<Lock
											className="size-3.5 shrink-0 text-fg-3"
											strokeWidth={1.5}
											aria-hidden
										/>
										<p className="flex-1 min-w-0 text-caption text-fg-2">
											Only people with access can watch.
										</p>
										{canManageAccess && onManageAccess && (
											<AppButton
												variant="ghost"
												size="sm"
												className="hit -mr-2.5"
												onClick={onManageAccess}
											>
												Change access
											</AppButton>
										)}
									</div>
								)}
								{expiryBadge ? (
									<div className="flex gap-2 items-center min-h-8">
										<Clock
											className={clsx(
												"size-3.5 shrink-0",
												linkExpiryAction === "delete"
													? "text-app-danger-text"
													: expiryUrgent
														? "text-amber-11"
														: "text-fg-3",
											)}
											strokeWidth={1.5}
											aria-hidden
										/>
										<p
											className={clsx(
												"flex-1 min-w-0 truncate tabular-nums text-caption",
												linkExpiryAction === "delete"
													? "text-app-danger-text"
													: "text-fg-2",
											)}
										>
											{expiryBadge}
											{expiryDateLabel ? ` · ${expiryDateLabel}` : ""}
										</p>
										{canManageAccess && handleManageExpiry && (
											<AppButton
												variant="ghost"
												size="sm"
												className="hit -mr-2.5"
												onClick={handleManageExpiry}
											>
												Edit
											</AppButton>
										)}
									</div>
								) : (
									canManageAccess &&
									handleManageExpiry && (
										<div className="flex gap-2 items-center min-h-8">
											<Clock
												className="size-3.5 shrink-0 text-fg-3"
												strokeWidth={1.5}
												aria-hidden
											/>
											<p className="flex-1 min-w-0 text-caption text-fg-2">
												Link does not expire.
											</p>
											<AppButton
												variant="ghost"
												size="sm"
												className="hit -mr-2.5"
												onClick={handleManageExpiry}
											>
												Auto-expire
											</AppButton>
										</div>
									)
								)}
							</section>
							<section className="pt-5">
								<h3 className="mb-2 font-medium text-ui text-fg-1">Post to</h3>
								<div className="grid grid-cols-4 gap-1 -mx-1">
									{SHARE_TARGETS.map(
										({ id, name, label, Icon, iconClassName }) => (
											<a
												key={id}
												href={shareTargetHref({
													target: id,
													url: targetUrl,
													title: videoTitle || "Cap Recording",
												})}
												target="_blank"
												rel="noopener noreferrer"
												aria-label={label}
												className="flex flex-col gap-2 items-center px-1 pt-3 pb-2.5 rounded-lg transition-colors duration-150 ease-snap hover:bg-app-hover focus-ring"
											>
												<span className="flex justify-center items-center size-6">
													<Icon className={iconClassName} />
												</span>
												<span className="max-w-full truncate text-caption text-fg-2">
													{name}
												</span>
											</a>
										),
									)}
								</div>
							</section>
						</div>
					) : (
						<div className="flex flex-col gap-4">
							<code className="block max-h-40 overflow-y-auto rounded-lg border border-app-line bg-app-sunken p-3 whitespace-pre-wrap font-mono text-caption text-fg-2 [overflow-wrap:anywhere]">
								{embedCode}
							</code>
							<EmbedOptionsFields
								value={embedToggles}
								onChange={setEmbedToggles}
								canHideBranding={ownerIsPro}
							/>
							{startAtControl}
							<p className="text-caption text-fg-2">
								Paste it anywhere HTML is allowed.
							</p>
						</div>
					)}
				</div>

				{tab === "embed" && (
					<DialogFooter>
						<AppButton variant="ghost" onClick={() => onOpenChange(false)}>
							Close
						</AppButton>
						{copyButton}
					</DialogFooter>
				)}
				<span className="sr-only" aria-live="polite">
					{copied
						? tab === "embed"
							? "Embed code copied"
							: "Link copied"
						: ""}
				</span>
			</DialogContent>
		</Dialog>
	);
};

export default ShareLinkDialog;
