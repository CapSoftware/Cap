import { MicOff } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { ConfirmationDialog } from "../shared/confirmation-dialog";
import { isOverlayMessage } from "../shared/messages";
import { sendServiceWorkerMessage } from "../shared/runtime";
import type { MicrophoneWarningVariant } from "../shared/types";
import { replayStartupMessages } from "./startup-messages";

type ConfirmRequest = {
	requestId: string;
	variant: MicrophoneWarningVariant;
};

const COPY: Record<
	MicrophoneWarningVariant,
	{ title: string; message: string }
> = {
	"no-mic": {
		title: "Record without a microphone?",
		message:
			"No microphone is selected, so this recording won't capture your voice.",
	},
	unavailable: {
		title: "Cap can’t access your microphone",
		message:
			"Check your microphone connection and browser permissions. If you start now, your voice may be missing from the recording.",
	},
	"no-sound": {
		title: "No sound from your microphone",
		message:
			"We're not detecting any audio from the selected microphone. It may be muted or unplugged.",
	},
};

// Shared confirm prompt shown as a floating overlay in the middle of the
// recorded/active tab before a recording starts. Every start path (the panel
// and the floating bar) routes through the service worker, which blocks on the
// decision reported back here.
export function ConfirmOverlay() {
	const [request, setRequest] = useState<ConfirmRequest | null>(null);
	const requestRef = useRef<ConfirmRequest | null>(null);

	const respond = useCallback((current: ConfirmRequest, confirmed: boolean) => {
		if (current !== requestRef.current) return;
		requestRef.current = null;
		setRequest(null);
		void sendServiceWorkerMessage({
			target: "service-worker",
			type: "confirm-result",
			requestId: current.requestId,
			confirmed,
		}).catch(() => undefined);
	}, []);

	useEffect(() => {
		const handleMessage = (
			message: unknown,
			_sender: chrome.runtime.MessageSender,
			sendResponse: (response?: unknown) => void,
		) => {
			if (!isOverlayMessage(message)) return false;
			if (message.type === "overlay-confirm") {
				sendResponse({ ok: true });
				requestRef.current = {
					requestId: message.requestId,
					variant: message.variant,
				};
				setRequest(requestRef.current);
				return false;
			}
			if (message.type === "overlay-hide") {
				// A teardown while the prompt is open cancels the pending start so
				// the worker is not left waiting on a decision that can't be made.
				const current = requestRef.current;
				if (current) respond(current, false);
				return false;
			}
			return false;
		};

		chrome.runtime.onMessage.addListener(handleMessage);
		replayStartupMessages(handleMessage);
		return () => chrome.runtime.onMessage.removeListener(handleMessage);
	}, [respond]);

	useEffect(() => {
		if (!request) return;
		// A tab that closes or navigates away never answers, and the worker
		// holds every later start until the prompt's timeout.
		const handlePageHide = () => respond(request, false);
		window.addEventListener("pagehide", handlePageHide);
		return () => window.removeEventListener("pagehide", handlePageHide);
	}, [request, respond]);

	if (!request) return null;
	return (
		<ConfirmationDialog
			key={request.requestId}
			icon={MicOff}
			{...COPY[request.variant]}
			confirmLabel="Start anyway"
			onDismiss={() => respond(request, false)}
			onConfirm={() => respond(request, true)}
		/>
	);
}
