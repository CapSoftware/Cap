"use client";

import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
	Select,
	Switch,
} from "@cap/ui";
import { PublicCollection } from "@cap/web-domain";
import clsx from "clsx";
import { Check, Copy, ExternalLink, Globe, Lock, Upload } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { Icon } from "@/components/app-ui/icon";
import { useCopyCollectionLink } from "@/lib/public-collection-client";
import {
	PUBLIC_GRID_COLUMN_OPTIONS,
	PUBLIC_LAYOUT_OPTIONS,
	PUBLIC_LOGO_OPTIONS,
} from "@/lib/public-collection-settings";
import { ProChip } from "../settings/organization/_components/settings-ui";

type PublicPageSettings = PublicCollection.PublicPageSettings;
type PublicPageSettingsUpdate = PublicCollection.PublicPageSettingsUpdate;

const {
	PUBLIC_PAGE_TITLE_MAX_LENGTH,
	PUBLIC_PAGE_SUBTITLE_MAX_LENGTH,
	PUBLIC_PAGE_CTA_LABEL_MAX_LENGTH,
	PUBLIC_PAGE_CTA_URL_MAX_LENGTH,
} = PublicCollection;

const gridColumnSelectOptions = PUBLIC_GRID_COLUMN_OPTIONS.map((option) => ({
	value: String(option.value),
	label: option.label,
}));

const SAVED_VISIBLE_MS = 2000;

interface CollectionShareDialogProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	kind: "folder" | "space";
	collectionId: string;
	isPublic: boolean;
	isPro: boolean;
	isPending: boolean;
	/** Bumped by the owner after each successful save; shows "Saved" briefly. */
	savedAt?: number;
	settings: Required<PublicPageSettings>;
	onTogglePublic: (next: boolean) => void;
	onUpdateSettings: (patch: PublicPageSettingsUpdate) => void;
	onUploadLogo: (file: File) => void;
	onRemoveLogo: () => void;
	isUploadingLogo: boolean;
}

