"use client";

import { Switch } from "@cap/ui";
import { AnimatePresence, motion } from "framer-motion";
import { useId } from "react";
import { RecorderPanelHeader } from "./RecorderPanelHeader";

interface SettingsPanelProps {
	open: boolean;
	rememberDevices: boolean;
	onClose: () => void;
	onRememberDevicesChange: (value: boolean) => void;
}

export const SettingsPanel = ({
	open,
	rememberDevices,
	onClose,
	onRememberDevicesChange,
}: SettingsPanelProps) => {
	const switchId = useId();
	const hintId = useId();

	return (
		<AnimatePresence>
			{open && (
				<motion.div
					key="web-recorder-settings"
					initial={{ opacity: 0 }}
					animate={{ opacity: 1 }}
					exit={{ opacity: 0 }}
					transition={{ duration: 0.15, ease: "easeOut" }}
					className="absolute inset-0 z-40 flex flex-col bg-app-raised"
				>
					<RecorderPanelHeader title="Recorder settings" onBack={onClose} />
					<div className="flex items-start justify-between gap-4 px-4 py-3">
						<div className="flex min-w-0 flex-col gap-0.5">
							<label
								htmlFor={switchId}
								className="text-ui font-medium text-fg-1"
							>
								Remember my camera and mic
							</label>
							<p id={hintId} className="text-caption text-fg-2">
								Picks the ones you used last time when they're connected.
							</p>
						</div>
						<Switch
							id={switchId}
							aria-describedby={hintId}
							checked={rememberDevices}
							onCheckedChange={onRememberDevicesChange}
						/>
					</div>
				</motion.div>
			)}
		</AnimatePresence>
	);
};
