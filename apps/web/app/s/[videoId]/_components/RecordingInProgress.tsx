"use client";

import { LogoSpinner } from "@cap/ui";

export function RecordingInProgressOverlay({
	onConfirmStopped,
	isConfirmingStopped = false,
	confirmStoppedError,
	canConfirmStopped = true,
	className,
	variant = "solid",
}: {
	onConfirmStopped: () => void;
	isConfirmingStopped?: boolean;
	confirmStoppedError?: string | null;
	/** Only the person who can finish the recording gets the button. */
	canConfirmStopped?: boolean;
	className?: string;
	variant?: "solid" | "overlay";
}) {
	const backgroundClassName =
		variant === "overlay" ? "bg-black/70 backdrop-blur-[1px]" : "bg-black";

	return (
		<output
			className={`flex flex-col gap-2 justify-center items-center px-6 text-center rounded-xl ${backgroundClassName} ${className ?? ""}`}
		>
			<div className="flex gap-2.5 items-center">
				<span className="flex relative size-2.5">
					<span className="absolute inline-flex w-full h-full rounded-full opacity-75 bg-app-record motion-safe:animate-ping" />
					<span className="inline-flex relative rounded-full size-2.5 bg-app-record" />
				</span>
				<span className="font-medium text-white text-title-sm">
					Recording in progress
				</span>
			</div>
			<p className="max-w-xs text-body text-white/70">
				{canConfirmStopped
					? "This plays here as soon as the recording stops."
					: "This is still recording. It plays here when it's done."}
			</p>
			{canConfirmStopped && (
				<button
					type="button"
					onClick={onConfirmStopped}
					disabled={isConfirmingStopped}
					className="inline-flex items-center px-3 mt-1 h-8 rounded-full transition-colors duration-150 ease-snap text-ui text-white/70 hover:bg-white/10 hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/70 disabled:opacity-50 max-sm:h-10"
				>
					{isConfirmingStopped ? "Finishing…" : "I've stopped recording"}
				</button>
			)}
			{confirmStoppedError && (
				<p role="alert" className="max-w-xs text-caption text-red-200">
					{confirmStoppedError}
				</p>
			)}
		</output>
	);
}

export function PreparingVideoOverlay({
	className,
	label = "Preparing video…",
}: {
	className?: string;
	label?: string;
}) {
	return (
		<output
			className={`flex flex-col gap-3 justify-center items-center bg-black rounded-xl ${className ?? ""}`}
		>
			<LogoSpinner className="w-8 h-auto motion-safe:animate-spin sm:w-10" />
			<p className="text-body text-white/70">{label}</p>
		</output>
	);
}
