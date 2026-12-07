"use client";

import { Dialog, DialogContent, DialogTitle } from "@cap/ui";
import clsx from "clsx";
import { Check, CodeXml, Link2, Lock, Megaphone, X } from "lucide-react";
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
 * already titled Share, so tiles show the bare name and keep the full action
 * as their accessible name.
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
		iconClassName: "size-[18px]",
	},
	{
		id: "x",
		name: "X",
		label: "Share on X",
		Icon: XIcon,
		iconClassName: "size-[14px] text-fg-1",
	},
	{
		id: "facebook",
		name: "Facebook",
		label: "Share on Facebook",
		Icon: FacebookIcon,
		iconClassName: "size-[18px]",
	},
	{
		id: "gmail",
		name: "Gmail",
		label: "Share in Gmail",
		Icon: GoogleIcon,
		iconClassName: "size-4",
	},
];

const TABS: { id: ShareTab; label: string; Icon: typeof Megaphone }[] = [
	{ id: "social", label: "Social", Icon: Megaphone },
	{ id: "embed", label: "Embed", Icon: CodeXml },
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

	return (
		<Dialog open={open} onOpenChange={onOpenChange}>
			<DialogContent
				hideCloseButton
				aria-describedby={undefined}
				// Hangs from a fixed top edge on wider screens, so switching tabs
				// grows the dialog downwards instead of moving its header.
				className="max-w-[30rem] sm:top-[max(1rem,12vh)] sm:translate-y-0"
			>
				<div className="flex flex-wrap items-center gap-3 px-5 pt-4 pb-4">
					<DialogTitle className="flex-1 font-medium text-title-sm text-fg-1">
						{isScreenshot ? "Share screenshot" : "Share"}
					</DialogTitle>
					{!isScreenshot && (
						<div
							role="tablist"
							aria-label="Share options"
							className="flex items-center gap-0.5 p-0.5 rounded-lg bg-app-sunken max-[359px]:order-last max-[359px]:w-full"
						>
							{TABS.map(({ id, label, Icon }) => {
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
											"hit flex items-center justify-center gap-1.5 h-7 rounded-md px-2.5 text-ui font-medium transition-[background-color,color,box-shadow] duration-150 ease-snap focus-ring max-sm:h-10 max-[359px]:flex-1",
											active
												? "bg-app-surface text-fg-1 shadow-app-xs"
												: "text-fg-2 hover:text-fg-1",
										)}
									>
										<Icon className="size-3.5" strokeWidth={1.5} aria-hidden />
										{label}
									</button>
								);
							})}
						</div>
					)}
					<button
						type="button"
						onClick={() => onOpenChange(false)}
						aria-label="Close"
						className="flex justify-center items-center rounded-lg transition-colors duration-150 ease-snap size-8 text-fg-2 hover:bg-app-hover hover:text-fg-1 focus-ring max-sm:size-10"
					>
						<X className="size-4" strokeWidth={1.5} aria-hidden />
					</button>
				</div>

				<div
					className="px-5 pb-5"
					{...(isScreenshot
						? {}
						: {
								role: "tabpanel",
								id: panelId,
								"aria-labelledby": tabId(tab),
							})}
				>
					{!isPublic && (
						<div className="mb-3 flex items-center gap-2.5 rounded-lg border border-app-line bg-app-sunken px-3 py-2.5">
							<Lock
								className="size-4 shrink-0 text-fg-2"
								strokeWidth={1.5}
								aria-hidden
							/>
							<p className="min-w-0 flex-1 text-ui text-fg-2">
								Only people with access can watch. Others will be asked to sign
								in.
							</p>
							{canManageAccess && onManageAccess && (
								<AppButton
									variant="ghost"
									size="sm"
									className="hit ml-auto"
									onClick={onManageAccess}
								>
									Change access
								</AppButton>
							)}
						</div>
					)}

					{tab === "social" ? (
						<div className="grid grid-cols-2 gap-2 max-[359px]:grid-cols-1">
							{SHARE_TARGETS.map(({ id, name, label, Icon, iconClassName }) => (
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
									className="group/target flex items-center gap-3 h-14 rounded-xl border border-app-line bg-app-surface px-3 transition-[background-color,border-color] duration-150 ease-snap hover:border-app-line-strong hover:bg-app-hover focus-ring"
								>
									<span className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-app-sunken transition-colors duration-150 ease-snap group-hover/target:bg-app-surface">
										<Icon className={iconClassName} />
									</span>
									<span className="min-w-0 truncate text-ui font-medium text-fg-1">
										{name}
									</span>
								</a>
							))}
						</div>
					) : (
						<div className="flex flex-col gap-3">
							<div className="rounded-lg border border-app-line bg-app-sunken p-3">
								<code className="block max-h-40 overflow-y-auto whitespace-pre-wrap font-mono text-caption leading-relaxed text-fg-2 [overflow-wrap:anywhere]">
									{embedCode}
								</code>
							</div>
							<EmbedOptionsFields
								value={embedToggles}
								onChange={setEmbedToggles}
								canHideBranding={ownerIsPro}
							/>
							<p className="text-caption text-fg-2">
								Paste this wherever HTML is allowed. The player keeps its aspect
								ratio and fills the width it's given.
							</p>
						</div>
					)}
				</div>

				<div className="flex flex-col gap-2 border-t border-app-line bg-app-bg px-5 py-3">
					{canShareFromTime && (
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
					)}

					<div
						className={clsx(
							"flex items-center gap-2",
							tab === "embed" && "justify-end",
						)}
					>
						{tab === "social" && (
							<p
								title={targetUrl}
								className="flex h-8 min-w-0 flex-1 items-center rounded-lg border border-app-line bg-app-surface px-3 text-ui text-fg-2 max-sm:h-10"
							>
								<span className="truncate select-all">{displayUrl}</span>
							</p>
						)}
						<AppButton
							variant="primary"
							onClick={handleCopy}
							className="max-sm:h-10"
						>
							{copied ? (
								<Check className="size-4" strokeWidth={1.5} aria-hidden />
							) : tab === "embed" ? (
								<CodeXml className="size-4" strokeWidth={1.5} aria-hidden />
							) : (
								<Link2 className="size-4" strokeWidth={1.5} aria-hidden />
							)}
							{copied
								? "Copied"
								: tab === "embed"
									? "Copy embed code"
									: "Copy link"}
						</AppButton>
						<span className="sr-only" aria-live="polite">
							{copied
								? tab === "embed"
									? "Embed code copied"
									: "Link copied"
								: ""}
						</span>
					</div>
				</div>
			</DialogContent>
		</Dialog>
	);
};

export default ShareLinkDialog;
