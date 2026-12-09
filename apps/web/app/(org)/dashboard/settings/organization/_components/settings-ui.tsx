import clsx from "clsx";
import type { ReactNode } from "react";
import { doodleHost } from "./doodles";

export function SettingsSection({
	anchor,
	title,
	action,
	children,
	className,
}: {
	anchor?: string;
	title: string;
	action?: ReactNode;
	children: ReactNode;
	className?: string;
}) {
	return (
		<section id={anchor} className={clsx("scroll-mt-24", className)}>
			<div className="flex gap-4 justify-between items-center mb-3 min-h-8">
				<h2 className="font-medium text-title-sm text-fg-1">{title}</h2>
				{action}
			</div>
			{children}
		</section>
	);
}

export function SettingsCard({
	children,
	className,
}: {
	children: ReactNode;
	className?: string;
}) {
	return (
		<div
			className={clsx(
				"rounded-xl border divide-y border-app-line divide-app-line bg-app-surface shadow-app-xs",
				className,
			)}
		>
			{children}
		</div>
	);
}

export function SettingsRow({
	anchor,
	icon,
	title,
	description,
	meta,
	control,
	inlineControl = false,
	children,
	className,
}: {
	anchor?: string;
	icon?: ReactNode;
	title: ReactNode;
	description?: ReactNode;
	meta?: ReactNode;
	control?: ReactNode;
	/** Keeps a small control, like a switch, beside the text at every width. */
	inlineControl?: boolean;
	children?: ReactNode;
	className?: string;
}) {
	return (
		<div
			id={anchor}
			className={clsx(
				"px-4 py-4 min-w-0 scroll-mt-24 sm:px-5",
				doodleHost,
				className,
			)}
		>
			<div
				className={clsx(
					"flex gap-4 justify-between",
					inlineControl
						? "flex-nowrap items-start"
						: "flex-wrap gap-y-3 items-center",
				)}
			>
				<div
					className={clsx(
						"flex flex-1 gap-3.5 items-center min-w-0",
						!inlineControl && "basis-64",
					)}
				>
					{/* Hidden on phones so wrapped controls and children share the
					    title's left edge; from sm, children indent sm:pl-[58px]. */}
					{icon && (
						<div className="hidden justify-center items-center rounded-xl sm:flex size-11 shrink-0 bg-app-sunken">
							{icon}
						</div>
					)}
					<div className="flex flex-col gap-0.5 min-w-0">
						<div className="flex flex-wrap gap-x-2 gap-y-1 items-center font-medium text-body text-fg-1">
							{title}
							{meta}
						</div>
						{description && (
							<p className="break-words text-ui text-fg-2 text-pretty">
								{description}
							</p>
						)}
					</div>
				</div>
				{control &&
					(inlineControl ? (
						<div className="flex shrink-0 items-center pt-0.5">{control}</div>
					) : (
						<div className="flex flex-wrap gap-2 items-center max-w-full min-w-0">
							{control}
						</div>
					))}
			</div>
			{children}
		</div>
	);
}

export function ProChip() {
	return (
		<span className="inline-flex items-center px-1.5 h-[18px] font-medium rounded border text-micro border-app-line bg-app-sunken text-fg-2">
			Pro
		</span>
	);
}

// Inputs get their height, frame, fill and focus ring from the app theme.
export const settingsFieldClass = "font-normal";

const chipTones = {
	neutral: "bg-app-sunken text-fg-2",
	positive: "bg-green-3 text-green-11",
	warning: "bg-amber-3 text-amber-11",
	danger: "bg-app-danger-soft text-app-danger-text",
};

export function StatusChip({
	tone = "neutral",
	children,
}: {
	tone?: keyof typeof chipTones;
	children: ReactNode;
}) {
	return (
		<span
			className={clsx(
				"inline-flex items-center px-2 h-5 font-medium whitespace-nowrap rounded-md text-caption",
				chipTones[tone],
			)}
		>
			{children}
		</span>
	);
}

export function SettingsNotice({
	tone = "neutral",
	role,
	children,
}: {
	tone?: "neutral" | "danger";
	role?: "alert" | "status";
	children: ReactNode;
}) {
	return (
		<div
			role={role}
			className={clsx(
				"p-3 rounded-lg border text-body break-words",
				tone === "danger"
					? "border-app-danger-line bg-app-danger-soft text-app-danger-text"
					: "border-app-line bg-app-sunken text-fg-2",
			)}
		>
			{children}
		</div>
	);
}
