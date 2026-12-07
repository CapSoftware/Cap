"use client";

import {
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectTrigger,
	SelectValue,
} from "@cap/ui";
import clsx from "clsx";
import { MicIcon, MicOffIcon } from "lucide-react";
import type { KeyboardEvent, MouseEvent } from "react";
import { toast } from "sonner";
import {
	type DeviceStatus,
	devicePillClassName,
	deviceRowClassName,
} from "./device-row-styles";
import { useMediaPermission } from "./useMediaPermission";
import { NO_MICROPHONE, NO_MICROPHONE_VALUE } from "./web-recorder-constants";

interface MicrophoneSelectorProps {
	selectedMicId: string | null;
	availableMics: MediaDeviceInfo[];
	dialogOpen: boolean;
	disabled?: boolean;
	open?: boolean;
	onOpenChange?: (open: boolean) => void;
	onMicChange: (micId: string | null) => void;
	onRefreshDevices: () => Promise<void> | void;
}

export const MicrophoneSelector = ({
	selectedMicId,
	availableMics,
	dialogOpen,
	disabled = false,
	open,
	onOpenChange,
	onMicChange,
	onRefreshDevices,
}: MicrophoneSelectorProps) => {
	const micEnabled = selectedMicId !== null;
	const { requestPermission } = useMediaPermission("microphone", dialogOpen);

	// Device availability is the reliable cross-browser signal for microphone
	// access: a deviceId is only exposed once permission is actually active.
	// permissions.query state is not dependable here: Safari and Firefox < 118
	// can't report it, and Firefox can report "granted" after a restart while
	// still exposing no usable devices until access is re-requested. Driving the
	// re-grant affordance off device availability keeps the user from getting
	// stuck on "No Microphone" with no way to recover.
	const shouldRequestPermission = availableMics.length === 0;

	const statusPillDisabled =
		disabled || (!shouldRequestPermission && !micEnabled && !onOpenChange);

	const pillStatus: DeviceStatus = shouldRequestPermission
		? "blocked"
		: micEnabled
			? "on"
			: "off";
	const pillLabel = shouldRequestPermission
		? "Allow"
		: micEnabled
			? "On"
			: "Off";
	const pillAccessibleName = shouldRequestPermission
		? "Allow microphone access"
		: micEnabled
			? "Turn microphone off"
			: "Choose a microphone";

	const handleStatusPillClick = async (
		event: MouseEvent<HTMLButtonElement> | KeyboardEvent<HTMLButtonElement>,
	) => {
		if (disabled) {
			event.preventDefault();
			event.stopPropagation();
			return;
		}

		if (shouldRequestPermission) {
			event.preventDefault();
			event.stopPropagation();

			try {
				const granted = await requestPermission();
				if (granted) {
					await Promise.resolve(onRefreshDevices());
				}
			} catch (error) {
				console.error("Microphone permission request failed", error);
				toast.error(
					"Unable to access your microphone. Check browser permissions.",
				);
			}

			return;
		}

		if (!micEnabled) {
			event.preventDefault();
			event.stopPropagation();
			onOpenChange?.(true);
			return;
		}

		event.preventDefault();
		event.stopPropagation();

		onMicChange(null);
	};

	const handleStatusPillKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
		if (disabled) {
			if (event.key === "Enter" || event.key === " ") {
				event.preventDefault();
				event.stopPropagation();
			}
			return;
		}

		if (event.key === "Enter" || event.key === " ") {
			handleStatusPillClick(event);
		}
	};

	return (
		<div className="flex flex-col gap-1 items-stretch text-fg-1">
			<SelectRoot
				value={selectedMicId ?? NO_MICROPHONE_VALUE}
				onValueChange={(value) => {
					onMicChange(value === NO_MICROPHONE_VALUE ? null : value);
				}}
				disabled={disabled}
				open={open}
				onOpenChange={onOpenChange}
			>
				<div className="relative w-full">
					<SelectTrigger
						className={clsx(
							deviceRowClassName,
							shouldRequestPermission ? "!pr-[4.5rem]" : "!pr-14",
							disabled || shouldRequestPermission
								? "cursor-default"
								: undefined,
						)}
						onPointerDown={(event) => {
							if (shouldRequestPermission) {
								event.preventDefault();
								event.stopPropagation();
							}
						}}
						onKeyDown={(event: KeyboardEvent<HTMLButtonElement>) => {
							if (shouldRequestPermission) {
								const keys = ["Enter", " ", "ArrowDown", "ArrowUp"];
								if (keys.includes(event.key)) {
									event.preventDefault();
									event.stopPropagation();
								}
							}
						}}
						aria-disabled={disabled || shouldRequestPermission}
					>
						<SelectValue
							placeholder={NO_MICROPHONE}
							className="flex flex-1 gap-2 items-center truncate"
						/>
					</SelectTrigger>
					<button
						type="button"
						aria-label={pillAccessibleName}
						className={clsx(
							devicePillClassName(pillStatus, statusPillDisabled),
							"hit absolute right-1.5 top-1/2 z-20 -translate-y-1/2",
						)}
						disabled={statusPillDisabled}
						onClick={handleStatusPillClick}
						onKeyDown={handleStatusPillKeyDown}
					>
						{pillLabel}
					</button>
				</div>
				<SelectContent className="z-[502]">
					<SelectItem value={NO_MICROPHONE_VALUE}>
						<span className="flex items-center gap-2 truncate">
							<MicOffIcon
								aria-hidden
								strokeWidth={1.5}
								className="size-4 text-fg-3"
							/>
							{NO_MICROPHONE}
						</span>
					</SelectItem>
					{availableMics.map((mic, index) => (
						<SelectItem key={mic.deviceId} value={mic.deviceId}>
							<span className="flex items-center gap-2 truncate">
								<MicIcon
									aria-hidden
									strokeWidth={1.5}
									className="size-4 text-fg-3"
								/>
								{mic.label?.trim() || `Microphone ${index + 1}`}
							</span>
						</SelectItem>
					))}
				</SelectContent>
			</SelectRoot>
		</div>
	);
};
