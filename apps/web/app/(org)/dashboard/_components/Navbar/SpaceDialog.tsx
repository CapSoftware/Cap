"use client";

import {
	Button,
	CardDescription,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Form,
	FormControl,
	FormField,
	FormItem,
	FormLabel,
	FormMessage,
	Input,
	Label,
	Switch,
} from "@cap/ui";
import type { ImageUpload } from "@cap/web-domain";
import { zodResolver } from "@hookform/resolvers/zod";
import { Layers, Lock } from "lucide-react";
import { useRouter } from "next/navigation";
import type React from "react";
import { useEffect, useId, useRef, useState } from "react";
import { useForm } from "react-hook-form";
import { toast } from "sonner";
import * as z from "zod";
import { updateSpace } from "@/actions/organization/update-space";
import { Icon } from "@/components/app-ui/icon";
import { FileInput } from "@/components/FileInput";
import { useDashboardContext } from "../../Contexts";
import type { OrganizationSettings } from "../../dashboard-data";
import { ProChip } from "../../settings/organization/_components/settings-ui";
import { MemberSelect } from "../../spaces/[spaceId]/components/MemberSelect";
import { PublicCollectionField } from "../PublicCollectionField";
import { createSpace } from "./server";

interface SpaceDialogProps {
	open: boolean;
	onClose: () => void;
	edit?: boolean;
	space?: {
		id: string;
		name: string;
		members: string[];
		iconUrl?: ImageUpload.ImageUrl;
		settings?: OrganizationSettings | null;
		hasPassword?: boolean;
		public?: boolean;
	} | null;
	onSpaceUpdated?: () => void;
}