export const CollectionShareDialog = ({
	open,
	onOpenChange,
	kind,
	collectionId,
	isPublic,
	isPro,
	isPending,
	savedAt,
	settings,
	onTogglePublic,
	onUpdateSettings,
	onUploadLogo,
	onRemoveLogo,
	isUploadingLogo,
}: CollectionShareDialogProps) => {
	const { url, copied, copy } = useCopyCollectionLink(collectionId);
	const displayUrl = url.replace(/^https?:\/\//, "");
	const publicId = useId();
	const logoLabelId = useId();
	const [showSaved, setShowSaved] = useState(false);

	useEffect(() => {
		if (!savedAt) return;
		setShowSaved(true);
		const timer = setTimeout(() => setShowSaved(false), SAVED_VISIBLE_MS);
		return () => clearTimeout(timer);
	}, [savedAt]);

	const saveStatus = isPending ? "Saving" : showSaved ? "Saved" : "";

	return (
		<Dialog open={open} onOpenChange={onOpenChange}>
			<DialogContent className="flex overflow-hidden flex-col max-w-lg max-h-[calc(100dvh-32px)]">
				<DialogHeader
					className="shrink-0"
					icon={<Icon icon={Globe} size={16} />}
					description={
						isPublic
							? `Anyone with the link can browse the public caps in this ${kind}.`
							: `Publish this ${kind} as a clean, browsable page you can share with anyone.`
					}
				>
					<DialogTitle>Share this {kind}</DialogTitle>
				</DialogHeader>

				<div className="overflow-y-auto overscroll-contain flex-1 px-5 py-4 space-y-3 min-h-0">
					<label
						htmlFor={publicId}
						className="flex gap-3 justify-between items-center p-3 rounded-xl border cursor-pointer border-app-line bg-app-surface"
					>
						<span className="flex gap-3 items-center min-w-0">
							<span
								className={clsx(
									"flex justify-center items-center rounded-lg transition-colors duration-150 size-8 shrink-0",
									isPublic
										? "bg-app-accent-soft text-app-accent-text"
										: "bg-app-sunken text-fg-2",
								)}
							>
								<Icon icon={isPublic ? Globe : Lock} size={16} />
							</span>
							<span className="flex flex-col min-w-0">
								<span className="flex gap-1.5 items-center">
									<span
										id={`${publicId}-label`}
										className="font-medium text-ui text-fg-1"
									>
										Public page
									</span>
									{!isPro && <ProChip />}
								</span>
								<span
									id={`${publicId}-desc`}
									className="text-caption text-fg-2"
								>
									{isPublic
										? "Anyone with the link can view."
										: "Only members can view."}
								</span>
							</span>
						</span>
						<Switch
							id={publicId}
							checked={isPublic}
							disabled={isPending}
							onCheckedChange={onTogglePublic}
							aria-labelledby={`${publicId}-label`}
							aria-describedby={`${publicId}-desc`}
						/>
					</label>

					{isPublic && (
						<>
							<div className="relative">
								<Input
									type="text"
									readOnly
									value={displayUrl}
									aria-label="Public link"
									onFocus={(e) => e.currentTarget.select()}
									className="pr-11 truncate text-fg-2 tabular-nums"
								/>
								<button
									type="button"
									onClick={copy}
									aria-label={copied ? "Link copied" : "Copy link"}
									className="flex absolute right-1 top-1/2 justify-center items-center rounded-md transition-colors duration-150 -translate-y-1/2 size-8 text-fg-2 hover:bg-app-hover hover:text-fg-1 focus-ring"
								>
									<Icon
										icon={copied ? Check : Copy}
										size={14}
										className={copied ? "text-app-accent-text" : undefined}
									/>
								</button>
							</div>

							<FieldGroup title="Page header">
								<TextField
									label="Title"
									value={settings.title}
									placeholder="Defaults to the collection name"
									maxLength={PUBLIC_PAGE_TITLE_MAX_LENGTH}
									onCommit={(value) => onUpdateSettings({ title: value })}
								/>
								<TextField
									label="Subtitle"
									value={settings.subtitle}
									placeholder="Add a short description"
									maxLength={PUBLIC_PAGE_SUBTITLE_MAX_LENGTH}
									onCommit={(value) => onUpdateSettings({ subtitle: value })}
								/>
								<fieldset
									aria-labelledby={logoLabelId}
									className="min-w-0 space-y-1.5"
								>
									<p
										id={logoLabelId}
										className="font-medium text-caption text-fg-2"
									>
										Logo
									</p>
									<Select
										size="default"
										className="w-full"
										value={settings.logoMode}
										placeholder="Logo"
										options={PUBLIC_LOGO_OPTIONS}
										onValueChange={(value) =>
											onUpdateSettings({
												logoMode: value as PublicPageSettings["logoMode"],
											})
										}
									/>
									{settings.logoMode === "custom" && (
										<LogoUploader
											hasLogo={Boolean(settings.logoUrl)}
											isUploading={isUploadingLogo}
											onUpload={onUploadLogo}
											onRemove={onRemoveLogo}
										/>
									)}
								</fieldset>

								<div className="divide-y divide-app-line">
									<SettingRow label="Show title">
										{({ id, labelId, descId }) => (
											<Switch
												id={id}
												aria-labelledby={labelId}
												aria-describedby={descId}
												checked={!settings.hideTitle}
												onCheckedChange={(checked) =>
													onUpdateSettings({ hideTitle: !checked })
												}
											/>
										)}
									</SettingRow>
									<SettingRow label="Show copy link button">
										{({ id, labelId, descId }) => (
											<Switch
												id={id}
												aria-labelledby={labelId}
												aria-describedby={descId}
												checked={!settings.hideCopyLink}
												onCheckedChange={(checked) =>
													onUpdateSettings({ hideCopyLink: !checked })
												}
											/>
										)}
									</SettingRow>
								</div>
							</FieldGroup>

							<FieldGroup
								title="Call to action"
								description="Add a button to the page header."
							>
								<TextField
									label="Button label"
									value={settings.ctaLabel}
									placeholder="e.g. Visit our website"
									maxLength={PUBLIC_PAGE_CTA_LABEL_MAX_LENGTH}
									onCommit={(value) => onUpdateSettings({ ctaLabel: value })}
								/>
								<TextField
									label="Button link"
									value={settings.ctaUrl}
									placeholder="https://example.com"
									maxLength={PUBLIC_PAGE_CTA_URL_MAX_LENGTH}
									onCommit={(value) => onUpdateSettings({ ctaUrl: value })}
								/>
							</FieldGroup>

							<FieldGroup title="Layout">
								<div className="divide-y divide-app-line">
									<SettingRow
										label="Style"
										description="How caps are arranged."
										asGroup
									>
										{() => (
											<Select
												size="sm"
												value={settings.layout}
												placeholder="Layout"
												options={PUBLIC_LAYOUT_OPTIONS}
												onValueChange={(value) =>
													onUpdateSettings({
														layout: value as PublicPageSettings["layout"],
													})
												}
											/>
										)}
									</SettingRow>

									{settings.layout === "grid" && (
										<SettingRow
											label="Columns"
											description="Caps shown per row."
											asGroup
										>
											{() => (
												<Select
													size="sm"
													value={String(settings.gridColumns)}
													placeholder="Columns"
													options={gridColumnSelectOptions}
													onValueChange={(value) =>
														onUpdateSettings({
															gridColumns: Number(
																value,
															) as PublicPageSettings["gridColumns"],
														})
													}
												/>
											)}
										</SettingRow>
									)}
								</div>
							</FieldGroup>
						</>
					)}
				</div>

				<DialogFooter className="flex-row shrink-0 justify-between items-center sm:justify-between">
					{isPublic ? (
						<Button href={url} target="_blank" variant="gray" size="sm">
							<Icon icon={ExternalLink} size={14} />
							Open page
						</Button>
					) : (
						<span />
					)}
					<div className="flex gap-3 items-center">
						<span className="text-caption text-fg-2" aria-live="polite">
							{saveStatus}
						</span>
						<Button
							type="button"
							variant="dark"
							size="sm"
							onClick={() => onOpenChange(false)}
						>
							Done
						</Button>
					</div>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
};

function LogoUploader({
	hasLogo,
	isUploading,
	onUpload,
	onRemove,
}: {
	hasLogo: boolean;
	isUploading: boolean;
	onUpload: (file: File) => void;
	onRemove: () => void;
}) {
	const inputRef = useRef<HTMLInputElement>(null);

	return (
		<div className="pt-1 space-y-1.5">
			<div className="flex gap-2 items-center">
				<input
					ref={inputRef}
					type="file"
					accept="image/png,image/jpeg,image/svg+xml,image/webp"
					className="hidden"
					onChange={(e) => {
						const file = e.target.files?.[0];
						if (file) onUpload(file);
						e.currentTarget.value = "";
					}}
				/>
				<Button
					type="button"
					variant="gray"
					size="sm"
					disabled={isUploading}
					spinner={isUploading}
					onClick={() => inputRef.current?.click()}
				>
					{!isUploading && <Icon icon={Upload} size={14} />}
					{hasLogo ? "Replace logo" : "Upload logo"}
				</Button>
				{hasLogo && (
					<Button
						type="button"
						variant="gray"
						size="sm"
						disabled={isUploading}
						onClick={onRemove}
					>
						Remove
					</Button>
				)}
			</div>
			<p className="text-caption text-fg-2">
				PNG, JPEG, SVG or WebP, up to 1MB.
			</p>
		</div>
	);
}

function FieldGroup({
	title,
	description,
	children,
}: {
	title: string;
	description?: string;
	children: React.ReactNode;
}) {
	return (
		<section className="p-3 rounded-xl border border-app-line bg-app-surface">
			<h3 className="font-medium text-ui text-fg-1">{title}</h3>
			{description && (
				<p className="mt-0.5 text-caption text-fg-2">{description}</p>
			)}
			<div className="mt-3 space-y-3">{children}</div>
		</section>
	);
}

function TextField({
	label,
	value,
	placeholder,
	maxLength,
	onCommit,
}: {
	label: string;
	value: string;
	placeholder?: string;
	maxLength?: number;
	onCommit: (value: string) => void;
}) {
	const id = useId();
	const [draft, setDraft] = useState(value);

	useEffect(() => setDraft(value), [value]);

	const commit = () => {
		const next = draft.trim();
		setDraft(next);
		if (next === value) return;
		onCommit(next);
	};

	return (
		<div className="space-y-1.5">
			<label htmlFor={id} className="block font-medium text-caption text-fg-2">
				{label}
			</label>
			<Input
				id={id}
				type="text"
				value={draft}
				placeholder={placeholder}
				maxLength={maxLength}
				onChange={(e) => setDraft(e.target.value)}
				onBlur={commit}
				onKeyDown={(e) => {
					if (e.key !== "Enter") return;
					e.preventDefault();
					commit();
				}}
			/>
		</div>
	);
}

type SettingRowIds = { id: string; labelId: string; descId?: string };

// Switch rows are one big label for their control. Select takes no id, so
// rows holding one name it as a group instead.
function SettingRow({
	label,
	description,
	asGroup = false,
	children,
}: {
	label: string;
	description?: string;
	asGroup?: boolean;
	children: (ids: SettingRowIds) => React.ReactNode;
}) {
	const id = useId();
	const ids: SettingRowIds = {
		id: `${id}-control`,
		labelId: `${id}-label`,
		descId: description ? `${id}-desc` : undefined,
	};
	const rowClass =
		"flex gap-3 justify-between items-center py-3 first:pt-0 last:pb-0";
	const text = (
		<span className="flex flex-col min-w-0">
			<span id={ids.labelId} className="text-ui text-fg-1">
				{label}
			</span>
			{description && (
				<span id={ids.descId} className="text-caption text-fg-2">
					{description}
				</span>
			)}
		</span>
	);

	if (asGroup) {
		return (
			<div className={rowClass}>
				{text}
				<fieldset
					aria-labelledby={ids.labelId}
					aria-describedby={ids.descId}
					className="min-w-0 shrink-0"
				>
					{children(ids)}
				</fieldset>
			</div>
		);
	}

	return (
		<label htmlFor={ids.id} className={clsx(rowClass, "cursor-pointer")}>
			{text}
			{children(ids)}
		</label>
	);
}
