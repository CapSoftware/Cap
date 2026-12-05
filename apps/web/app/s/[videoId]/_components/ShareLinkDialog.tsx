"use client";

import { Dialog, DialogContent, DialogTitle } from "@cap/ui";
import clsx from "clsx";
import { Check, CodeXml, Link2, Lock, Megaphone, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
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
 * different amounts of padding baked into their viewBoxes.
 */
const SHARE_TARGETS: {
	id: ShareTargetId;
	label: string;
	Icon: (props: { className?: string }) => React.JSX.Element;
	iconClassName: string;
}[] = [
	{
		id: "linkedin",
		label: "Share on LinkedIn",
		Icon: LinkedInIcon,
		iconClassName: "size-[18px]",
	},
	{
		id: "x",
		label: "Share on X",
		Icon: XIcon,
		iconClassName: "size-[14px] text-gray-12",
	},
	{
		id: "facebook",
		label: "Share on Facebook",
		Icon: FacebookIcon,
		iconClassName: "size-[18px]",
	},
	{
		id: "gmail",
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
}) => {
	const { webUrl } = usePublicEnv();
	const playback = useOptionalPlayback();
	const [tab, setTab] = useState<ShareTab>("social");
	const [withTimestamp, setWithTimestamp] = useState(false);
	const [startTime, setStartTime] = useState(0);
	const [copied, setCopied] = useState(false);
	const [embedToggles, setEmbedToggles] = useState(DEFAULT_EMBED_TOGGLES);

	// The offset is sampled once, when the dialog opens. Subscribing would
	// re-render the dialog at frame rate while the video plays on behind it, and
	// a label that ticks while you're reading it is worse than one that doesn't.
	useEffect(() => {
		if (!open) return;
		setStartTime(readCurrentTime(playback?.getCurrentTime()));
		setTab("social");
		setWithTimestamp(false);
		setCopied(false);
		setEmbedToggles(DEFAULT_EMBED_TOGGLES);
	}, [open, playback]);

	useEffect(() => {
		if (!copied) return;
		const timer = setTimeout(() => setCopied(false), 2000);
		return () => clearTimeout(timer);
	}, [copied]);

	const timestamp = withTimestamp ? startTime : null;

	const targetUrl = useMemo(
		() => socialShareUrl({ url: shareUrl, timestamp }),
		[shareUrl, timestamp],
	);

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
				tab === "embed" ? "Failed to copy embed code" : "Failed to copy link",
			);
		}
	}, [tab, embedCode, targetUrl, videoTitle, webUrl, videoId]);

	return (
		<Dialog open={open} onOpenChange={onOpenChange}>
			<DialogContent
				hideCloseButton
				aria-describedby={undefined}
				className="w-[calc(100vw-2rem)] max-w-[30rem] overflow-hidden rounded-2xl border border-app-line bg-app-raised shadow-app-pop"
			>
				<div className="flex items-center gap-3 px-5 pt-4 pb-4">
					<DialogTitle className="flex-1 font-medium text-title-sm text-fg-1">
						Share
					</DialogTitle>
					<div className="flex items-center gap-0.5 p-0.5 rounded-lg bg-app-sunken">
						{TABS.map(({ id, label, Icon }) => {
							const active = tab === id;
							return (
								<button
									key={id}
									type="button"
									aria-pressed={active}
									onClick={() => setTab(id)}
									className={clsx(
										"flex items-center gap-1.5 h-7 rounded-md px-2.5 text-ui font-medium transition-[background-color,color,box-shadow] duration-150",
										"focus-visible:outline-none focus-visible:shadow-app-ring",
										active
											? "bg-app-surface text-fg-1 shadow-app-xs"
											: "text-fg-3 hover:text-fg-1",
									)}
								>
									<Icon className="size-3.5" aria-hidden />
									{label}
								</button>
							);
						})}
					</div>
					<button
						type="button"
						onClick={() => onOpenChange(false)}
						aria-label="Close"
						className="flex justify-center items-center rounded-lg transition-colors duration-150 size-7 text-fg-3 hover:bg-app-hover hover:text-fg-1 focus-visible:outline-none focus-visible:shadow-app-ring"
					>
						<X className="size-4" strokeWidth={1.75} aria-hidden />
					</button>
				</div>

				<div className="px-5 pb-5">
					{!isPublic && (
						<div className="mb-3 flex items-start gap-2.5 rounded-lg border border-amber-200 bg-amber-50 px-3 py-2.5">
							<Lock className="mt-0.5 size-4 shrink-0 text-amber-600" />
							<div className="min-w-0 flex-1">
								<p className="text-ui text-amber-900">
									This Cap isn't public, so anyone you share it with will be
									asked to sign in and will need access.
								</p>
								{canManageAccess && onManageAccess && (
									<button
										type="button"
										onClick={onManageAccess}
										className="mt-1 text-ui font-medium text-amber-900 underline underline-offset-2 hover:text-amber-700"
									>
										Change access
									</button>
								)}
							</div>
						</div>
					)}

					{tab === "social" ? (
						<div className="grid grid-cols-2 gap-2">
							{SHARE_TARGETS.map(({ id, label, Icon, iconClassName }) => (
								<a
									key={id}
									href={shareTargetHref({
										target: id,
										url: targetUrl,
										title: videoTitle || "Cap Recording",
									})}
									target="_blank"
									rel="noopener noreferrer"
									className="group/target flex items-center gap-3 h-14 rounded-xl border border-app-line bg-app-surface px-3 transition-[background-color,border-color,transform] duration-150 ease-snap hover:border-app-line-strong hover:bg-app-sunken active:scale-[0.98] focus-visible:outline-none focus-visible:shadow-app-ring motion-reduce:active:scale-100"
								>
									<span className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-app-sunken transition-transform duration-200 ease-snap group-hover/target:scale-110 motion-reduce:transform-none">
										<Icon className={iconClassName} />
									</span>
									<span className="min-w-0 truncate text-ui font-medium text-fg-1">
										{label}
									</span>
								</a>
							))}
						</div>
					) : (
						<div className="flex flex-col gap-3">
							<div className="rounded-lg border border-app-line bg-app-sunken p-3">
								<code className="block max-h-40 overflow-y-auto break-all font-mono text-caption leading-relaxed text-fg-2">
									{embedCode}
								</code>
							</div>
							<EmbedOptionsFields
								value={embedToggles}
								onChange={setEmbedToggles}
								canHideBranding={ownerIsPro}
							/>
							<p className="text-caption text-fg-3">
								Paste this wherever HTML is allowed. The player keeps its aspect
								ratio and fills the width it's given.
							</p>
						</div>
					)}
				</div>

				<div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 border-t border-app-line bg-app-bg px-5 py-3">
					<button
						type="button"
						onClick={handleCopy}
						className="flex items-center gap-1.5 h-8 rounded-lg border border-app-line-strong bg-app-surface px-3 text-ui font-medium text-fg-1 shadow-app-xs transition-colors duration-150 hover:bg-app-sunken active:scale-[0.97] focus-visible:outline-none focus-visible:shadow-app-ring motion-reduce:active:scale-100"
					>
						{copied ? (
							<Check
								className="size-4 text-green-600"
								strokeWidth={1.75}
								aria-hidden
							/>
						) : tab === "embed" ? (
							<CodeXml className="size-4" strokeWidth={1.75} aria-hidden />
						) : (
							<Link2 className="size-4" strokeWidth={1.75} aria-hidden />
						)}
						{copied
							? "Copied"
							: tab === "embed"
								? "Copy embed code"
								: "Copy link"}
					</button>

					<label className="flex cursor-pointer items-center gap-2 text-ui text-fg-2 select-none">
						<input
							type="checkbox"
							checked={withTimestamp}
							onChange={(event) => setWithTimestamp(event.target.checked)}
							className="peer sr-only"
						/>
						<span
							aria-hidden
							className={clsx(
								"flex size-4 shrink-0 items-center justify-center rounded border transition-colors duration-150",
								"peer-focus-visible:shadow-app-ring",
								withTimestamp
									? "border-app-accent bg-app-accent text-white"
									: "border-app-line-strong bg-app-surface",
							)}
						>
							{withTimestamp && <Check className="size-3" strokeWidth={3} />}
						</span>
						Share video at {formatClock(startTime)}
					</label>
				</div>
			</DialogContent>
		</Dialog>
	);
};

export default ShareLinkDialog;
