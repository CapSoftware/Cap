"use client";

import clsx from "clsx";
import { useCapChromeExtension } from "hooks/useCapChromeExtension";
import { FolderPlus, Upload, Video } from "lucide-react";
import Image from "next/image";
import { type ButtonHTMLAttributes, forwardRef, type ReactNode } from "react";
import { CAP_CHROME_EXTENSION_URL } from "@/lib/chrome-extension";
import { UploadCapButton } from "./UploadCapButton";
import { WebRecorderDialog } from "./web-recorder-dialog/web-recorder-dialog";

const tileClass =
	"group flex flex-row gap-2.5 items-center p-2.5 w-full min-w-0 text-left rounded-xl border transition-[border-color,box-shadow] duration-200 ease-app border-app-line bg-app-surface hover:border-transparent hover:shadow-app-md focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-8 sm:gap-3 sm:p-3";

type TileBodyProps = {
	icon: ReactNode;
	title: string;
	hint: string;
	accent?: boolean;
};

function TileBody({ icon, title, hint, accent }: TileBodyProps) {
	return (
		<>
			<span
				className={clsx(
					"flex justify-center items-center rounded-lg transition-colors size-8 shrink-0 sm:size-9",
					accent
						? "text-white bg-app-record shadow-[inset_0_1px_0_rgba(255,255,255,0.2)]"
						: "bg-gray-3 text-gray-11 group-hover:text-gray-12",
				)}
			>
				{icon}
			</span>
			<span className="flex flex-col min-w-0 max-w-full">
				<span className="text-[13px] font-medium leading-[18px] text-gray-12 sm:text-sm sm:leading-5">
					{title}
				</span>
				<span className="hidden text-[13px] leading-5 text-gray-10 sm:block">
					{hint}
				</span>
			</span>
		</>
	);
}

const QuickActionTile = forwardRef<
	HTMLButtonElement,
	TileBodyProps & ButtonHTMLAttributes<HTMLButtonElement>
>(({ icon, title, hint, accent, className, ...props }, ref) => (
	<button
		ref={ref}
		type="button"
		className={clsx(tileClass, className)}
		{...props}
	>
		<TileBody icon={icon} title={title} hint={hint} accent={accent} />
	</button>
));
QuickActionTile.displayName = "QuickActionTile";

const chromeIcon = (
	<Image
		src="/logos/browsers/google-chrome.svg"
		width={20}
		height={20}
		alt=""
		className="size-5 transition-transform duration-500 group-hover:rotate-[360deg]"
	/>
);

function ChromeTile() {
	const { isChromeBrowser, isInstalled, openRecorder } =
		useCapChromeExtension();

	if (isInstalled) {
		return (
			<QuickActionTile
				icon={chromeIcon}
				title="Record with Chrome"
				hint="Open the Cap extension"
				onClick={openRecorder}
			/>
		);
	}

	if (!isChromeBrowser) return null;

	return (
		<a
			href={CAP_CHROME_EXTENSION_URL}
			target="_blank"
			rel="noopener noreferrer"
			className={tileClass}
		>
			<TileBody
				icon={chromeIcon}
				title="Add to Chrome"
				hint="Record any tab in one click"
			/>
		</a>
	);
}

export function QuickActions({ onNewFolder }: { onNewFolder: () => void }) {
	return (
		<div className="grid grid-cols-2 gap-2 mb-8 w-full sm:gap-3 sm:mb-10 xl:grid-cols-4">
			<WebRecorderDialog
				trigger={
					<QuickActionTile
						accent
						icon={<Video className="size-[18px]" strokeWidth={2} />}
						title="Record in browser"
						hint="Screen, window, tab or camera"
					/>
				}
			/>
			<ChromeTile />
			<UploadCapButton
				renderTrigger={(onClick) => (
					<QuickActionTile
						icon={<Upload className="size-[18px]" strokeWidth={2} />}
						title="Import media"
						hint="Upload a file or import from Loom"
						onClick={onClick}
					/>
				)}
			/>
			<QuickActionTile
				icon={<FolderPlus className="size-[18px]" strokeWidth={2} />}
				title="New folder"
				hint="Keep related Caps together"
				onClick={onNewFolder}
			/>
		</div>
	);
}
