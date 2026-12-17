"use client";

import { Switch } from "@cap/ui";
import clsx from "clsx";
import {
	AlertTriangle,
	Archive,
	CalendarClock,
	Clock,
	Lock,
	Trash2,
} from "lucide-react";
import { type KeyboardEvent, type RefObject, useId, useRef } from "react";
import { Icon } from "@/components/app-ui/icon";
import {
	formatExpiryBadge,
	formatExpiryCountdownLong,
	formatExpiryDateTime,
	LINK_EXPIRY_ACTION_META,
	LINK_EXPIRY_ACTIONS,
	LINK_EXPIRY_PRESETS,
	type LinkExpiryAction,
	type LinkExpiryPresetId,
	MIN_LINK_EXPIRY_LEAD_MS,
	toDateTimeLocalValue,
} from "@/lib/link-expiry";

export const LINK_EXPIRY_ACTION_ICONS = {
	private: Lock,
	archive: Archive,
	delete: Trash2,
} as const;

export interface LinkExpirySectionProps {
	enabled: boolean;
	onEnabledChange: (enabled: boolean) => void;
	preset: LinkExpiryPresetId | "custom";
	onSelectPreset: (preset: LinkExpiryPresetId | "custom") => void;
	customValue: string;
	onCustomValueChange: (value: string) => void;
	expiresAt: Date | null;
	action: LinkExpiryAction;
	onActionChange: (action: LinkExpiryAction) => void;
	isPublic: boolean;
	previouslyExpiredAt?: Date | null;
	pendingDelete?: boolean;
	validationError?: string | null;
	sectionRef?: RefObject<HTMLElement | null>;
}

const PRESET_CHOICES: ReadonlyArray<{
	id: LinkExpiryPresetId | "custom";
	shortLabel: string;
	ariaLabel: string;
}> = [
	...LINK_EXPIRY_PRESETS.map((preset) => ({
		id: preset.id,
		shortLabel: preset.shortLabel,
		ariaLabel: `Expire after ${preset.label}`,
	})),
	{
		id: "custom",
		shortLabel: "Custom",
		ariaLabel: "Choose custom expiration date and time",
	},
];

