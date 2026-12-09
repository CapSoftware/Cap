"use client";

import clsx from "clsx";
import { Volume2Icon, VolumeOffIcon } from "lucide-react";
import { devicePillClassName } from "./device-row-styles";
import type { RecordingMode } from "./RecordingModeSelector";

interface SystemAudioToggleProps {
	enabled: boolean;
	disabled?: boolean;
	recordingMode: RecordingMode;
	onToggle: (enabled: boolean) => void;
}

const SYSTEM_AUDIO_HINTS: Partial<Record<RecordingMode, string>> = {
	fullscreen: 'Turn on "Share system audio" in the browser picker.',
	window: "System audio may not be available when sharing a window.",
};

export const SystemAudioToggle = ({
	enabled,
	disabled = false,
	recordingMode,
	onToggle,
}: SystemAudioToggleProps) => {
	const StateIcon = enabled ? Volume2Icon : VolumeOffIcon;
	const hint = enabled ? SYSTEM_AUDIO_HINTS[recordingMode] : undefined;

	return (
		<div className="flex flex-col gap-1 items-stretch text-fg-1">
			<button
				type="button"
				role="switch"
				aria-checked={enabled}
				disabled={disabled}
				onClick={() => onToggle(!enabled)}
				className={clsx(
					"flex relative flex-row gap-2 items-center px-2.5 pr-1.5 w-full h-9 font-normal rounded-lg border transition-colors duration-150 overflow-hidden border-app-line-strong text-ui text-fg-1 ease-snap focus-ring disabled:text-fg-3 [@media(pointer:coarse)]:h-10",
					disabled ? "cursor-default" : "cursor-pointer hover:bg-app-hover",
				)}
			>
				<StateIcon
					aria-hidden
					strokeWidth={1.5}
					className="size-4 text-fg-3 shrink-0"
				/>
				<span className="flex-1 text-left truncate">System audio</span>
				<span
					aria-hidden
					className={devicePillClassName(enabled ? "on" : "off", true)}
				>
					{enabled ? "On" : "Off"}
				</span>
			</button>
			{hint && <p className="px-2.5 text-caption text-fg-2">{hint}</p>}
		</div>
	);
};
