"use client";

import {
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectTrigger,
	SelectValue,
} from "@cap/ui";
import {
	CameraIcon,
	Globe,
	type LucideIcon,
	MonitorIcon,
	RectangleHorizontal,
} from "lucide-react";
import { deviceRowClassName } from "./device-row-styles";

export type RecordingMode = "fullscreen" | "window" | "tab" | "camera";

interface RecordingModeSelectorProps {
	mode: RecordingMode;
	disabled?: boolean;
	onModeChange: (mode: RecordingMode) => void;
}

export const RecordingModeSelector = ({
	mode,
	disabled = false,
	onModeChange,
}: RecordingModeSelectorProps) => {
	const recordingModeOptions: Record<
		RecordingMode,
		{
			label: string;
			displayLabel: string;
			icon: LucideIcon;
		}
	> = {
		fullscreen: {
			label: "Full screen",
			displayLabel: "Full screen",
			icon: MonitorIcon,
		},
		window: {
			label: "Window",
			displayLabel: "Window",
			icon: RectangleHorizontal,
		},
		tab: {
			label: "Current tab",
			displayLabel: "Current tab",
			icon: Globe,
		},
		camera: {
			label: "Camera only",
			displayLabel: "Camera only",
			icon: CameraIcon,
		},
	};

	const selectedOption = mode ? recordingModeOptions[mode] : null;
	const SelectedIcon = selectedOption?.icon;

	return (
		<div className="flex flex-col gap-1 items-stretch max-w-full text-fg-1">
			<SelectRoot
				value={mode}
				onValueChange={(value) => {
					onModeChange(value as RecordingMode);
				}}
				disabled={disabled}
			>
				<SelectTrigger
					aria-label="Recording mode"
					className={`${deviceRowClassName} !pr-2.5 max-w-[280px]`}
				>
					<SelectValue
						placeholder="Select recording mode"
						className="flex gap-2 items-center w-full text-left truncate"
					>
						{selectedOption && SelectedIcon && (
							<span className="flex gap-2 items-center">
								<SelectedIcon
									aria-hidden
									strokeWidth={1.5}
									className="size-4 text-fg-3 shrink-0"
								/>
								{selectedOption.displayLabel}
							</span>
						)}
					</SelectValue>
				</SelectTrigger>
				<SelectContent className="z-[502] max-w-[280px]">
					{Object.entries(recordingModeOptions).map(([value, option]) => {
						const OptionIcon = option.icon;
						const isFullscreen = value === "fullscreen";

						return (
							<SelectItem key={value} value={value}>
								<span className="flex flex-col gap-0.5">
									<span className="flex items-center gap-2">
										<OptionIcon
											aria-hidden
											strokeWidth={1.5}
											className="size-4 text-fg-3"
										/>
										{option.label}
									</span>
									{isFullscreen && (
										<span className="pl-6 text-caption text-fg-2">
											Keeps your camera bubble in the recording
										</span>
									)}
								</span>
							</SelectItem>
						);
					})}
				</SelectContent>
			</SelectRoot>
		</div>
	);
};