export function LinkExpirySection({
	enabled,
	onEnabledChange,
	preset,
	onSelectPreset,
	customValue,
	onCustomValueChange,
	expiresAt,
	action,
	onActionChange,
	isPublic,
	previouslyExpiredAt = null,
	pendingDelete = false,
	validationError = null,
	sectionRef,
}: LinkExpirySectionProps) {
	const id = useId();
	const actionRefs = useRef(new Map<LinkExpiryAction, HTMLButtonElement>());
	const availableActions = LINK_EXPIRY_ACTIONS.filter(
		(candidate) => candidate !== "private" || isPublic,
	);

	const activeMeta = LINK_EXPIRY_ACTION_META[action];
	const liveBadge =
		enabled && expiresAt && !validationError
			? formatExpiryBadge(expiresAt, action)
			: null;

	const headerDescription = pendingDelete
		? "Expired and queued for permanent deletion."
		: enabled && expiresAt && !validationError
			? `${activeMeta.sentenceVerb} on ${formatExpiryDateTime(expiresAt)}`
			: enabled && validationError
				? validationError
				: "Automatically make private, archive, or delete after a set time";

	const minDateTimeLocal = toDateTimeLocalValue(
		new Date(Date.now() + MIN_LINK_EXPIRY_LEAD_MS),
	);

	const handleActionGroupKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		const step =
			event.key === "ArrowDown" || event.key === "ArrowRight"
				? 1
				: event.key === "ArrowUp" || event.key === "ArrowLeft"
					? -1
					: 0;
		if (!step || availableActions.length === 0) return;
		event.preventDefault();
		const currentIndex = availableActions.indexOf(action);
		const safeIndex = currentIndex >= 0 ? currentIndex : 0;
		const next =
			availableActions[
				(safeIndex + step + availableActions.length) % availableActions.length
			];
		if (!next) return;
		onActionChange(next);
		actionRefs.current.get(next)?.focus();
	};

	return (
		<section ref={sectionRef} className="py-5">
			<label
				htmlFor={`${id}-switch`}
				className={clsx(
					"flex gap-3 justify-between items-center",
					pendingDelete ? "cursor-not-allowed opacity-75" : "cursor-pointer",
				)}
			>
				<span className="flex flex-col min-w-0">
					<span className="flex flex-wrap gap-1.5 items-center">
						<span id={`${id}-title`} className="font-medium text-ui text-fg-1">
							Auto-expire link
						</span>
						{liveBadge && !pendingDelete && (
							<span
								className={clsx(
									"inline-flex gap-1 items-center px-1.5 py-0.5 rounded-full font-medium tabular-nums text-micro",
									action === "delete"
										? "bg-app-danger-soft text-app-danger-text ring-1 ring-inset ring-app-danger-line"
										: "bg-app-accent-soft text-app-accent-text",
								)}
							>
								<Icon
									icon={LINK_EXPIRY_ACTION_ICONS[action]}
									size={12}
									strokeWidth={1.75}
								/>
								{liveBadge}
							</span>
						)}
						{!enabled && !pendingDelete && previouslyExpiredAt && (
							<span className="inline-flex gap-1 items-center px-1.5 py-0.5 rounded-full text-micro text-fg-2 bg-app-sunken ring-1 ring-inset ring-app-line">
								<Icon icon={Clock} size={12} className="text-fg-3" />
								Expired {formatExpiryDateTime(previouslyExpiredAt)}
							</span>
						)}
					</span>
					<span
						id={`${id}-desc`}
						className={clsx(
							"text-caption",
							enabled && validationError ? "text-app-danger-text" : "text-fg-2",
						)}
					>
						{headerDescription}
					</span>
				</span>
				<Switch
					id={`${id}-switch`}
					aria-labelledby={`${id}-title`}
					aria-describedby={`${id}-desc`}
					checked={enabled}
					disabled={pendingDelete}
					onCheckedChange={onEnabledChange}
				/>
			</label>

			{pendingDelete && (
				<div className="flex gap-2 items-start px-3 py-2.5 mt-3 rounded-xl border border-app-danger-line bg-app-danger-soft text-caption text-app-danger-text">
					<Icon icon={AlertTriangle} size={14} className="mt-0.5 shrink-0" />
					<p className="min-w-0">
						This Cap passed its scheduled deletion time and can no longer be
						edited.
					</p>
				</div>
			)}

			{enabled && !pendingDelete && (
				<div className="p-3.5 mt-3 space-y-3.5 rounded-xl border border-app-line bg-app-sunken/75 shadow-[inset_0_1px_0_rgba(255,255,255,0.06)]">
					<div className="space-y-1.5">
						<span
							id={`${id}-when`}
							className="block font-medium text-caption text-fg-2"
						>
							Expire after
						</span>
						<fieldset
							aria-labelledby={`${id}-when`}
							className="grid grid-cols-5 gap-1 p-1 m-0 border-0 rounded-lg bg-app-surface/75 ring-1 ring-inset ring-app-line"
						>
							{PRESET_CHOICES.map((choice) => {
								const selected = preset === choice.id;
								return (
									<button
										key={choice.id}
										type="button"
										aria-pressed={selected}
										aria-label={choice.ariaLabel}
										onClick={() => onSelectPreset(choice.id)}
										className={clsx(
											"h-7 rounded-md text-caption tabular-nums transition-all duration-150 ease-snap focus-ring",
											selected
												? "bg-app-raised font-medium text-fg-1 shadow-app-xs ring-1 ring-inset ring-app-line-strong"
												: "text-fg-2 hover:text-fg-1 hover:bg-app-hover/70",
										)}
									>
										{choice.shortLabel}
									</button>
								);
							})}
						</fieldset>

						{preset === "custom" && (
							<div className="pt-1 space-y-1">
								<label htmlFor={`${id}-custom-date`} className="sr-only">
									Expiration date and time
								</label>
								<div className="relative">
									<Icon
										icon={CalendarClock}
										size={14}
										className="absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none text-fg-3"
									/>
									<input
										id={`${id}-custom-date`}
										type="datetime-local"
										value={customValue}
										min={minDateTimeLocal}
										aria-invalid={Boolean(validationError) || undefined}
										onChange={(event) =>
											onCustomValueChange(event.target.value)
										}
										className={clsx(
											"w-full h-9 pl-9 pr-3 rounded-lg border bg-app-surface text-ui text-fg-1 tabular-nums transition-colors duration-150 focus-ring",
											validationError
												? "border-app-danger-line"
												: "border-app-line-strong hover:border-fg-3/50",
										)}
									/>
								</div>
								{validationError && (
									<p className="text-caption text-app-danger-text">
										{validationError}
									</p>
								)}
							</div>
						)}
					</div>

					<div className="space-y-1.5">
						<span
							id={`${id}-then`}
							className="block font-medium text-caption text-fg-2"
						>
							When it expires
						</span>
						<div
							role="radiogroup"
							aria-labelledby={`${id}-then`}
							onKeyDown={handleActionGroupKeyDown}
							className="flex flex-col gap-1.5"
						>
							{LINK_EXPIRY_ACTIONS.map((candidate) => {
								const meta = LINK_EXPIRY_ACTION_META[candidate];
								const ActionIcon = LINK_EXPIRY_ACTION_ICONS[candidate];
								const disabled = candidate === "private" && !isPublic;
								const checked = action === candidate && !disabled;
								const isDanger = Boolean(meta.danger);

								return (
									// biome-ignore lint/a11y/useSemanticElements: full-card option acting as one radio of the group.
									<button
										key={candidate}
										ref={(node) => {
											if (node) actionRefs.current.set(candidate, node);
											else actionRefs.current.delete(candidate);
										}}
										type="button"
										role="radio"
										aria-checked={checked}
										aria-disabled={disabled || undefined}
										disabled={disabled}
										tabIndex={checked ? 0 : -1}
										onClick={() => {
											if (!disabled) onActionChange(candidate);
										}}
										className={clsx(
											"flex gap-2.5 items-center px-2.5 py-2 w-full text-left rounded-lg border transition-all duration-150 ease-snap focus-ring",
											disabled
												? "border-transparent bg-transparent opacity-50 cursor-not-allowed"
												: checked
													? isDanger
														? "border-app-danger-line bg-app-danger-soft shadow-app-xs"
														: "border-app-accent/45 bg-app-raised shadow-app-xs"
													: "border-transparent bg-app-surface/45 hover:bg-app-surface hover:border-app-line",
										)}
									>
										<span
											aria-hidden
											className={clsx(
												"grid place-items-center rounded-lg size-7 shrink-0 ring-1 ring-inset transition-colors duration-150",
												checked
													? isDanger
														? "bg-app-danger-soft text-app-danger-text ring-app-danger-line"
														: "bg-app-accent-soft text-app-accent-text ring-app-accent/25"
													: "bg-app-surface text-fg-3 ring-app-line",
											)}
										>
											<Icon icon={ActionIcon} size={14} />
										</span>
										<span className="flex-1 min-w-0">
											<span className="flex gap-1.5 items-center">
												<span
													className={clsx(
														"font-medium text-ui",
														checked && isDanger
															? "text-app-danger-text"
															: "text-fg-1",
													)}
												>
													{meta.label}
												</span>
												{disabled && (
													<span className="px-1.5 py-0.5 rounded text-micro text-fg-3 bg-app-surface ring-1 ring-inset ring-app-line">
														Already private
													</span>
												)}
											</span>
											<span className="block text-caption text-fg-2">
												{meta.description}
											</span>
										</span>
										<span
											aria-hidden
											className={clsx(
												"grid place-items-center rounded-full border transition-colors duration-150 size-4 shrink-0",
												checked
													? isDanger
														? "border-app-danger bg-app-danger"
														: "border-app-accent bg-app-accent"
													: "border-app-line-strong bg-app-surface",
											)}
										>
											{checked && (
												<span className="bg-white rounded-full size-1.5" />
											)}
										</span>
									</button>
								);
							})}
						</div>
					</div>

					{expiresAt && !validationError && (
						<div
							className={clsx(
								"flex gap-2 items-center px-2.5 py-2 rounded-lg border text-caption tabular-nums",
								action === "delete"
									? "border-app-danger-line bg-app-danger-soft text-app-danger-text"
									: "border-app-line bg-app-surface/90 text-fg-2",
							)}
						>
							<Icon
								icon={action === "delete" ? AlertTriangle : Clock}
								size={14}
								className={clsx(
									"shrink-0",
									action === "delete" ? "text-app-danger-text" : "text-fg-3",
								)}
							/>
							<p className="min-w-0 leading-snug">
								<span
									className={clsx(
										"font-medium",
										action === "delete" ? "text-app-danger-text" : "text-fg-1",
									)}
								>
									{activeMeta.sentenceVerb}
								</span>{" "}
								on {formatExpiryDateTime(expiresAt)} ·{" "}
								{formatExpiryCountdownLong(expiresAt)}
								{action === "delete" ? " · Cannot be undone" : ""}
							</p>
						</div>
					)}
				</div>
			)}
		</section>
	);
}
