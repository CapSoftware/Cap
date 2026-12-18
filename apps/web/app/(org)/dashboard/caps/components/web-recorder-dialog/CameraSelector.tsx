"use client";

import {
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectTrigger,
	SelectValue,
} from "@cap/ui";
import clsx from "clsx";
import { CameraIcon, CameraOffIcon } from "lucide-react";
import type { KeyboardEvent, MouseEvent } from "react";
import { toast } from "sonner";
import {
	type DeviceStatus,
	devicePillClassName,
	deviceRowClassName,
} from "./device-row-styles";
import { useMediaPermission } from "./useMediaPermission";
import { NO_CAMERA, NO_CAMERA_VALUE } from "./web-recorder-constants";

interface CameraSelectorProps {
	selectedCameraId: string | null;
	availableCameras: MediaDeviceInfo[];
	dialogOpen: boolean;
	disabled?: boolean;
	open?: boolean;
	onOpenChange?: (open: boolean) => void;
	onCameraChange: (cameraId: string | null) => void;
	onRefreshDevices: () => Promise<void> | void;
}

export const CameraSelector = ({
	selectedCameraId,
	availableCameras,
	dialogOpen,
	disabled = false,
	open,
	onOpenChange,
	onCameraChange,
	onRefreshDevices,
}: CameraSelectorProps) => {
	const cameraEnabled = selectedCameraId !== null;
	const { requestPermission } = useMediaPermission("camera", dialogOpen);

	// Device availability is the reliable cross-browser signal for camera
	// access: a deviceId is only exposed once permission is actually active.
	// permissions.query state is not dependable here: Safari and Firefox < 118
	// can't report it, and Firefox can report "granted" after a restart while
	// still exposing no usable devices until access is re-requested. Driving the
	// re-grant affordance off device availability keeps the user from getting
	// stuck on "No Camera" with no way to recover.
	const shouldRequestPermission = availableCameras.length === 0;

	const statusPillDisabled =
		disabled || (!shouldRequestPermission && !cameraEnabled);

	const pillStatus: DeviceStatus = shouldRequestPermission
		? "blocked"
		: cameraEnabled
			? "on"
			: "off";
	const pillLabel = shouldRequestPermission
		? "Allow"
		: cameraEnabled
			? "On"
			: "Off";
	const pillAccessibleName = shouldRequestPermission
		? "Allow camera access"
		: cameraEnabled
			? "Turn camera off"
			: "Camera off";

	const handleStatusPillClick = async (
		event: MouseEvent<HTMLButtonElement> | KeyboardEvent<HTMLButtonElement>,
	) => {
		if (shouldRequestPermission) {
			event.preventDefault();
			event.stopPropagation();

			try {
				const granted = await requestPermission();
				if (granted) {
					await Promise.resolve(onRefreshDevices());
				}
			} catch (error) {
				console.error("Camera permission request failed", error);
				toast.error("Unable to access your camera. Check browser permissions.");
			}

			return;
		}

		if (!cameraEnabled) {
			return;
		}

		event.preventDefault();
		event.stopPropagation();

		onCameraChange(null);
	};

	const handleStatusPillKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
		if (event.key === "Enter" || event.key === " ") {
			handleStatusPillClick(event);
		}
	};

	return (
		<div className="flex flex-col gap-1 items-stretch text-fg-1">
			<SelectRoot
				value={selectedCameraId ?? NO_CAMERA_VALUE}
				onValueChange={(value) => {
					onCameraChange(value === NO_CAMERA_VALUE ? null : value);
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
							placeholder={NO_CAMERA}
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
					<SelectItem value={NO_CAMERA_VALUE}>
						<span className="flex items-center gap-2 truncate">
							<CameraOffIcon
								aria-hidden
								strokeWidth={1.5}
								className="size-4 text-fg-3"
							/>
							{NO_CAMERA}
						</span>
					</SelectItem>
					{availableCameras.map((camera, index) => (
						<SelectItem key={camera.deviceId} value={camera.deviceId}>
							<span className="flex items-center gap-2 truncate">
								<CameraIcon
									aria-hidden
									strokeWidth={1.5}
									className="size-4 text-fg-3"
								/>
								{camera.label?.trim() || `Camera ${index + 1}`}
							</span>
						</SelectItem>
					))}
				</SelectContent>
			</SelectRoot>
		</div>
	);
};
