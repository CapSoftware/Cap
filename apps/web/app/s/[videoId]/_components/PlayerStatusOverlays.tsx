"use client";

import { AlertCircle, Loader2 } from "lucide-react";
import { motion } from "motion/react";
import type { ReactNode } from "react";
import { Icon } from "@/components/app-ui/icon";
import styles from "./EarlyUploadOverlay.module.css";

export type ProgressPhase = "uploading" | "processing" | "generating_thumbnail";

const PHASE_TITLE: Record<ProgressPhase, string> = {
	uploading: "Uploading",
	processing: "Processing",
	generating_thumbnail: "Finishing up",
};

export function UploadStatusOverlay({
	phase,
	progress,
}: {
	phase: ProgressPhase;
	progress: number | null | undefined;
}) {
	const percent =
		progress != null && Number.isFinite(progress) && progress > 0
			? Math.min(100, Math.round(progress))
			: null;

	return (
		<motion.div
			key="upload-status"
			initial={{ opacity: 0 }}
			animate={{ opacity: 1 }}
			exit={{ opacity: 0 }}
			transition={{ duration: 0.15 }}
			className="flex absolute inset-0 z-20 justify-center items-center bg-black/60 rounded-[inherit]"
		>
			<output className={styles.content} aria-live="polite">
				<p className={styles.title}>{PHASE_TITLE[phase]}</p>
				{percent !== null && (
					<>
						<p className={styles.detail} aria-hidden>
							{percent}%
						</p>
						<div
							className={styles.bar}
							role="progressbar"
							aria-label={`${PHASE_TITLE[phase]} progress`}
							aria-valuemin={0}
							aria-valuemax={100}
							aria-valuenow={percent}
						>
							<div
								className={styles.barFill}
								style={{ transform: `scaleX(${percent / 100})` }}
							/>
						</div>
					</>
				)}
				<p className={styles.hint}>This page updates on its own.</p>
			</output>
		</motion.div>
	);
}

/** A playback dead end: one line on the frame and, when there is one, the way out. */
export function PlayerNotice({
	message,
	children,
}: {
	message: ReactNode;
	children?: ReactNode;
}) {
	return (
		<div
			role="alert"
			className="flex absolute inset-0 z-[60] flex-col gap-3 justify-center items-center px-4 text-center bg-[#0b0b0d] rounded-[inherit]"
		>
			<Icon icon={AlertCircle} size={20} className="text-white/70" />
			<p className="mx-auto w-full max-w-[320px] text-ui text-white text-balance">
				{message}
			</p>
			{children && (
				<div className="flex flex-wrap gap-2 justify-center items-center">
					{children}
				</div>
			)}
		</div>
	);
}

export function PendingLabel({
	pending,
	idle,
	busy,
}: {
	pending: boolean;
	idle: string;
	busy: string;
}) {
	return pending ? (
		<>
			<Icon
				icon={Loader2}
				size={14}
				className="animate-spin motion-reduce:animate-none"
			/>
			{busy}
		</>
	) : (
		idle
	);
}

/** Player-notice buttons: 32px on desktop, 40px on touch. */
export const NOTICE_BUTTON_CLASS = "[@media(pointer:coarse)]:h-10";
