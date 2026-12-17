import { type MouseEvent, startTransition } from "react";
import { toast } from "sonner";
import { baseContentType, commentMediaExtension } from "@/lib/comment-media";

interface FailedRecording {
	blob: Blob;
	mediaKind: "audio" | "video";
	mime: string;
	path: string;
	retry?: () => void;
}

export function recordingRecovery(recording: FailedRecording) {
	const canRetry =
		recording.retry && recording.path === window.location.pathname;
	let pending: FailedRecording | null = recording;
	const release = () => {
		pending = null;
	};
	const save = {
		label: "Save recording",
		onClick: () => {
			if (!pending) return;
			const { blob, mediaKind, mime } = pending;
			const extension = commentMediaExtension(mediaKind, baseContentType(mime));
			const link = document.createElement("a");
			const url = URL.createObjectURL(blob);
			link.href = url;
			link.download = `cap-reply${extension ? `.${extension}` : ""}`;
			document.body.append(link);
			link.click();
			link.remove();
			release();
			window.setTimeout(() => URL.revokeObjectURL(url), 30_000);
		},
	};
	return {
		duration: Infinity,
		closeButton: true,
		onDismiss: release,
		onAutoClose: release,
		cancel: canRetry ? save : undefined,
		action: canRetry
			? {
					label: "Retry",
					onClick: (event: MouseEvent<HTMLButtonElement>) => {
						if (!pending?.retry) return;
						if (window.location.pathname !== pending.path) {
							event.preventDefault();
							toast.info(
								"Return to the original Cap to retry, or save the recording here.",
							);
							return;
						}
						const retry = pending.retry;
						release();
						startTransition(retry);
					},
				}
			: save,
	};
}
