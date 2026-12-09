"use client";

import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "@cap/ui";
import { classNames } from "@cap/utils";
import type { Video } from "@cap/web-domain";
import { Download, Ellipsis, LoaderCircle, RotateCcw } from "lucide-react";
import { Icon } from "@/components/app-ui/icon";
import { useVideoDownload } from "./use-video-download";

const ICON_BUTTON_CLASS =
	"size-8 rounded-lg text-fg-2 hover:bg-app-hover hover:text-fg-1 max-sm:size-10";

const BASE_TRIGGER_CLASS =
	"inline-flex items-center justify-center transition-colors duration-150 focus-ring disabled:pointer-events-none disabled:opacity-40";

export function VideoDownloadMenu({
	videoId,
	hasEdits,
	isScreenshot = false,
	align = "end",
	triggerClassName,
	triggerLabel = "Download",
	trigger,
	onRestoreOriginal,
	restoreDisabled = false,
}: {
	videoId: Video.VideoId;
	hasEdits: boolean;
	/** A screenshot has one image and no edited render to choose between. */
	isScreenshot?: boolean;
	align?: "start" | "center" | "end";
	triggerClassName?: string;
	triggerLabel?: string;
	/** Trigger contents. Defaults to the download glyph. */
	trigger?: React.ReactNode;
	/**
	 * Adds "Restore original" to the menu on phones, where the editor header
	 * has no room for its own Restore button.
	 */
	onRestoreOriginal?: () => void;
	restoreDisabled?: boolean;
}) {
	const { download, isDownloading } = useVideoDownload(videoId);
	const downloadLabel = isScreenshot ? "Download image" : "Download video";

	const downloadGlyph = isDownloading ? (
		<Icon
			icon={LoaderCircle}
			size={16}
			className="animate-spin motion-reduce:animate-none"
		/>
	) : (
		<Icon icon={Download} size={16} />
	);

	const restoreItems = (className?: string) =>
		onRestoreOriginal ? (
			<>
				<DropdownMenuSeparator className={className} />
				<DropdownMenuItem
					className={classNames("flex gap-2 items-center", className)}
					disabled={restoreDisabled}
					onClick={onRestoreOriginal}
				>
					<Icon icon={RotateCcw} size={14} />
					<span>Restore original</span>
				</DropdownMenuItem>
			</>
		) : null;

	// One download needs no menu around it.
	if (!hasEdits || isScreenshot) {
		return (
			<>
				<button
					type="button"
					aria-label={downloadLabel}
					title={downloadLabel}
					disabled={isDownloading}
					onClick={() => download("current")}
					className={classNames(
						BASE_TRIGGER_CLASS,
						triggerClassName ?? ICON_BUTTON_CLASS,
						onRestoreOriginal && "max-sm:hidden",
					)}
				>
					{trigger ?? downloadGlyph}
				</button>
				{onRestoreOriginal && (
					<DropdownMenu modal={false}>
						<DropdownMenuTrigger asChild>
							<button
								type="button"
								aria-label="More options"
								className={classNames(
									BASE_TRIGGER_CLASS,
									ICON_BUTTON_CLASS,
									"sm:hidden",
								)}
							>
								<Icon icon={Ellipsis} size={16} />
							</button>
						</DropdownMenuTrigger>
						<DropdownMenuContent
							align={align}
							sideOffset={6}
							className="min-w-52"
						>
							<DropdownMenuItem
								className="flex gap-2 items-center"
								disabled={isDownloading}
								onClick={() => download("current")}
							>
								<Icon icon={Download} size={14} />
								<span>{downloadLabel}</span>
							</DropdownMenuItem>
							{restoreItems()}
						</DropdownMenuContent>
					</DropdownMenu>
				)}
			</>
		);
	}

	return (
		<DropdownMenu modal={false}>
			<DropdownMenuTrigger asChild>
				<button
					type="button"
					aria-label={triggerLabel}
					title={triggerLabel}
					disabled={isDownloading}
					className={classNames(
						BASE_TRIGGER_CLASS,
						triggerClassName ?? ICON_BUTTON_CLASS,
					)}
				>
					{trigger ?? downloadGlyph}
				</button>
			</DropdownMenuTrigger>
			<DropdownMenuContent align={align} sideOffset={6} className="min-w-52">
				<DropdownMenuItem
					className="flex gap-2 items-center"
					onClick={() => download("current")}
				>
					<Icon icon={Download} size={14} />
					<span>Download current video</span>
				</DropdownMenuItem>
				<DropdownMenuItem
					className="flex gap-2 items-center"
					onClick={() => download("original")}
				>
					<Icon icon={Download} size={14} />
					<span>Download original video</span>
				</DropdownMenuItem>
				{restoreItems("sm:hidden")}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}
