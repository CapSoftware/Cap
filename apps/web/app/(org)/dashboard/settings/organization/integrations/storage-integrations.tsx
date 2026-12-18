"use client";

import {
	Button,
	Input,
	Label,
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectTrigger,
	SelectValue,
} from "@cap/ui";
import type { Organisation } from "@cap/web-domain";
import clsx from "clsx";
import {
	ChevronRightIcon,
	DatabaseIcon,
	FolderOpenIcon,
	InfoIcon,
	VideoIcon,
} from "lucide-react";
import { useRouter } from "next/navigation";
import { useEffect, useId, useState, useTransition } from "react";
import { toast } from "sonner";
import {
	connectOrganizationGoogleDrive,
	disconnectOrganizationGoogleDrive,
	getOrganizationGoogleDrivePickerToken,
	listOrganizationGoogleDriveFolders,
	type OrganizationGoogleDriveFolder,
	type OrganizationStorageSettings,
	removeOrganizationS3Config,
	saveOrganizationS3Config,
	setOrganizationGoogleDriveLocation,
	setOrganizationStorageProvider,
	testOrganizationS3Config,
} from "@/actions/organization/storage";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { AppButton } from "@/components/app-ui/button";
import { getClientErrorMessage } from "@/lib/client-error-message";
import { StatusChip } from "../_components/settings-ui";

const defaultS3Config = {
	provider: "aws",
	accessKeyId: "",
	secretAccessKey: "",
	endpoint: "https://s3.amazonaws.com",
	bucketName: "",
	region: "us-east-1",
};

const s3LabelClass = "text-caption font-medium text-fg-2";

const s3ProviderOptions = [
	{ value: "aws", label: "AWS S3" },
	{ value: "cloudflare", label: "Cloudflare R2" },
	{ value: "supabase", label: "Supabase" },
	{ value: "minio", label: "MinIO" },
	{ value: "other", label: "Other S3-compatible" },
];

const proRequiredMessage =
	"Cap Pro is required to manage organization integrations";

const getOrganizationId = (settings: OrganizationStorageSettings) =>
	settings.organization.id as Organisation.OrganisationId;

function StatusBadge({
	configured,
	active,
}: {
	configured: boolean;
	active: boolean;
}) {
	if (active) return <StatusChip tone="positive">Active</StatusChip>;
	return <StatusChip>{configured ? "Connected" : "Not configured"}</StatusChip>;
}

