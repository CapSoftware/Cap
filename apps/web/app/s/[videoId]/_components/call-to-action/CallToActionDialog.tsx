"use client";

import { Dialog, DialogContent, DialogTitle, Switch } from "@cap/ui";
import type { Organisation, Video } from "@cap/web-domain";
import clsx from "clsx";
import { Check, Link2, Pipette, Play, X } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import {
	type ReactNode,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { updateOrganizationCallToAction } from "@/actions/organization/default-call-to-action";
import { updateVideoCallToAction } from "@/actions/videos/call-to-action";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import {
	type CallToActionErrors,
	type CallToActionSource,
	CTA_COLOR_PRESETS,
	CTA_HEADLINE_MAX_LENGTH,
	CTA_LABEL_MAX_LENGTH,
	CTA_LABEL_SUGGESTIONS,
	DEFAULT_CTA_COLOR,
	normalizeCallToActionUrl,
	normalizeHexColor,
	type ShareCallToAction,
	validateCallToAction,
} from "@/lib/share-call-to-action";
import {
	CallToActionCornerCard,
	CallToActionEndScreen,
} from "./CallToActionSurfaces";

type PreviewMode = "end" | "playing";

export type CallToActionDialogTarget =
	| {
			kind: "video";
			videoId: Video.VideoId;
			source: CallToActionSource | null;
			workspaceCallToAction: ShareCallToAction | null;
	  }
	| {
			kind: "workspace";
			organizationId: Organisation.OrganisationId;
			includeExisting: boolean;
	  };

type PendingAction = "save" | "remove" | "inherit";

type FormState = {
	label: string;
	url: string;
	headline: string;
	color: string;
	showWhilePlaying: boolean;
};

const EMPTY_FORM: FormState = {
	label: "",
	url: "",
	headline: "",
	color: DEFAULT_CTA_COLOR,
	showWhilePlaying: true,
};

const PREVIEW_PLACEHOLDER_LABEL = "Book a call";

function formFromCallToAction(
	cta: ShareCallToAction | null,
	brandColor: string | null,
): FormState {
	if (!cta)
		return brandColor ? { ...EMPTY_FORM, color: brandColor } : EMPTY_FORM;
	return {
		label: cta.label,
		url: cta.url,
		headline: cta.headline ?? "",
		color: cta.color,
		showWhilePlaying: cta.showWhilePlaying,
	};
}

function useVideoThumbnail(videoId: Video.VideoId | null, enabled: boolean) {
	const [thumbnail, setThumbnail] = useState<string | null>(null);

	useEffect(() => {
		if (!enabled || !videoId) return;
		const controller = new AbortController();
		fetch(`/api/thumbnail?videoId=${encodeURIComponent(videoId)}`, {
			signal: controller.signal,
		})
			.then((response) => (response.ok ? response.json() : null))
			.then((body: unknown) => {
				if (
					body &&
					typeof body === "object" &&
					"screen" in body &&
					typeof body.screen === "string"
				) {
					setThumbnail(body.screen);
				}
			})
			.catch(() => {});
		return () => controller.abort();
	}, [enabled, videoId]);

	return thumbnail;
}

export function CallToActionDialog({
	open,
	onOpenChange,
	target,
	callToAction,
	onSaved,
	onUpgradeRequest,
	brandColor = null,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	target: CallToActionDialogTarget;
	callToAction: ShareCallToAction | null;
	onSaved?: (callToAction: ShareCallToAction | null) => void;
	onUpgradeRequest: () => void;
	brandColor?: string | null;
}) {
	const isWorkspace = target.kind === "workspace";
	const videoSource = target.kind === "video" ? target.source : null;
	const workspaceCallToAction =
		target.kind === "video" ? target.workspaceCallToAction : null;
	const initialIncludeExisting =
		target.kind === "workspace" ? target.includeExisting : false;
	const [form, setForm] = useState<FormState>(() =>
		formFromCallToAction(callToAction, brandColor),
	);
	const [includeExisting, setIncludeExisting] = useState(
		initialIncludeExisting,
	);
	const [errors, setErrors] = useState<CallToActionErrors>({});
	const [touched, setTouched] = useState<Record<string, boolean>>({});
	const [previewMode, setPreviewMode] = useState<PreviewMode>("end");
	const [pending, setPending] = useState<PendingAction | null>(null);
	const labelInputRef = useRef<HTMLInputElement>(null);
	const thumbnail = useVideoThumbnail(
		target.kind === "video" ? target.videoId : null,
		open,
	);
	const ids = {
		label: useId(),
		url: useId(),
		headline: useId(),
		playing: useId(),
		existing: useId(),
		form: useId(),
	};

	const wasOpenRef = useRef(false);
	useEffect(() => {
		const opening = open && !wasOpenRef.current;
		wasOpenRef.current = open;
		if (!opening) return;
		setForm(formFromCallToAction(callToAction, brandColor));
		setIncludeExisting(initialIncludeExisting);
		setErrors({});
		setTouched({});
		setPreviewMode("end");
		setPending(null);
	}, [open, callToAction, brandColor, initialIncludeExisting]);

	const liveErrors = useMemo(() => {
		const result = validateCallToAction(form);
		return result.ok ? {} : result.errors;
	}, [form]);

	const visibleError = (field: keyof CallToActionErrors) =>
		errors[field] ?? (touched[field] ? liveErrors[field] : undefined);

	const previewCta: ShareCallToAction = {
		label: form.label.trim() || PREVIEW_PLACEHOLDER_LABEL,
		url: normalizeCallToActionUrl(form.url) ?? "https://cap.so",
		headline: form.headline.trim() || null,
		color: normalizeHexColor(form.color) ?? DEFAULT_CTA_COLOR,
		showWhilePlaying: form.showWhilePlaying,
	};

	const update = <K extends keyof FormState>(key: K, value: FormState[K]) => {
		setForm((previous) => ({ ...previous, [key]: value }));
		if (key in errors) {
			setErrors((previous) => ({ ...previous, [key]: undefined }));
		}
	};

	const markTouched = (field: string) =>
		setTouched((previous) => ({ ...previous, [field]: true }));

	const usesWorkspaceDefault = videoSource === "workspace";
	const isEditing = isWorkspace
		? callToAction !== null
		: videoSource === "video";
	const busy = pending !== null;

	const saveChange = (input: FormState) =>
		target.kind === "workspace"
			? updateOrganizationCallToAction(target.organizationId, {
					...input,
					includeExisting,
				})
			: updateVideoCallToAction(target.videoId, input);

	const removeChange = (action: "remove" | "inherit") =>
		target.kind === "workspace"
			? updateOrganizationCallToAction(target.organizationId, null)
			: updateVideoCallToAction(
					target.videoId,
					action === "inherit" ? null : "off",
				);

	const handleSave = async () => {
		const result = validateCallToAction(form);
		if (!result.ok) {
			setErrors(result.errors);
			setTouched({ label: true, url: true, headline: true });
			return;
		}
		setPending("save");
		try {
			const response = await saveChange(form);
			if (!response.success) {
				if (response.upgradeRequired) {
					onOpenChange(false);
					onUpgradeRequest();
					return;
				}
				setErrors(response.errors);
				return;
			}
			toast.success(
				isWorkspace
					? isEditing
						? "Default call to action updated"
						: "Default call to action saved"
					: isEditing
						? "Call to action updated"
						: "Call to action added",
			);
			onSaved?.(response.callToAction);
			onOpenChange(false);
		} catch {
			toast.error("Couldn't save your call to action");
		} finally {
			setPending(null);
		}
	};

	const handleRemove = async (action: "remove" | "inherit") => {
		setPending(action);
		try {
			const response = await removeChange(action);
			if (!response.success) {
				if (response.upgradeRequired) {
					onOpenChange(false);
					onUpgradeRequest();
				} else {
					toast.error("Couldn't update your call to action");
				}
				return;
			}
			toast.success(
				action === "inherit"
					? "Using the workspace default"
					: isWorkspace
						? "Default call to action removed"
						: usesWorkspaceDefault
							? "Call to action turned off for this video"
							: "Call to action removed",
			);
			onSaved?.(action === "inherit" ? workspaceCallToAction : null);
			onOpenChange(false);
		} catch {
			toast.error("Couldn't update your call to action");
		} finally {
			setPending(null);
		}
	};

	const workspaceNotice =
		target.kind === "video" && workspaceCallToAction
			? usesWorkspaceDefault
				? {
						text: "This video uses your workspace default. Saving here gives it its own.",
						action: null,
					}
				: videoSource === "off"
					? {
							text: "Call to action is off for this video.",
							action: "Use workspace default",
						}
					: {
							text: "This video has its own call to action.",
							action: "Use workspace default",
						}
			: null;

	return (
		<Dialog open={open} onOpenChange={(next) => !busy && onOpenChange(next)}>
			<DialogContent
				hideCloseButton
				aria-describedby={undefined}
				onOpenAutoFocus={(event) => {
					event.preventDefault();
					labelInputRef.current?.focus();
				}}
				className="flex max-h-[calc(100dvh-2rem)] w-[calc(100vw-2rem)] max-w-[920px] flex-col overflow-hidden max-md:overflow-y-auto max-md:overscroll-contain md:flex-row"
			>
				{/* On phones the form comes first and the preview follows it, above
				    the footer; the right column's parts join this flex column. */}
				<section className="relative flex shrink-0 flex-col gap-4 bg-app-sunken p-5 max-md:order-4 max-md:border-t max-md:border-app-line md:w-[54%] md:border-r md:border-app-line md:p-6">
					<div className="flex items-center">
						<div
							role="tablist"
							aria-label="Preview"
							className="flex items-center gap-0.5 rounded-lg bg-app-press p-0.5"
						>
							{(
								[
									{ id: "end", label: "End of video" },
									{ id: "playing", label: "While playing" },
								] as const
							).map((mode) => (
								<button
									key={mode.id}
									type="button"
									role="tab"
									aria-selected={previewMode === mode.id}
									onClick={() => setPreviewMode(mode.id)}
									className={clsx(
										"relative h-7 rounded-md px-2.5 text-ui font-medium transition-colors duration-150 focus-ring",
										previewMode === mode.id
											? "text-fg-1"
											: "text-fg-2 hover:text-fg-1",
									)}
								>
									{previewMode === mode.id && (
										<motion.span
											layoutId="cta-preview-mode"
											className="absolute inset-0 rounded-md bg-app-surface shadow-app-xs"
											transition={{
												type: "spring",
												stiffness: 500,
												damping: 38,
											}}
										/>
									)}
									<span className="relative">{mode.label}</span>
								</button>
							))}
						</div>
					</div>

					<div className="flex flex-1 flex-col justify-center gap-4">
						<PreviewStage
							cta={previewCta}
							mode={previewMode}
							thumbnail={thumbnail}
							plainBackdrop={isWorkspace}
							onEnableWhilePlaying={() => update("showWhilePlaying", true)}
						/>

						<p className="text-caption text-fg-2">
							{previewMode === "end"
								? "Shown over the last frame when your video finishes."
								: form.showWhilePlaying
									? "Slides into the corner a few seconds in. Viewers can close it."
									: "Turn on “Show while playing” to add the corner card."}
						</p>
					</div>
				</section>

				<section className="flex min-h-0 flex-1 flex-col max-md:contents">
					<header className="flex shrink-0 items-start gap-3 border-b border-app-line px-5 py-4 max-md:order-1">
						<div className="min-w-0 flex-1">
							<DialogTitle className="text-title-sm font-medium text-fg-1">
								{isWorkspace ? "Default call to action" : "Call to action"}
							</DialogTitle>
							<p className="text-ui text-fg-2">
								{isWorkspace
									? "Added to new videos in this workspace. Owners can change it on any video."
									: "Give viewers a next step, right on your video."}
							</p>
						</div>
						<AppButton
							variant="ghost"
							square
							onClick={() => onOpenChange(false)}
							disabled={busy}
							aria-label="Close"
							className="-mr-2 -mt-1.5"
						>
							<Icon icon={X} size={16} />
						</AppButton>
					</header>

					{workspaceNotice && (
						<div className="flex shrink-0 items-center gap-3 border-b border-app-line px-5 py-2.5 max-md:order-2">
							<p className="min-w-0 flex-1 text-caption text-fg-2">
								{workspaceNotice.text}
							</p>
							{workspaceNotice.action && (
								<AppButton
									variant="ghost"
									size="sm"
									onClick={() => void handleRemove("inherit")}
									disabled={busy}
									className="shrink-0 text-app-accent-text hover:text-app-accent-text"
								>
									{pending === "inherit"
										? "Switching…"
										: workspaceNotice.action}
								</AppButton>
							)}
						</div>
					)}

					<form
						id={ids.form}
						className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto p-5 max-md:order-3 max-md:flex-none max-md:overflow-visible [&>*]:shrink-0"
						onSubmit={(event) => {
							event.preventDefault();
							void handleSave();
						}}
					>
						<Field
							id={ids.label}
							label="Button text"
							error={visibleError("label")}
							counter={
								form.label.length > CTA_LABEL_MAX_LENGTH - 10
									? `${form.label.length}/${CTA_LABEL_MAX_LENGTH}`
									: undefined
							}
						>
							<TextInput
								ref={labelInputRef}
								id={ids.label}
								value={form.label}
								placeholder="Book a call"
								maxLength={CTA_LABEL_MAX_LENGTH + 10}
								invalid={Boolean(visibleError("label"))}
								onChange={(value) => update("label", value)}
								onBlur={() => form.label && markTouched("label")}
							/>
							<div className="flex flex-wrap gap-1.5 pt-0.5">
								{CTA_LABEL_SUGGESTIONS.map((suggestion) => (
									<button
										key={suggestion}
										type="button"
										onClick={() => update("label", suggestion)}
										className={clsx(
											"h-7 rounded-full px-2.5 text-caption font-medium transition-colors duration-150 focus-ring",
											form.label === suggestion
												? "bg-app-accent-soft text-app-accent-text"
												: "bg-app-sunken text-fg-2 hover:bg-app-hover hover:text-fg-1",
										)}
									>
										{suggestion}
									</button>
								))}
							</div>
						</Field>

						<Field id={ids.url} label="Link" error={visibleError("url")}>
							<TextInput
								id={ids.url}
								value={form.url}
								placeholder="cal.com/you"
								inputMode="url"
								autoComplete="url"
								spellCheck={false}
								icon={<Icon icon={Link2} size={16} />}
								invalid={Boolean(visibleError("url"))}
								onChange={(value) => update("url", value)}
								onBlur={() => {
									if (!form.url.trim()) return;
									markTouched("url");
									const normalized = normalizeCallToActionUrl(form.url);
									if (normalized) update("url", normalized);
								}}
							/>
						</Field>

						<Field
							id={ids.headline}
							label="Headline"
							optional
							error={visibleError("headline")}
							counter={
								form.headline.length > CTA_HEADLINE_MAX_LENGTH - 15
									? `${form.headline.length}/${CTA_HEADLINE_MAX_LENGTH}`
									: undefined
							}
						>
							<TextInput
								id={ids.headline}
								value={form.headline}
								placeholder="Want to see it in action?"
								maxLength={CTA_HEADLINE_MAX_LENGTH + 20}
								invalid={Boolean(visibleError("headline"))}
								onChange={(value) => update("headline", value)}
								onBlur={() => markTouched("headline")}
							/>
						</Field>

						<div className="flex flex-col gap-2">
							<p className="text-ui font-medium text-fg-1">Button color</p>
							<ColorPicker
								value={form.color}
								onChange={(color) => update("color", color)}
								brandColor={brandColor}
							/>
						</div>

						<label
							htmlFor={ids.playing}
							className="flex cursor-pointer items-center gap-4"
							onPointerEnter={() => setPreviewMode("playing")}
						>
							<span className="flex min-w-0 flex-1 flex-col gap-0.5">
								<span className="text-ui font-medium text-fg-1">
									Show while playing
								</span>
								<span className="text-caption text-fg-2">
									A small card in the corner on larger screens
								</span>
							</span>
							<Switch
								id={ids.playing}
								checked={form.showWhilePlaying}
								onCheckedChange={(checked) => {
									update("showWhilePlaying", checked);
									setPreviewMode("playing");
								}}
							/>
						</label>

						{isWorkspace && (
							<label
								htmlFor={ids.existing}
								className="flex cursor-pointer items-center gap-4"
							>
								<span className="flex min-w-0 flex-1 flex-col gap-0.5">
									<span className="text-ui font-medium text-fg-1">
										Also show on existing videos
									</span>
									<span className="text-caption text-fg-2">
										Older videos without their own call to action
									</span>
								</span>
								<Switch
									id={ids.existing}
									checked={includeExisting}
									onCheckedChange={setIncludeExisting}
								/>
							</label>
						)}
					</form>

					<footer className="flex shrink-0 items-center gap-2 border-t border-app-line bg-app-raised px-5 py-3 max-md:sticky max-md:bottom-0 max-md:order-5">
						{(isEditing || usesWorkspaceDefault) && (
							<AppButton
								variant="ghost"
								onClick={() => void handleRemove("remove")}
								disabled={busy}
								className="-ml-2 text-app-danger-text hover:bg-app-danger-soft hover:text-app-danger-text"
							>
								{pending === "remove"
									? usesWorkspaceDefault
										? "Turning off…"
										: "Removing…"
									: usesWorkspaceDefault
										? "Turn off for this video"
										: "Remove"}
							</AppButton>
						)}
						<div className="ml-auto flex items-center gap-2">
							<AppButton
								variant="ghost"
								onClick={() => onOpenChange(false)}
								disabled={busy}
							>
								Cancel
							</AppButton>
							<AppButton
								variant="primary"
								type="submit"
								form={ids.form}
								disabled={busy}
							>
								{pending === "save"
									? "Saving…"
									: isWorkspace
										? isEditing
											? "Save changes"
											: "Save default"
										: usesWorkspaceDefault
											? "Save for this video"
											: isEditing
												? "Save changes"
												: "Add to video"}
							</AppButton>
						</div>
					</footer>
				</section>
			</DialogContent>
		</Dialog>
	);
}

function PreviewStage({
	cta,
	mode,
	thumbnail,
	plainBackdrop = false,
	onEnableWhilePlaying,
}: {
	cta: ShareCallToAction;
	mode: PreviewMode;
	thumbnail: string | null;
	plainBackdrop?: boolean;
	onEnableWhilePlaying: () => void;
}) {
	return (
		<div
			className="relative aspect-video w-full overflow-hidden rounded-xl bg-[#0c0d10] shadow-[0_24px_48px_-24px_rgba(0,0,0,0.45)] ring-1 ring-black/5"
			aria-hidden
		>
			{thumbnail ? (
				<div
					className="absolute inset-0 bg-cover bg-center"
					style={{ backgroundImage: `url(${JSON.stringify(thumbnail)})` }}
				/>
			) : plainBackdrop ? (
				<div className="absolute inset-0 bg-[radial-gradient(120%_90%_at_20%_10%,#2a3140_0%,#12151b_55%,#0b0c0f_100%)]" />
			) : (
				<div className="absolute inset-0 bg-[radial-gradient(120%_90%_at_20%_10%,#2a3140_0%,#12151b_55%,#0b0c0f_100%)]">
					<div className="absolute left-[8%] top-[12%] h-[8%] w-[34%] rounded-md bg-white/[0.07]" />
					<div className="absolute left-[8%] top-[26%] h-[5%] w-[52%] rounded-md bg-white/[0.05]" />
					<div className="absolute left-[8%] top-[35%] h-[5%] w-[44%] rounded-md bg-white/[0.05]" />
					<div className="absolute bottom-[14%] left-[8%] right-[8%] top-[48%] rounded-lg bg-white/[0.04]" />
				</div>
			)}

			<AnimatePresence mode="wait" initial={false}>
				{mode === "end" ? (
					<motion.div
						key="end"
						className="absolute inset-0"
						initial={{ opacity: 0 }}
						animate={{ opacity: 1 }}
						exit={{ opacity: 0 }}
						transition={{ duration: 0.2 }}
					>
						<CallToActionEndScreen
							cta={cta}
							scale="regular"
							interactive={false}
							onReplay={() => {}}
						/>
					</motion.div>
				) : (
					<motion.div
						key="playing"
						className="absolute inset-0"
						initial={{ opacity: 0 }}
						animate={{ opacity: 1 }}
						exit={{ opacity: 0 }}
						transition={{ duration: 0.2 }}
					>
						<div className="absolute inset-x-0 bottom-0 h-1/3 bg-gradient-to-t from-black/70 to-transparent" />
						<div className="absolute inset-x-3 bottom-3 flex flex-col gap-2">
							<div className="h-1 overflow-hidden rounded-full bg-white/25">
								<div className="h-full w-[38%] rounded-full bg-white" />
							</div>
							<div className="flex items-center gap-2 text-white">
								<Play className="size-3.5 fill-current" />
								<span className="text-micro font-medium tabular-nums text-white/80">
									0:42 / 1:52
								</span>
							</div>
						</div>
						<AnimatePresence>
							{cta.showWhilePlaying ? (
								<motion.div
									key="card"
									exit={{ opacity: 0, y: 6 }}
									transition={{ duration: 0.15 }}
									className="absolute bottom-12 right-3 origin-bottom-right scale-[0.82]"
								>
									<CallToActionCornerCard cta={cta} interactive={false} />
								</motion.div>
							) : (
								<motion.div
									key="off"
									initial={{ opacity: 0, y: 4 }}
									animate={{ opacity: 1, y: 0 }}
									exit={{ opacity: 0 }}
									className="pointer-events-auto absolute inset-0 flex items-center justify-center"
								>
									<button
										type="button"
										tabIndex={-1}
										onClick={onEnableWhilePlaying}
										className="h-7 rounded-full bg-black/55 px-3 text-caption font-medium text-white/85 backdrop-blur-md transition-colors hover:bg-black/70"
									>
										Corner card is off · Turn on
									</button>
								</motion.div>
							)}
						</AnimatePresence>
					</motion.div>
				)}
			</AnimatePresence>
		</div>
	);
}

function Field({
	id,
	label,
	optional = false,
	error,
	counter,
	children,
}: {
	id: string;
	label: string;
	optional?: boolean;
	error?: string;
	counter?: string;
	children: ReactNode;
}) {
	return (
		<div className="flex flex-col gap-2">
			<div className="flex items-baseline justify-between gap-2">
				<label htmlFor={id} className="text-ui font-medium text-fg-1">
					{label}
					{optional && (
						<span className="ml-1.5 font-normal text-fg-3">Optional</span>
					)}
				</label>
				{counter && (
					<span className="text-micro tabular-nums text-fg-3">{counter}</span>
				)}
			</div>
			{children}
			<AnimatePresence initial={false}>
				{error && (
					<motion.p
						key={error}
						initial={{ opacity: 0, height: 0 }}
						animate={{ opacity: 1, height: "auto" }}
						exit={{ opacity: 0, height: 0 }}
						transition={{ duration: 0.15 }}
						role="alert"
						className="text-caption text-app-danger-text"
					>
						{error}
					</motion.p>
				)}
			</AnimatePresence>
		</div>
	);
}

type TextInputProps = {
	id: string;
	value: string;
	placeholder?: string;
	maxLength?: number;
	invalid?: boolean;
	icon?: ReactNode;
	inputMode?: "url" | "text";
	autoComplete?: string;
	spellCheck?: boolean;
	onChange: (value: string) => void;
	onBlur?: () => void;
	ref?: React.Ref<HTMLInputElement>;
};

function TextInput({
	id,
	value,
	placeholder,
	maxLength,
	invalid = false,
	icon,
	inputMode,
	autoComplete = "off",
	spellCheck,
	onChange,
	onBlur,
	ref,
}: TextInputProps) {
	return (
		<div className="relative">
			{icon && (
				<span className="pointer-events-none absolute left-3 top-1/2 flex -translate-y-1/2 text-fg-3">
					{icon}
				</span>
			)}
			<input
				ref={ref}
				id={id}
				type="text"
				value={value}
				placeholder={placeholder}
				maxLength={maxLength}
				inputMode={inputMode}
				autoComplete={autoComplete}
				spellCheck={spellCheck}
				aria-invalid={invalid || undefined}
				onChange={(event) => onChange(event.target.value)}
				onBlur={onBlur}
				className={clsx(
					"h-8 w-full rounded-lg border bg-app-surface text-body text-fg-1 outline-none transition-[border-color,box-shadow] duration-150 placeholder:text-fg-3 [@media(pointer:coarse)]:h-10",
					icon ? "pl-9 pr-3" : "px-3",
					invalid
						? "border-app-danger-line focus:border-app-danger focus:shadow-[0_0_0_3px_var(--app-danger-soft)]"
						: "border-app-line-strong hover:border-gray-a8 focus:border-app-accent focus:shadow-[0_0_0_3px_var(--app-accent-soft)]",
				)}
			/>
		</div>
	);
}

function ColorPicker({
	value,
	onChange,
	brandColor,
}: {
	value: string;
	onChange: (color: string) => void;
	brandColor: string | null;
}) {
	const normalized = normalizeHexColor(value) ?? DEFAULT_CTA_COLOR;
	const presets =
		brandColor &&
		!CTA_COLOR_PRESETS.some((preset) => preset.value === brandColor)
			? [{ name: "Brand", value: brandColor }, ...CTA_COLOR_PRESETS]
			: CTA_COLOR_PRESETS;
	const isCustom = !presets.some((preset) => preset.value === normalized);

	return (
		<div className="flex flex-wrap items-center gap-2">
			{presets.map((preset) => {
				const selected = preset.value === normalized;
				return (
					<button
						key={preset.value}
						type="button"
						aria-label={preset.name}
						aria-pressed={selected}
						title={preset.name}
						onClick={() => onChange(preset.value)}
						className={clsx(
							"relative flex size-8 items-center justify-center rounded-full transition-transform hover:scale-105 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-app-accent focus-visible:ring-offset-2 focus-visible:ring-offset-app-surface",
							selected &&
								"ring-2 ring-fg-1 ring-offset-2 ring-offset-app-surface",
						)}
						style={{ background: preset.value }}
					>
						{selected && (
							<Check
								className="size-4 text-white drop-shadow"
								strokeWidth={3}
							/>
						)}
					</button>
				);
			})}
			<label
				title="Custom color"
				className={clsx(
					"relative flex size-8 cursor-pointer items-center justify-center rounded-full transition-transform hover:scale-105 focus-within:ring-2 focus-within:ring-app-accent focus-within:ring-offset-2 focus-within:ring-offset-app-surface",
					isCustom && "ring-2 ring-fg-1 ring-offset-2 ring-offset-app-surface",
				)}
				style={{
					background: isCustom
						? normalized
						: "conic-gradient(from 180deg, #ff5f6d, #ffc371, #47e891, #3fa7ff, #a86bff, #ff5f6d)",
				}}
			>
				<span className="sr-only">Custom color</span>
				<Pipette
					className="size-3.5 text-white drop-shadow"
					strokeWidth={2.5}
				/>
				<input
					type="color"
					value={normalized.toLowerCase()}
					onChange={(event) =>
						onChange(normalizeHexColor(event.target.value) ?? normalized)
					}
					className="absolute inset-0 cursor-pointer opacity-0"
				/>
			</label>
			<span className="ml-1 font-mono text-caption uppercase text-fg-3">
				{normalized}
			</span>
		</div>
	);
}
