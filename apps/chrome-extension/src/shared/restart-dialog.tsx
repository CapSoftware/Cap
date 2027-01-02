import { RotateCcw } from "lucide-react";
import { useState } from "react";
import { ConfirmationDialog } from "./confirmation-dialog";
import { sendServiceWorkerMessage } from "./runtime";
import type { RecordingStatus } from "./types";

export function RestartDialog({
	startedAt,
	onStatus,
	onDismiss,
}: {
	startedAt: number;
	onStatus: (status: RecordingStatus) => void;
	onDismiss: () => void;
}) {
	const [state, setState] = useState<"ready" | "pending" | "failed">("ready");

	const restart = async () => {
		setState("pending");
		try {
			const response = await sendServiceWorkerMessage({
				target: "service-worker",
				type: "restart-recording",
				startedAt,
			});
			if (!response.ok || !response.status) throw new Error();
			onStatus(response.status);
			onDismiss();
		} catch {
			setState("failed");
		}
	};

	if (state === "pending") return null;
	const failed = state === "failed";
	return (
		<ConfirmationDialog
			icon={RotateCcw}
			title={failed ? "Couldn’t restart recording" : "Restart recording?"}
			message="This take will be discarded. Your video link will stay the same."
			confirmLabel={failed ? "Try again" : "Restart"}
			onDismiss={onDismiss}
			onConfirm={() => void restart()}
		/>
	);
}