export function OrganizationStorageIntegrations({
	initialSettings,
}: {
	initialSettings: OrganizationStorageSettings;
}) {
	const router = useRouter();
	const { user, setUpgradeModalOpen } = useDashboardContext();
	const [settings, setSettings] = useState(initialSettings);
	const [s3Config, setS3Config] = useState(
		initialSettings.s3 ?? defaultS3Config,
	);
	const [isPending, startTransition] = useTransition();
	const [expandedIntegration, setExpandedIntegration] = useState<
		"s3" | "googleDrive" | null
	>(null);
	const [folderBrowserOpen, setFolderBrowserOpen] = useState(false);
	const [folderBrowserParent, setFolderBrowserParent] = useState({
		id: "root",
		name: "My Drive",
	});
	const [folderBrowserHistory, setFolderBrowserHistory] = useState<
		Array<{ id: string; name: string }>
	>([]);
	const [folderBrowserFolders, setFolderBrowserFolders] = useState<
		OrganizationGoogleDriveFolder[]
	>([]);
	const [folderBrowserLoading, setFolderBrowserLoading] = useState(false);
	const organizationId = getOrganizationId(settings);
	const regionId = useId();
	const bucketId = useId();
	const endpointId = useId();
	const accessKeyId = useId();
	const secretKeyId = useId();
	const providerId = useId();
	const providerLabelId = useId();
	const s3PanelId = useId();
	const drivePanelId = useId();

	useEffect(() => {
		setSettings(initialSettings);
		setS3Config(initialSettings.s3 ?? defaultS3Config);
	}, [initialSettings]);

	const requirePro = () => {
		if (user.isPro) return true;
		setUpgradeModalOpen(true);
		return false;
	};

	const runMutation = (
		action: () => Promise<unknown>,
		successMessage: string,
	) => {
		if (!requirePro()) return;

		startTransition(async () => {
			try {
				await action();
				toast.success(successMessage);
				router.refresh();
			} catch (error) {
				if (error instanceof Error && error.message === proRequiredMessage) {
					setUpgradeModalOpen(true);
					return;
				}

				toast.error(
					getClientErrorMessage(error, "Couldn't complete the storage request"),
				);
			}
		});
	};

	const saveS3 = () =>
		runMutation(
			() =>
				saveOrganizationS3Config({
					organizationId,
					provider: s3Config.provider,
					accessKeyId: s3Config.accessKeyId,
					secretAccessKey: s3Config.secretAccessKey,
					endpoint: s3Config.endpoint,
					bucketName: s3Config.bucketName,
					region: s3Config.region,
				}),
			"S3 configuration saved",
		);

	const testS3 = () =>
		runMutation(
			() =>
				testOrganizationS3Config({
					organizationId,
					provider: s3Config.provider,
					accessKeyId: s3Config.accessKeyId,
					secretAccessKey: s3Config.secretAccessKey,
					endpoint: s3Config.endpoint,
					bucketName: s3Config.bucketName,
					region: s3Config.region,
				}),
			"S3 connection verified",
		);

	const connectDrive = () =>
		runMutation(async () => {
			const { url } = await connectOrganizationGoogleDrive(organizationId);
			window.location.href = url;
		}, "Opening Google Drive authorization");

	const disconnectDrive = () =>
		runMutation(
			() => disconnectOrganizationGoogleDrive(organizationId),
			"Google Drive disconnected",
		);

	const setActiveProvider = (provider: "s3" | "googleDrive") =>
		runMutation(
			() => setOrganizationStorageProvider({ organizationId, provider }),
			provider === "s3" ? "S3 enabled" : "Google Drive enabled",
		);

	const loadFolderBrowser = async (
		parent: { id: string; name: string },
		history: Array<{ id: string; name: string }>,
	) => {
		if (!requirePro()) return;

		setFolderBrowserLoading(true);
		try {
			const { folders } = await listOrganizationGoogleDriveFolders({
				organizationId,
				parentId: parent.id,
			});
			setFolderBrowserParent(parent);
			setFolderBrowserHistory(history);
			setFolderBrowserFolders(folders);
			setFolderBrowserOpen(true);
		} catch (error) {
			if (error instanceof Error && error.message === proRequiredMessage) {
				setUpgradeModalOpen(true);
				return;
			}

			toast.error(getClientErrorMessage(error, "Failed to load Drive folders"));
		} finally {
			setFolderBrowserLoading(false);
		}
	};

	const openFolderBrowser = () => {
		startTransition(async () => {
			await loadFolderBrowser({ id: "root", name: "My Drive" }, []);
		});
	};

	const openChildFolder = (folder: OrganizationGoogleDriveFolder) => {
		startTransition(async () => {
			await loadFolderBrowser({ id: folder.id, name: folder.name }, [
				...folderBrowserHistory,
				folderBrowserParent,
			]);
		});
	};

	const openParentFolder = () => {
		const parent = folderBrowserHistory.at(-1);
		if (!parent) return;
		startTransition(async () => {
			await loadFolderBrowser(parent, folderBrowserHistory.slice(0, -1));
		});
	};

	const selectDriveFolder = (folder: OrganizationGoogleDriveFolder) =>
		runMutation(async () => {
			await setOrganizationGoogleDriveLocation({
				organizationId,
				folderId: folder.id,
				folderName: folder.name,
				driveId: folder.driveId,
				driveName: folder.driveName,
			});
			setFolderBrowserOpen(false);
		}, "Google Drive location updated");

	const selectCurrentDriveFolder = () =>
		selectDriveFolder({
			id: folderBrowserParent.id,
			name: folderBrowserParent.name,
			driveId: null,
			driveName: null,
		});

	const toggleExpand = (integration: "s3" | "googleDrive") => {
		if (!requirePro()) return;

		setExpandedIntegration((prev) =>
			prev === integration ? null : integration,
		);
	};

	const bothConfigured =
		!!settings.s3?.configured && !!settings.googleDrive?.connected;
	const hasDriveLocation = !!settings.googleDrive?.folderId;
	const selectedDriveName = settings.googleDrive?.driveName ?? "My Drive";
	const selectedFolderName = settings.googleDrive?.folderName ?? null;
	const driveIsActive =
		bothConfigured && settings.activeProvider === "googleDrive";
	const folderBreadcrumb = selectedFolderName
		? `${selectedDriveName} › ${selectedFolderName}`
		: selectedDriveName;
	const filePathPreview = `${selectedFolderName ?? selectedDriveName} / user-id / video-id`;

	const s3Expanded = expandedIntegration === "s3";
	const driveExpanded = expandedIntegration === "googleDrive";
	const headerClass = (expanded: boolean) =>
		clsx(
			"flex gap-3 items-center px-4 py-3 w-full text-left rounded-[11px] transition-colors duration-150 ease-snap cursor-pointer hover:bg-app-hover focus-ring",
			expanded && "rounded-b-none",
		);
	const chevronClass = (expanded: boolean) =>
		clsx(
			"size-3.5 shrink-0 text-fg-3 transition-transform duration-150 ease-snap motion-reduce:transition-none",
			expanded && "rotate-90",
		);
	const providerToggleClass = (active: boolean) =>
		clsx(
			"px-3 h-8 font-medium rounded-md transition-colors duration-150 ease-snap cursor-pointer text-ui focus-ring disabled:cursor-not-allowed disabled:opacity-50",
			active
				? "bg-app-surface text-fg-1 shadow-app-xs"
				: "text-fg-2 hover:text-fg-1",
		);

	return (
		<div className="flex flex-col gap-4">
			<div className="flex gap-2 items-start px-1">
				<InfoIcon aria-hidden className="mt-0.5 size-3.5 text-fg-3 shrink-0" />
				<p className="text-ui text-fg-2 text-pretty">
					Storage applies to all members of {settings.organization.name}. Admins
					and owners can manage integrations.
				</p>
			</div>

			{bothConfigured && (
				<div className="flex flex-wrap gap-3 justify-between items-center py-2 pr-2 pl-4 rounded-xl border border-app-line bg-app-surface shadow-app-xs">
					<p id={providerLabelId} className="text-ui text-fg-2">
						Active provider
					</p>
					<fieldset
						aria-labelledby={providerLabelId}
						className="min-w-0 flex gap-0.5 items-center p-0.5 rounded-lg bg-app-sunken"
					>
						<button
							type="button"
							aria-pressed={settings.activeProvider === "s3"}
							className={providerToggleClass(settings.activeProvider === "s3")}
							onClick={() => setActiveProvider("s3")}
							disabled={isPending}
						>
							S3
						</button>
						<button
							type="button"
							aria-pressed={settings.activeProvider === "googleDrive"}
							className={providerToggleClass(
								settings.activeProvider === "googleDrive",
							)}
							onClick={() => setActiveProvider("googleDrive")}
							disabled={!hasDriveLocation || isPending}
						>
							Google Drive
						</button>
					</fieldset>
				</div>
			)}

			<div className="rounded-xl border border-app-line bg-app-surface shadow-app-xs">
				<button
					type="button"
					aria-expanded={s3Expanded}
					aria-controls={s3PanelId}
					onClick={() => toggleExpand("s3")}
					className={headerClass(s3Expanded)}
				>
					<DatabaseIcon aria-hidden className="size-4 shrink-0 text-fg-2" />
					<span className="flex-1 min-w-0 font-medium truncate text-ui text-fg-1">
						S3-compatible storage
					</span>
					<StatusBadge
						configured={!!settings.s3?.configured}
						active={bothConfigured && settings.activeProvider === "s3"}
					/>
					<ChevronRightIcon aria-hidden className={chevronClass(s3Expanded)} />
				</button>

				{s3Expanded && (
					<div id={s3PanelId} className="px-4 py-4 border-t border-app-line">
						<p className="mb-4 text-ui text-fg-2">
							Connect your own bucket for full control.{" "}
							<a
								href="https://cap.so/docs/s3-config"
								target="_blank"
								rel="noopener noreferrer"
								className="rounded-sm underline underline-offset-2 transition-colors duration-150 ease-snap text-fg-1 hover:text-fg-2 focus-ring"
							>
								Setup guide
							</a>
						</p>
						<div className="grid gap-3 md:grid-cols-2">
							<div className="flex flex-col gap-1">
								<Label htmlFor={providerId} className={s3LabelClass}>
									Provider
								</Label>
								<SelectRoot
									value={s3Config.provider}
									onValueChange={(value) =>
										setS3Config((current) => ({
											...current,
											provider: value,
										}))
									}
								>
									<SelectTrigger id={providerId}>
										<SelectValue placeholder="Select provider" />
									</SelectTrigger>
									<SelectContent>
										{s3ProviderOptions.map((option) => (
											<SelectItem key={option.value} value={option.value}>
												{option.label}
											</SelectItem>
										))}
									</SelectContent>
								</SelectRoot>
							</div>
							<div className="flex flex-col gap-1">
								<Label htmlFor={accessKeyId} className={s3LabelClass}>
									Access key ID
								</Label>
								<Input
									id={accessKeyId}
									type="password"
									value={s3Config.accessKeyId}
									placeholder={
										settings.s3?.configured ? "Stored securely" : "AKIA…"
									}
									autoComplete="off"
									onChange={(event) =>
										setS3Config((current) => ({
											...current,
											accessKeyId: event.target.value,
										}))
									}
								/>
							</div>
							<div className="flex flex-col gap-1">
								<Label htmlFor={secretKeyId} className={s3LabelClass}>
									Secret access key
								</Label>
								<Input
									id={secretKeyId}
									type="password"
									value={s3Config.secretAccessKey}
									placeholder={
										settings.s3?.configured ? "Stored securely" : "••••••••"
									}
									autoComplete="off"
									onChange={(event) =>
										setS3Config((current) => ({
											...current,
											secretAccessKey: event.target.value,
										}))
									}
								/>
							</div>
							<div className="flex flex-col gap-1">
								<Label htmlFor={endpointId} className={s3LabelClass}>
									Endpoint
								</Label>
								<Input
									id={endpointId}
									value={s3Config.endpoint}
									placeholder="https://s3.amazonaws.com"
									onChange={(event) =>
										setS3Config((current) => ({
											...current,
											endpoint: event.target.value,
										}))
									}
								/>
							</div>
							<div className="flex flex-col gap-1">
								<Label htmlFor={bucketId} className={s3LabelClass}>
									Bucket
								</Label>
								<Input
									id={bucketId}
									value={s3Config.bucketName}
									placeholder="my-bucket"
									onChange={(event) =>
										setS3Config((current) => ({
											...current,
											bucketName: event.target.value,
										}))
									}
								/>
							</div>
							<div className="flex flex-col gap-1">
								<Label htmlFor={regionId} className={s3LabelClass}>
									Region
								</Label>
								<Input
									id={regionId}
									value={s3Config.region}
									placeholder="us-east-1"
									onChange={(event) =>
										setS3Config((current) => ({
											...current,
											region: event.target.value,
										}))
									}
								/>
							</div>
						</div>
						<div className="flex flex-wrap gap-2 items-center pt-4 mt-4 border-t border-app-line">
							<Button type="button" onClick={saveS3} disabled={isPending}>
								Save
							</Button>
							<Button
								type="button"
								variant="secondary"
								onClick={testS3}
								disabled={isPending}
							>
								Test
							</Button>
							{settings.s3?.configured && (
								<AppButton
									variant="secondary"
									className="text-app-danger-text border-app-danger-line hover:bg-app-danger-soft [@media(pointer:coarse)]:h-10"
									onClick={() =>
										runMutation(
											() => removeOrganizationS3Config(organizationId),
											"S3 configuration removed",
										)
									}
									disabled={isPending}
								>
									Remove
								</AppButton>
							)}
						</div>
					</div>
				)}
			</div>

			<div className="rounded-xl border border-app-line bg-app-surface shadow-app-xs">
				<button
					type="button"
					aria-expanded={driveExpanded}
					aria-controls={drivePanelId}
					onClick={() => toggleExpand("googleDrive")}
					className={headerClass(driveExpanded)}
				>
					<svg
						aria-hidden="true"
						className="size-4 shrink-0"
						viewBox="0 0 87.3 78"
						xmlns="http://www.w3.org/2000/svg"
					>
						<path
							d="m6.6 66.85 3.85 6.65c.8 1.4 1.95 2.5 3.3 3.3l13.75-23.8h-27.5c0 1.55.4 3.1 1.2 4.5z"
							fill="#0066da"
						/>
						<path
							d="m43.65 25-13.75-23.8c-1.35.8-2.5 1.9-3.3 3.3l-25.4 44a9.06 9.06 0 0 0 -1.2 4.5h27.5z"
							fill="#00ac47"
						/>
						<path
							d="m73.55 76.8c1.35-.8 2.5-1.9 3.3-3.3l1.6-2.75 7.65-13.25c.8-1.4 1.2-2.95 1.2-4.5h-27.502l5.852 11.5z"
							fill="#ea4335"
						/>
						<path
							d="m43.65 25 13.75-23.8c-1.35-.8-2.9-1.2-4.5-1.2h-18.5c-1.6 0-3.15.45-4.5 1.2z"
							fill="#00832d"
						/>
						<path
							d="m59.8 53h-32.3l-13.75 23.8c1.35.8 2.9 1.2 4.5 1.2h50.8c1.6 0 3.15-.45 4.5-1.2z"
							fill="#2684fc"
						/>
						<path
							d="m73.4 26.5-12.7-22c-.8-1.4-1.95-2.5-3.3-3.3l-13.75 23.8 16.15 28h27.45c0-1.55-.4-3.1-1.2-4.5z"
							fill="#ffba00"
						/>
					</svg>
					<span className="flex-1 min-w-0 font-medium truncate text-ui text-fg-1">
						Google Drive
					</span>
					<StatusBadge
						configured={!!settings.googleDrive?.connected}
						active={bothConfigured && settings.activeProvider === "googleDrive"}
					/>
					<ChevronRightIcon
						aria-hidden
						className={chevronClass(driveExpanded)}
					/>
				</button>

				{driveExpanded && (
					<div id={drivePanelId} className="px-4 py-4 border-t border-app-line">
						{settings.googleDrive?.connected ? (
							<div className="flex flex-col gap-3">
								{settings.googleDrive.email && (
									<p className="text-ui text-fg-2">
										Connected as{" "}
										<span className="font-medium text-fg-1">
											{settings.googleDrive.email}
										</span>
									</p>
								)}

								<div className="flex flex-col gap-3 p-3 rounded-lg border border-app-line bg-app-sunken">
									<div className="flex gap-3 justify-between items-center">
										<p className="font-medium text-ui text-fg-1">
											Storage destination
										</p>
										{driveIsActive ? (
											<StatusChip tone="positive">Enabled</StatusChip>
										) : (
											<span className="text-micro text-fg-3">
												{hasDriveLocation
													? bothConfigured
														? "Not enabled"
														: "Ready to enable"
													: "Choose a folder to enable"}
											</span>
										)}
									</div>

									<div className="flex gap-3 items-center px-3 py-2.5 rounded-md border border-app-line bg-app-surface">
										<div className="flex justify-center items-center rounded-md size-8 bg-app-sunken shrink-0">
											<FolderOpenIcon
												aria-hidden
												className="size-4 text-fg-2"
											/>
										</div>
										<div className="flex-1 min-w-0">
											<p className="text-micro text-fg-3">Folder</p>
											<p className="font-medium truncate text-ui text-fg-1">
												{folderBreadcrumb}
											</p>
										</div>
										<Button
											type="button"
											variant="secondary"
											onClick={openFolderBrowser}
											disabled={isPending || folderBrowserLoading}
										>
											Change
										</Button>
									</div>

									{hasDriveLocation && (
										<div className="flex gap-2 items-center px-3 py-2 rounded-md border border-app-line bg-app-surface text-caption text-fg-2">
											<VideoIcon
												aria-hidden
												className="size-3.5 shrink-0 text-fg-3"
											/>
											<span className="shrink-0 text-fg-3">
												Recordings saved as
											</span>
											<span className="min-w-0 font-medium truncate text-fg-1">
												{filePathPreview}
											</span>
										</div>
									)}

									{!driveIsActive && (
										<div className="flex justify-end pt-0.5">
											<Button
												type="button"
												onClick={() => setActiveProvider("googleDrive")}
												disabled={!hasDriveLocation || isPending}
											>
												Enable
											</Button>
										</div>
									)}
								</div>

								{folderBrowserOpen && (
									<div className="flex flex-col gap-2 p-3 rounded-lg border border-app-line">
										<div className="flex flex-wrap gap-2 justify-between items-center">
											<div className="min-w-0">
												<p className="text-micro text-fg-3">
													Browsing Google Drive
												</p>
												<p className="font-medium truncate text-ui text-fg-1">
													{folderBrowserParent.name}
												</p>
											</div>
											<div className="flex gap-1.5">
												<Button
													type="button"
													variant="secondary"
													onClick={openParentFolder}
													disabled={
														folderBrowserHistory.length === 0 ||
														folderBrowserLoading
													}
												>
													Back
												</Button>
												<Button
													type="button"
													onClick={selectCurrentDriveFolder}
													disabled={folderBrowserLoading || isPending}
												>
													Use this folder
												</Button>
											</div>
										</div>
										<div
											className="flex flex-col gap-1"
											aria-busy={folderBrowserLoading}
										>
											{folderBrowserLoading ? (
												<output className="block px-3 py-2 rounded-md bg-app-sunken text-ui text-fg-2">
													Loading…
												</output>
											) : folderBrowserFolders.length > 0 ? (
												folderBrowserFolders.map((folder) => (
													<div
														key={folder.id}
														className="flex gap-2.5 items-center py-1.5 pr-1.5 pl-2.5 rounded-md bg-app-sunken"
													>
														<FolderOpenIcon
															aria-hidden
															className="size-3.5 shrink-0 text-fg-3"
														/>
														<p className="flex-1 min-w-0 truncate text-ui text-fg-1">
															{folder.name}
														</p>
														<Button
															type="button"
															variant="secondary"
															aria-label={`Open ${folder.name}`}
															onClick={() => openChildFolder(folder)}
															disabled={folderBrowserLoading}
														>
															Open
														</Button>
														<Button
															type="button"
															variant="secondary"
															aria-label={`Select ${folder.name}`}
															onClick={() => selectDriveFolder(folder)}
															disabled={isPending}
														>
															Select
														</Button>
													</div>
												))
											) : (
												<div className="px-3 py-2 rounded-md bg-app-sunken text-ui text-fg-2">
													No folders here
												</div>
											)}
										</div>
									</div>
								)}

								<div className="flex flex-wrap gap-2 items-center pt-3 border-t border-app-line">
									<Button
										type="button"
										variant="secondary"
										onClick={() =>
											runMutation(
												() =>
													getOrganizationGoogleDrivePickerToken(organizationId),
												"Google Drive connection verified",
											)
										}
										disabled={isPending}
									>
										Test
									</Button>
									<AppButton
										variant="secondary"
										className="text-app-danger-text border-app-danger-line hover:bg-app-danger-soft [@media(pointer:coarse)]:h-10"
										onClick={disconnectDrive}
										disabled={isPending}
									>
										Disconnect
									</AppButton>
								</div>
							</div>
						) : (
							<div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
								<p className="flex-1 min-w-0 text-ui text-fg-2 text-pretty">
									Link your Google account to store uploads in a "Cap" folder in
									your Drive. You can change the location after connecting.
								</p>
								<Button
									type="button"
									className="self-start shrink-0 sm:self-auto"
									onClick={connectDrive}
									disabled={isPending}
								>
									Connect
								</Button>
							</div>
						)}
					</div>
				)}
			</div>
		</div>
	);
}