const SpaceDialog = ({
	open,
	onClose,
	edit = false,
	space,
	onSpaceUpdated,
}: SpaceDialogProps) => {
	const [isSubmitting, setIsSubmitting] = useState(false);
	const formRef = useRef<HTMLFormElement | null>(null);
	const [spaceName, setSpaceName] = useState(space?.name || "");

	useEffect(() => {
		setSpaceName(space?.name || "");
	}, [space]);

	return (
		<Dialog open={open} onOpenChange={(open) => !open && onClose()}>
			<DialogContent
				className="max-w-2xl outline-none"
				tabIndex={-1}
				onOpenAutoFocus={(event) => {
					// Editing usually means a toggle, not a rename. Selecting the name
					// would also raise the keyboard over half the dialog on phones.
					if (edit) {
						event.preventDefault();
						(event.currentTarget as HTMLElement | null)?.focus({
							preventScroll: true,
						});
					}
				}}
			>
				<DialogHeader
					icon={<Icon icon={Layers} size={16} />}
					description="Name it, add people, choose what viewers see."
				>
					<DialogTitle>{edit ? "Space settings" : "New space"}</DialogTitle>
				</DialogHeader>
				<div className="px-6 py-5 max-h-[70vh] overflow-y-auto">
					<NewSpaceForm
						formRef={formRef}
						setCreateLoading={setIsSubmitting}
						onSpaceCreated={onSpaceUpdated || onClose}
						onNameChange={setSpaceName}
						edit={edit}
						space={space}
					/>
				</div>
				<DialogFooter>
					<Button variant="gray" size="sm" onClick={onClose}>
						Cancel
					</Button>
					<Button
						variant="primary"
						size="sm"
						disabled={isSubmitting || !spaceName.trim().length}
						spinner={isSubmitting}
						onClick={() => formRef.current?.requestSubmit()}
					>
						{isSubmitting
							? edit
								? "Saving…"
								: "Creating…"
							: edit
								? "Save"
								: "Create"}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
};

export interface NewSpaceFormProps {
	onSpaceCreated: () => void;
	formRef?: React.RefObject<HTMLFormElement | null>;
	setCreateLoading?: React.Dispatch<React.SetStateAction<boolean>>;
	onNameChange?: (name: string) => void;
	edit?: boolean;
	space?: {
		id: string;
		name: string;
		members: string[];
		iconUrl?: ImageUpload.ImageUrl;
		settings?: OrganizationSettings | null;
		hasPassword?: boolean;
		public?: boolean;
	} | null;
}

const MAX_SPACE_NAME_LENGTH = 25;
const SPACE_NAME_COUNTER_FROM = 20;

// Spaces made outside this dialog can have longer names. Those stay saveable
// until the name itself is changed.
const createFormSchema = (getOriginalName: () => string) =>
	z.object({
		name: z
			.string()
			.trim()
			.min(1, "Name your space")
			.refine(
				(value) =>
					value === getOriginalName().trim() ||
					value.length <= MAX_SPACE_NAME_LENGTH,
				`Keep it to ${MAX_SPACE_NAME_LENGTH} characters`,
			),
		members: z.array(z.string()).optional(),
	});

type SpaceFormValues = z.infer<ReturnType<typeof createFormSchema>>;

const defaultSettings: OrganizationSettings = {
	disableComments: false,
	disableSummary: false,
	disableCaptions: false,
	disableChapters: false,
	disableReactions: false,
	disableTranscript: false,
};

const settingOptions: {
	label: string;
	value: keyof OrganizationSettings;
	description: string;
	pro?: boolean;
}[] = [
	{
		label: "Comments",
		value: "disableComments",
		description: "Viewers can comment",
	},
	{
		label: "Reactions",
		value: "disableReactions",
		description: "Viewers can react",
	},
	{
		label: "Captions",
		value: "disableCaptions",
		description: "Viewers can turn on captions",
	},
	{
		label: "Transcript",
		value: "disableTranscript",
		description: "Needed for summary and chapters",
		pro: true,
	},
	{
		label: "Summary",
		value: "disableSummary",
		description: "A short summary under the video",
		pro: true,
	},
	{
		label: "Chapters",
		value: "disableChapters",
		description: "Clickable chapters on the timeline",
		pro: true,
	},
];

export const NewSpaceForm: React.FC<NewSpaceFormProps> = (props) => {
	const { edit = false, space } = props;
	const router = useRouter();

	const originalNameRef = useRef(space?.name ?? "");
	originalNameRef.current = space?.name ?? "";
	const [formSchema] = useState(() =>
		createFormSchema(() => originalNameRef.current),
	);

	const form = useForm<SpaceFormValues>({
		resolver: zodResolver(formSchema),
		defaultValues: {
			name: space?.name || "",
			members: space?.members || [],
		},
		mode: "onChange",
	});

	useEffect(() => {
		if (space) {
			form.reset({
				name: space.name,
				members: space.members,
			});
		} else {
			form.reset({ name: "", members: [] });
		}
	}, [space, form]);

	const [selectedFile, setSelectedFile] = useState<File | null>(null);
	const [isUploading, setIsUploading] = useState(false);
	const { activeOrganization, user, setUpgradeModalOpen } =
		useDashboardContext();
	const [settings, setSettings] = useState<OrganizationSettings>({
		...defaultSettings,
		...space?.settings,
	});
	const [passwordEnabled, setPasswordEnabled] = useState(
		Boolean(space?.hasPassword),
	);
	const [publicEnabled, setPublicEnabled] = useState(Boolean(space?.public));
	const [passwordValue, setPasswordValue] = useState("");
	const iconInputId = useId();
	const idPrefix = useId();
	const passwordLabelId = `${idPrefix}-password-label`;
	const passwordDescriptionId = `${idPrefix}-password-description`;
	const nameValue = form.watch("name") ?? "";
	const nameLength = nameValue.trim().length;
	const showNameCounter =
		nameLength >= SPACE_NAME_COUNTER_FROM &&
		nameValue.trim() !== (space?.name ?? "").trim();

	useEffect(() => {
		setSettings({ ...defaultSettings, ...space?.settings });
		setPasswordEnabled(Boolean(space?.hasPassword));
		setPublicEnabled(Boolean(space?.public));
		setPasswordValue("");
	}, [space]);

	const handleToggleSetting = (key: keyof OrganizationSettings) => {
		setSettings((prev) => {
			const nextValue = !prev[key];

			if (key === "disableTranscript" && nextValue) {
				return {
					...prev,
					[key]: nextValue,
					disableSummary: true,
					disableChapters: true,
				};
			}

			return { ...prev, [key]: nextValue };
		});
	};

	const handlePasswordToggle = (checked: boolean) => {
		if (checked && user && !user.isPro) {
			setUpgradeModalOpen(true);
			return;
		}
		setPasswordEnabled(checked);
		if (!checked) {
			setPasswordValue("");
		}
	};

	const handleFileChange = (file: File | null) => {
		if (file) {
			// Validate file size (1MB = 1024 * 1024 bytes)
			if (file.size > 1024 * 1024) {
				toast.error("File size must be less than 1MB");
				return;
			}
			// Validate file type
			if (!file.type.startsWith("image/")) {
				toast.error("File must be an image");
				return;
			}
		}
		setSelectedFile(file);
	};

	return (
		<Form {...form}>
			<form
				className="space-y-4"
				ref={props.formRef}
				onSubmit={form.handleSubmit(async (values) => {
					try {
						if (selectedFile) {
							setIsUploading(true);
						}
						props.setCreateLoading?.(true);

						const formData = new FormData();
						formData.append("name", values.name);

						if (selectedFile) {
							formData.append("icon", selectedFile);
						}

						if (values.members && values.members.length > 0) {
							values.members.forEach((id) => {
								formData.append("members[]", id);
							});
						}

						for (const option of settingOptions) {
							formData.append(option.value, String(settings[option.value]));
						}

						formData.append("passwordEnabled", String(passwordEnabled));
						formData.append("public", String(publicEnabled));

						if (passwordEnabled && passwordValue.trim()) {
							formData.append("password", passwordValue.trim());
						}

						if (edit && space?.id) {
							if (
								passwordEnabled &&
								!space.hasPassword &&
								!passwordValue.trim()
							) {
								throw new Error("Set a password for this space");
							}
							formData.append("id", space.id);
							const passwordAction = !passwordEnabled
								? space.hasPassword
									? "remove"
									: "keep"
								: passwordValue.trim()
									? "set"
									: "keep";
							formData.append("passwordAction", passwordAction);
							// If the user removed the icon, send a removeIcon flag
							if (selectedFile === null && space.iconUrl) {
								formData.append("removeIcon", "true");
							}
							const result = await updateSpace(formData);
							if (!result.success) {
								throw new Error(result.error || "Failed to update space");
							}
							toast.success("Space updated");
							router.refresh();
						} else {
							if (passwordEnabled && !passwordValue.trim()) {
								throw new Error("Set a password for this space");
							}
							const result = await createSpace(formData);
							if (!result.success) {
								throw new Error(result.error || "Failed to create space");
							}
							toast.success("Space created");
							router.refresh();
						}

						form.reset();
						setSelectedFile(null);
						props.onSpaceCreated();
					} catch (error) {
						console.error(
							edit ? "Error updating space:" : "Error creating space:",
							error,
						);
						const message =
							error instanceof Error
								? error.message
								: edit
									? "Failed to update space"
									: "Failed to create space";
						toast.error(
							message ||
								(edit ? "Failed to update space" : "Failed to create space"),
						);
					} finally {
						setIsUploading(false);
						props.setCreateLoading?.(false);
					}
				})}
			>
				<div className="space-y-7">
					{/* Details */}
					<section className="space-y-3">
						<SectionLabel
							title="Details"
							description="Name your space and choose who belongs in it."
						/>
						<div className="grid grid-cols-1 gap-4 md:grid-cols-2 md:items-start">
							<div className="space-y-4">
								<FormField
									control={form.control}
									name="name"
									render={({ field }) => (
										<FormItem className="space-y-1.5">
											<FormLabel className="font-medium text-caption text-fg-1">
												Name
											</FormLabel>
											<FormControl>
												<Input
													placeholder="Design reviews"
													maxLength={Math.max(
														MAX_SPACE_NAME_LENGTH,
														space?.name.length ?? 0,
													)}
													{...field}
													onChange={(e) => {
														field.onChange(e);
														props.onNameChange?.(e.target.value);
													}}
												/>
											</FormControl>
											<div className="flex gap-3 justify-between items-start">
												<FormMessage className="font-normal text-caption text-app-danger-text" />
												{showNameCounter && (
													<span className="ml-auto tabular-nums text-caption text-fg-2">
														{nameLength}/{MAX_SPACE_NAME_LENGTH}
													</span>
												)}
											</div>
										</FormItem>
									)}
								/>

								<div className="space-y-1.5">
									<div className="space-y-0.5">
										<Label
											htmlFor={iconInputId}
											className="font-medium text-caption text-fg-1"
										>
											Space icon
										</Label>
										<CardDescription className="text-caption text-fg-2">
											Custom logo or icon, up to 1MB.
										</CardDescription>
									</div>
									<FileInput
										id={iconInputId}
										name="icon"
										initialPreviewUrl={space?.iconUrl || null}
										notDraggingClassName="hover:bg-app-sunken"
										onChange={handleFileChange}
										disabled={isUploading}
										isLoading={isUploading}
									/>
								</div>
							</div>

							<div className="space-y-1.5">
								<div className="space-y-0.5">
									<Label
										htmlFor="members"
										className="font-medium text-caption text-fg-1"
									>
										Members
									</Label>
									<CardDescription className="text-caption text-fg-2">
										Add team members to this space.
									</CardDescription>
								</div>
								<FormField
									control={form.control}
									name="members"
									render={({ field }) => (
										<FormControl>
											<MemberSelect
												placeholder="Add member…"
												showEmptyIfNoMembers={false}
												disabled={isUploading}
												canManageMembers={true}
												selected={(activeOrganization?.members ?? [])
													.filter((m) =>
														(field.value ?? []).includes(m.user.id),
													)
													.map((m) => ({
														value: m.user.id,
														label: m.user.name || m.user.email,
														image: m.user.image ?? undefined,
													}))}
												onSelect={(selected) =>
													field.onChange(selected.map((opt) => opt.value))
												}
											/>
										</FormControl>
									)}
								/>
							</div>
						</div>
					</section>

					{/* Sharing */}
					<section className="space-y-3">
						<SectionLabel
							title="Sharing"
							description="Control how this space can be reached."
						/>
						<div className="grid grid-cols-1 gap-4 md:grid-cols-2 md:items-start">
							<PublicCollectionField
								kind="space"
								enabled={publicEnabled}
								onChange={setPublicEnabled}
								isPro={Boolean(activeOrganization?.ownerIsPro)}
								onUpgrade={() => setUpgradeModalOpen(true)}
								collectionId={edit && space?.id ? space.id : undefined}
							/>

							<div className="rounded-xl border border-app-line bg-app-surface">
								<div className="flex gap-3 justify-between items-center p-3.5">
									<div className="flex gap-3 items-start min-w-0">
										<Icon
											icon={Lock}
											size={16}
											className="mt-px shrink-0 text-fg-3"
										/>
										<div className="min-w-0">
											<p
												id={passwordLabelId}
												className="font-medium text-ui text-fg-1"
											>
												Require password
											</p>
											<p
												id={passwordDescriptionId}
												className="text-caption text-fg-2"
											>
												Protect every cap in this space
											</p>
										</div>
									</div>
									<Switch
										aria-labelledby={passwordLabelId}
										aria-describedby={passwordDescriptionId}
										checked={passwordEnabled}
										onCheckedChange={handlePasswordToggle}
									/>
								</div>
								{passwordEnabled && (
									<div className="px-3.5 pb-3.5 space-y-1">
										<Input
											type="password"
											aria-label="Space password"
											value={passwordValue}
											onChange={(e) => setPasswordValue(e.target.value)}
											placeholder={
												space?.hasPassword
													? "Enter a new password"
													: "Set a password"
											}
										/>
										{space?.hasPassword && !passwordValue && (
											<p className="text-caption text-fg-2">
												Leave blank to keep the current password
											</p>
										)}
									</div>
								)}
							</div>
						</div>
					</section>

					{/* Viewer permissions */}
					<section className="space-y-3">
						<SectionLabel
							title="Viewer permissions"
							description="These apply to every cap shared in this space."
						/>
						{/* biome-ignore lint/a11y/useSemanticElements: Safari VoiceOver drops list semantics from unstyled lists. */}
						<ul
							// biome-ignore lint/a11y/noRedundantRoles: Safari VoiceOver drops list semantics from unstyled lists.
							role="list"
							className="rounded-xl border divide-y border-app-line divide-app-line bg-app-surface"
						>
							{settingOptions.map((option) => {
								const disabled =
									(option.pro && !user?.isPro) ||
									((option.value === "disableSummary" ||
										option.value === "disableChapters") &&
										settings.disableTranscript);
								const labelId = `${idPrefix}-${option.value}-label`;
								const descriptionId = `${idPrefix}-${option.value}-description`;

								return (
									<li
										key={option.value}
										className="flex gap-3 justify-between items-center py-2 px-3.5 min-h-12"
									>
										<div className="min-w-0">
											<div className="flex gap-1.5 items-center">
												<p id={labelId} className="text-ui text-fg-1">
													{option.label}
												</p>
												{option.pro && <ProChip />}
											</div>
											<p
												id={descriptionId}
												className="truncate text-caption text-fg-2"
											>
												{option.description}
											</p>
										</div>
										<Switch
											aria-labelledby={labelId}
											aria-describedby={descriptionId}
											disabled={disabled}
											checked={!settings[option.value]}
											onCheckedChange={() => handleToggleSetting(option.value)}
										/>
									</li>
								);
							})}
						</ul>
					</section>
				</div>
			</form>
		</Form>
	);
};

function SectionLabel({
	title,
	description,
}: {
	title: string;
	description?: string;
}) {
	return (
		<div>
			<h3 className="font-medium text-ui text-fg-1">{title}</h3>
			{description && (
				<p className="mt-0.5 text-caption text-fg-2">{description}</p>
			)}
		</div>
	);
}

export default SpaceDialog;
