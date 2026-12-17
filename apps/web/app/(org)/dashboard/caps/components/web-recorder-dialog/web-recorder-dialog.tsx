"use client";

import { Dialog, DialogContent, DialogTitle, DialogTrigger } from "@cap/ui";
import type { Folder } from "@cap/web-domain";
import { MonitorIcon } from "lucide-react";
import dynamic from "next/dynamic";
import {
	type ReactElement,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { trackEvent } from "@/app/utils/analytics";
import { AppButton } from "@/components/app-ui/button";
import { useDashboardContext } from "../../../Contexts";
import { CameraFloatNotice } from "./CameraFloatNotice";
import {
	type CameraFloatState,
	CameraPreviewWindow,
	type CameraPreviewWindowHandle,
} from "./CameraPreviewWindow";
import { CameraSelector } from "./CameraSelector";
import {
	checkoutNeedsNewTab,
	shouldOfferCountdownUpgrade,
	shouldShowLimitUpgradePrompt,
} from "./free-limit-upgrade";
import { HowItWorksButton } from "./HowItWorksButton";
import { HowItWorksPanel } from "./HowItWorksPanel";
import { InProgressRecordingBar } from "./InProgressRecordingBar";
import { MicrophoneSelector } from "./MicrophoneSelector";
import { MicrophoneUnavailablePrompt } from "./MicrophoneUnavailablePrompt";
import { NoMicrophonePrompt } from "./NoMicrophonePrompt";
import {
	rememberNoMicrophoneAnswered,
	shouldConfirmNoMicrophone,
} from "./no-microphone-confirm";
import { RecordingButton } from "./RecordingButton";
import {
	type RecordingMode,
	RecordingModeSelector,
} from "./RecordingModeSelector";
import { SettingsButton } from "./SettingsButton";
import { SettingsPanel } from "./SettingsPanel";
import { SystemAudioToggle } from "./SystemAudioToggle";
import { useCameraDevices } from "./useCameraDevices";
import { useDevicePreferences } from "./useDevicePreferences";
import { useDialogInteractions } from "./useDialogInteractions";
import { useMediaPermission } from "./useMediaPermission";
import { useMicrophoneDevices } from "./useMicrophoneDevices";
import { useWebRecorder } from "./useWebRecorder";
import { FREE_PLAN_MAX_RECORDING_MS } from "./web-recorder-constants";
import { WebRecorderDialogHeader } from "./web-recorder-dialog-header";

const importUpgradeModal = () =>
	import("@/components/UpgradeModal").then((m) => m.UpgradeModal);
const UpgradeModal = dynamic(importUpgradeModal, { ssr: false });

const recoveredRecordingTimeFormatter = new Intl.DateTimeFormat(undefined, {
	dateStyle: "medium",
	timeStyle: "short",
});

const UNSUPPORTED_BROWSER_MESSAGE =
	"This browser isn't compatible with Cap's web recorder. We recommend Google Chrome or other Chromium-based browsers.";

const waitForNextFrame = () =>
	new Promise<void>((resolve) => {
		if (typeof window === "undefined") {
			resolve();
			return;
		}

		window.requestAnimationFrame(() => resolve());
	});

export const WebRecorderDialog = ({
	trigger,
	folderId,
	open: controlledOpen,
	onOpenChange,
}: {
	trigger?: ReactElement | null;
	folderId?: Folder.FolderId;
	open?: boolean;
	onOpenChange?: (open: boolean) => void;
} = {}) => {
	const [internalOpen, setInternalOpen] = useState(false);
	const open = controlledOpen ?? internalOpen;
	const setOpen = (next: boolean) => {
		if (onOpenChange) onOpenChange(next);
		else setInternalOpen(next);
	};
	const [settingsOpen, setSettingsOpen] = useState(false);
	const [howItWorksOpen, setHowItWorksOpen] = useState(false);
	const [recordingMode, setRecordingMode] =
		useState<RecordingMode>("fullscreen");
	const [cameraSelectOpen, setCameraSelectOpen] = useState(false);
	const [micSelectOpen, setMicSelectOpen] = useState(false);
	const [noMicPromptOpen, setNoMicPromptOpen] = useState(false);
	const [requestingMic, setRequestingMic] = useState(false);
	const [limitUpgradeOpen, setLimitUpgradeOpen] = useState(false);
	const [limitUpgradeMounted, setLimitUpgradeMounted] = useState(false);
	const dialogContentRef = useRef<HTMLDivElement>(null);
	const startSoundRef = useRef<HTMLAudioElement | null>(null);
	const stopSoundRef = useRef<HTMLAudioElement | null>(null);
	const cameraPreviewRef = useRef<CameraPreviewWindowHandle>(null);
	const pendingFloatRef = useRef<Promise<boolean> | null>(null);
	const [cameraFloatState, setCameraFloatState] =
		useState<CameraFloatState>("starting");

	useEffect(() => {
		if (typeof window === "undefined") {
			return;
		}

		const startSound = new Audio("/sounds/start-recording.ogg");
		startSound.preload = "auto";
		const stopSound = new Audio("/sounds/stop-recording.ogg");
		stopSound.preload = "auto";

		startSoundRef.current = startSound;
		stopSoundRef.current = stopSound;

		return () => {
			startSound.pause();
			stopSound.pause();
			startSoundRef.current = null;
			stopSoundRef.current = null;
		};
	}, []);

	const playAudio = useCallback((audio: HTMLAudioElement | null) => {
		if (!audio) {
			return;
		}
		audio.currentTime = 0;
		void audio.play().catch(() => {
			/* ignore */
		});
	}, []);

	const handleRecordingStartSound = useCallback(() => {
		playAudio(startSoundRef.current);
	}, [playAudio]);

	const handleRecordingStopSound = useCallback(() => {
		playAudio(stopSoundRef.current);
	}, [playAudio]);

	const { activeOrganization, user } = useDashboardContext();
	const limitUpgradeHandlerRef = useRef<
		((placement: "countdown" | "auto_stop") => void) | null
	>(null);
	const organisationId = activeOrganization?.organization.id;
	const { devices: availableMics, refresh: refreshMics } =
		useMicrophoneDevices(open);
	const { devices: availableCameras, refresh: refreshCameras } =
		useCameraDevices(open);

	const {
		rememberDevices,
		selectedCameraId,
		selectedMicId,
		systemAudioEnabled,
		setSelectedCameraId,
		isMicExplicitlyOff,
		handleCameraChange,
		handleMicChange,
		handleSystemAudioChange,
		handleRememberDevicesChange,
	} = useDevicePreferences({
		open,
		availableCameras,
		availableMics,
	});

	const micEnabled = selectedMicId !== null;
	const { requestPermission: requestMicPermission } = useMediaPermission(
		"microphone",
		open,
	);

	useEffect(() => {
		if (micEnabled) setNoMicPromptOpen(false);
	}, [micEnabled]);

	useEffect(() => {
		if (
			recordingMode === "camera" &&
			!selectedCameraId &&
			availableCameras.length > 0
		) {
			setSelectedCameraId(availableCameras[0]?.deviceId ?? null);
		}
	}, [recordingMode, selectedCameraId, availableCameras, setSelectedCameraId]);

	const {
		phase,
		durationMs,
		hasAudioTrack,
		chunkUploads,
		errorDownload,
		canRetryUpload,
		retryUpload,
		prepareNewRecording,
		completedShareUrl,
		recoveredDownloads,
		isSettingUp,
		isMicrophoneUnavailable,
		respondToMicrophoneFailure,
		liveCameraStream,
		isRecording,
		isBusy,
		isRestarting,
		canStartRecording,
		isBrowserSupported,
		unsupportedReason,
		supportsDisplayRecording,
		supportCheckCompleted,
		screenCaptureWarning,
		startRecording,
		pauseRecording,
		resumeRecording,
		stopRecording,
		openCompletedShareUrl,
		restartRecording,
		resetState,
		dismissRecoveredDownload,
		isFreePlan,
		stoppedAtFreeLimit,
		noteLimitUpgradeOpened,
	} = useWebRecorder({
		organisationId,
		folderId,
		selectedMicId,
		micEnabled,
		systemAudioEnabled,
		recordingMode,
		selectedCameraId,
		isProUser: user.isPro,
		onRecordingSurfaceDetected: (mode) => {
			setRecordingMode(mode);
		},
		onDisplayStreamReady: () => {
			const pending = pendingFloatRef.current;
			pendingFloatRef.current = null;
			void pending?.then((floating) => {
				if (!floating) void cameraPreviewRef.current?.float();
			});
		},
		onRecordingStart: handleRecordingStartSound,
		onRecordingStop: handleRecordingStopSound,
		onFreePlanLimitUpgrade: () => limitUpgradeHandlerRef.current?.("auto_stop"),
	});

	const openLimitUpgrade = (placement: "countdown" | "auto_stop") => {
		trackEvent("limit_upgrade_opened", { source: "length_limit", placement });
		noteLimitUpgradeOpened();
		setLimitUpgradeMounted(true);
		setLimitUpgradeOpen(true);
	};
	limitUpgradeHandlerRef.current = openLimitUpgrade;

	useEffect(() => {
		if (
			!supportCheckCompleted ||
			supportsDisplayRecording ||
			recordingMode === "camera"
		) {
			return;
		}

		setRecordingMode("camera");
	}, [supportCheckCompleted, supportsDisplayRecording, recordingMode]);

	const {
		handlePointerDownOutside,
		handleFocusOutside,
		handleInteractOutside,
	} = useDialogInteractions({
		dialogContentRef,
		isRecording,
		isBusy,
	});

	const handleOpenChange = (next: boolean) => {
		if (next && supportCheckCompleted && !isBrowserSupported) {
			toast.error(UNSUPPORTED_BROWSER_MESSAGE);
			return;
		}

		if (!next && isBusy) {
			toast.info("Keep this dialog open while your upload finishes.");
			return;
		}

		if (!next) {
			void resetState();
			setSelectedCameraId(null);
			setRecordingMode("fullscreen");
			setSettingsOpen(false);
			setHowItWorksOpen(false);
			setNoMicPromptOpen(false);
		}
		setOpen(next);
	};

	// A controlled open never passes through handleOpenChange, so the support
	// check runs here as well.
	useEffect(() => {
		if (controlledOpen && supportCheckCompleted && !isBrowserSupported) {
			toast.error(UNSUPPORTED_BROWSER_MESSAGE);
			onOpenChange?.(false);
		}
	}, [controlledOpen, supportCheckCompleted, isBrowserSupported, onOpenChange]);

	const handleStopClick = () => {
		stopRecording().catch((err: unknown) => {
			console.error("Stop recording error", err);
		});
	};

	const beginRecording = useCallback(async () => {
		const floatingCamera =
			recordingMode !== "camera" && selectedCameraId
				? cameraPreviewRef.current
				: null;
		if (recordingMode === "camera") {
			cameraPreviewRef.current?.stopStream();
			await waitForNextFrame();
		}

		// getDisplayMedia is requested before picture in picture because
		// opening a floating camera consumes the click's activation. A browser
		// whose picker consumes it instead gets a second try once sharing starts.
		const starting = startRecording();
		pendingFloatRef.current = floatingCamera?.float() ?? null;
		await starting;
		pendingFloatRef.current = null;
	}, [recordingMode, selectedCameraId, startRecording]);

	const handleStartClick = useCallback(async () => {
		if (
			shouldConfirmNoMicrophone({
				micEnabled,
				micExplicitlyOff: isMicExplicitlyOff(),
			})
		) {
			setNoMicPromptOpen(true);
			return;
		}

		await beginRecording();
	}, [micEnabled, isMicExplicitlyOff, beginRecording]);

	const handleRecordWithoutMicrophone = () => {
		rememberNoMicrophoneAnswered();
		setNoMicPromptOpen(false);
		void beginRecording();
	};

	const handleTurnOnMicrophone = async () => {
		setRequestingMic(true);
		try {
			if (await requestMicPermission()) {
				rememberNoMicrophoneAnswered();
				await refreshMics();
				setNoMicPromptOpen(false);
			}
		} catch (error) {
			console.error("Microphone permission request failed", error);
			toast.error(
				"Unable to access your microphone. Check browser permissions.",
			);
		} finally {
			setRequestingMic(false);
		}
	};

	const handleClose = () => {
		if (!isBusy) {
			handleOpenChange(false);
		}
	};

	const handleSettingsOpen = () => {
		setSettingsOpen(true);
		setHowItWorksOpen(false);
	};

	const handleHowItWorksOpen = () => {
		setHowItWorksOpen(true);
		setSettingsOpen(false);
	};

	const showInProgressBar = isRecording || isBusy || phase === "error";
	const showCameraPreview =
		selectedCameraId &&
		(recordingMode !== "camera" ||
			(!isSettingUp && !isBusy) ||
			liveCameraStream !== null);
	const recordingTimerDisplayMs = isFreePlan
		? Math.max(0, FREE_PLAN_MAX_RECORDING_MS - durationMs)
		: durationMs;
	const showLimitUpgradePrompt = shouldShowLimitUpgradePrompt({
		isFreePlan,
		stoppedAtFreeLimit,
		phase,
	});
	const offerCountdownUpgrade = shouldOfferCountdownUpgrade({
		isFreePlan,
		phase,
		durationMs,
	});

	return (
		<>
			<Dialog open={open} onOpenChange={handleOpenChange}>
				{trigger !== null && (
					<DialogTrigger asChild>
						{trigger ?? (
							<AppButton
								variant={folderId ? "secondary" : "primary"}
								size="sm"
								title={
									folderId
										? "Record in your browser and save to this folder"
										: undefined
								}
							>
								<MonitorIcon className="size-3.5" />
								{folderId ? "Record to folder" : "Record in browser"}
							</AppButton>
						)}
					</DialogTrigger>
				)}
				<DialogContent
					ref={dialogContentRef}
					hideCloseButton
					className="w-[300px] max-w-[calc(100%-32px)]"
					onPointerDownOutside={handlePointerDownOutside}
					onFocusOutside={handleFocusOutside}
					onInteractOutside={handleInteractOutside}
				>
					<DialogTitle className="sr-only">Record in browser</DialogTitle>
					<div className="relative flex flex-col gap-3 p-4 pt-12 text-ui text-fg-1">
						<SettingsButton
							visible={!settingsOpen}
							onClick={handleSettingsOpen}
						/>
						<SettingsPanel
							open={settingsOpen}
							rememberDevices={rememberDevices}
							onClose={() => {
								setSettingsOpen(false);
								dialogContentRef.current?.focus();
							}}
							onRememberDevicesChange={handleRememberDevicesChange}
						/>
						<HowItWorksPanel
							open={howItWorksOpen}
							onClose={() => {
								setHowItWorksOpen(false);
								dialogContentRef.current?.focus();
							}}
						/>
						<WebRecorderDialogHeader isBusy={isBusy} onClose={handleClose} />
						<RecordingModeSelector
							mode={recordingMode}
							disabled={isBusy}
							onModeChange={setRecordingMode}
						/>
						{screenCaptureWarning && (
							<output className="block rounded-lg border border-amber-6 bg-amber-3 px-3 py-2 text-caption text-amber-12">
								{screenCaptureWarning}
							</output>
						)}
						<CameraSelector
							selectedCameraId={selectedCameraId}
							availableCameras={availableCameras}
							dialogOpen={open}
							disabled={isBusy}
							open={cameraSelectOpen}
							onOpenChange={(isOpen) => {
								setCameraSelectOpen(isOpen);
								if (isOpen) {
									setMicSelectOpen(false);
								}
							}}
							onCameraChange={handleCameraChange}
							onRefreshDevices={refreshCameras}
						/>
						{selectedCameraId && recordingMode !== "camera" && (
							<CameraFloatNotice
								state={cameraFloatState}
								recordingMode={recordingMode}
								disabled={isBusy}
								onFloat={() => void cameraPreviewRef.current?.float()}
								onUseFullScreen={() => setRecordingMode("fullscreen")}
							/>
						)}
						<MicrophoneSelector
							selectedMicId={selectedMicId}
							availableMics={availableMics}
							dialogOpen={open}
							disabled={isBusy}
							open={micSelectOpen}
							onOpenChange={(isOpen) => {
								setMicSelectOpen(isOpen);
								if (isOpen) {
									setCameraSelectOpen(false);
								}
							}}
							onMicChange={handleMicChange}
							onRefreshDevices={refreshMics}
						/>
						{recordingMode !== "camera" && (
							<SystemAudioToggle
								enabled={systemAudioEnabled}
								disabled={isBusy}
								recordingMode={recordingMode}
								onToggle={handleSystemAudioChange}
							/>
						)}
						{isMicrophoneUnavailable ? (
							<MicrophoneUnavailablePrompt
								onRespond={respondToMicrophoneFailure}
							/>
						) : noMicPromptOpen ? (
							<NoMicrophonePrompt
								isRequesting={requestingMic}
								onTurnOnMicrophone={handleTurnOnMicrophone}
								onRecordWithout={handleRecordWithoutMicrophone}
							/>
						) : (
							<>
								<RecordingButton
									isRecording={isRecording}
									disabled={
										isRecording ? isRestarting : !canStartRecording || isBusy
									}
									onStart={handleStartClick}
									onStop={handleStopClick}
								/>
								{!user.isPro && !isRecording && !isBusy && (
									<p className="text-caption text-fg-2 text-center">
										Up to {Math.floor(FREE_PLAN_MAX_RECORDING_MS / 60000)}{" "}
										minutes on Free.
									</p>
								)}
							</>
						)}
						{!isBrowserSupported && unsupportedReason && (
							<p
								role="alert"
								className="rounded-lg border border-app-danger-line bg-app-danger-soft px-3 py-2 text-caption text-app-danger-text"
							>
								{unsupportedReason}
							</p>
						)}
						{phase === "completed" && completedShareUrl && (
							<output className="block rounded-lg border border-green-6 bg-green-3 p-3 text-caption text-green-12">
								<p className="font-medium">Share link ready</p>
								<p className="mt-0.5">If it didn't open, open it here.</p>
								<AppButton
									variant="secondary"
									className="mt-3 w-full"
									onClick={openCompletedShareUrl}
								>
									Open link
								</AppButton>
							</output>
						)}
						{showLimitUpgradePrompt && (
							<section
								aria-label="Record longer with Cap Pro"
								className="rounded-lg border border-app-line bg-app-sunken p-3"
							>
								<p className="text-ui font-medium text-fg-1">
									Free recordings stop at {FREE_PLAN_MAX_RECORDING_MS / 60_000}{" "}
									minutes
								</p>
								<p className="mt-0.5 text-caption text-fg-2">
									Cap Pro has no recording limit.
								</p>
								<AppButton
									variant="primary"
									className="mt-3 w-full"
									onClick={() => openLimitUpgrade("auto_stop")}
									onPointerEnter={() => {
										void importUpgradeModal();
									}}
								>
									Upgrade to Cap Pro
								</AppButton>
							</section>
						)}
						{phase === "idle" && recoveredDownloads.length > 0 && (
							<section
								aria-label="From your last session"
								className="rounded-lg border border-app-line p-1"
							>
								<p className="px-2 pt-1.5 pb-1 text-caption font-medium text-fg-1">
									From your last session
								</p>
								<ul className="flex flex-col">
									{recoveredDownloads.map((download) => {
										const saving = download.savingProgress !== undefined;
										return (
											<li
												key={download.id}
												className="flex flex-col gap-1.5 rounded-md px-2 py-1.5 text-caption"
											>
												<div className="flex items-center justify-between gap-3">
													<div className="min-w-0">
														<p className="truncate font-medium text-fg-1 tabular-nums">
															{recoveredRecordingTimeFormatter.format(
																new Date(download.createdAt),
															)}
														</p>
														<p className="text-fg-2">
															{saving
																? `Uploading ${Math.round((download.savingProgress ?? 0) * 100)}%`
																: "Saved on this device"}
														</p>
													</div>
													<div className="flex shrink-0 items-center gap-3">
														<a
															href={download.url}
															download={download.fileName}
															className="hit rounded-sm font-medium text-app-accent-text transition-colors duration-150 hover:text-fg-1 focus-ring"
														>
															Download
														</a>
														{!saving && (
															<button
																type="button"
																className="hit rounded-sm text-fg-2 transition-colors duration-150 hover:text-fg-1 focus-ring"
																onClick={() =>
																	dismissRecoveredDownload(download.id)
																}
															>
																Dismiss
															</button>
														)}
													</div>
												</div>
												{saving && (
													<div className="h-1 overflow-hidden rounded-full bg-app-hover">
														<div
															className="h-full rounded-full bg-app-accent-fill transition-[width] duration-300"
															style={{
																width: `${Math.max(4, Math.round((download.savingProgress ?? 0) * 100))}%`,
															}}
														/>
													</div>
												)}
											</li>
										);
									})}
								</ul>
							</section>
						)}
						<HowItWorksButton onClick={handleHowItWorksOpen} />
					</div>
				</DialogContent>
			</Dialog>
			{showInProgressBar && (
				<InProgressRecordingBar
					phase={phase}
					durationMs={recordingTimerDisplayMs}
					hasAudioTrack={hasAudioTrack}
					chunkUploads={chunkUploads}
					errorDownload={errorDownload}
					onRetryUpload={canRetryUpload ? retryUpload : undefined}
					onNewRecording={async () => {
						if (await prepareNewRecording()) setOpen(true);
					}}
					shareUrl={completedShareUrl}
					onStop={handleStopClick}
					onPause={pauseRecording}
					onResume={resumeRecording}
					onRestart={restartRecording}
					isRestarting={isRestarting}
					onUpgrade={
						offerCountdownUpgrade
							? () => openLimitUpgrade("countdown")
							: undefined
					}
				/>
			)}
			{limitUpgradeMounted && (
				<UpgradeModal
					open={limitUpgradeOpen}
					onOpenChange={setLimitUpgradeOpen}
					source="length_limit"
					checkoutInNewTab={checkoutNeedsNewTab(phase)}
				/>
			)}
			{showCameraPreview && (
				<CameraPreviewWindow
					ref={cameraPreviewRef}
					cameraId={selectedCameraId}
					stream={recordingMode === "camera" ? liveCameraStream : null}
					onClose={() => handleCameraChange(null)}
					floatEnabled={recordingMode !== "camera"}
					onFloatStateChange={setCameraFloatState}
				/>
			)}
		</>
	);
};
