"use client";

import { PictureInPicture2 } from "lucide-react";
import type { CameraFloatState } from "./CameraPreviewWindow";
import type { RecordingMode } from "./RecordingModeSelector";

interface CameraFloatNoticeProps {
	state: CameraFloatState;
	recordingMode: RecordingMode;
	disabled?: boolean;
	onFloat: () => void;
	onUseFullScreen: () => void;
}

const floatExplanation =
	"Picture in picture keeps your camera above your other windows, so it shows up in your recording.";

export const CameraFloatNotice = ({
	state,
	recordingMode,
	disabled = false,
	onFloat,
	onUseFullScreen,
}: CameraFloatNoticeProps) => {
	const floating = state === "floating";
	let title: string;
	let body: string;
	let action: { label: string; onClick: () => void; disabled: boolean } | null =
		null;

	if (state === "unsupported") {
		title = "Your camera stays on this page";
		body =
			"This browser can't float it in picture in picture. Use Chrome, Edge or Safari to show it over other windows.";
	} else if (recordingMode !== "fullscreen") {
		title = "Your camera won't be in this recording";
		body = "A floating camera only shows up when you record your full screen.";
		action = {
			label: "Use full screen",
			onClick: onUseFullScreen,
			disabled,
		};
	} else if (floating) {
		title = "Camera is in picture in picture";
		body =
			"It floats above your other windows, so it shows up in your recording.";
	} else {
		title =
			state === "starting"
				? "Starting your camera"
				: "Float your camera on top";
		body = floatExplanation;
		if (state === "ready") {
			action = { label: "Turn on", onClick: onFloat, disabled: false };
		}
	}

	return (
		<div
			aria-live="polite"
			className="flex gap-2.5 items-start rounded-lg border border-gray-4 bg-gray-1 px-3 py-2.5"
		>
			<span
				className="relative mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-md bg-blue-3 text-blue-11"
				aria-hidden
			>
				<PictureInPicture2 className="size-4" />
				{floating && (
					<span className="absolute -right-0.5 -top-0.5 size-2.5 rounded-full border-2 border-gray-1 bg-green-500" />
				)}
			</span>
			<div className="flex min-w-0 flex-1 flex-col">
				<p className="text-[0.8125rem] font-medium leading-5 text-gray-12">
					{title}
				</p>
				<p className="text-xs leading-[1.125rem] text-gray-11">{body}</p>
				{action && (
					<button
						type="button"
						onClick={action.onClick}
						disabled={action.disabled}
						className="mt-2 self-start h-7 rounded-full bg-gray-12 px-3 text-xs font-medium text-gray-1 transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
					>
						{action.label}
					</button>
				)}
			</div>
		</div>
	);
};
