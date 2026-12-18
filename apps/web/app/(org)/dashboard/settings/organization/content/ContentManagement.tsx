"use client";

import {
	Button,
	Card,
	Input,
	LoadingSpinner,
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectTrigger,
	SelectValue,
} from "@cap/ui";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import {
	AlertTriangle,
	ArrowRight,
	CheckCircle2,
	Folder,
	FolderTree,
	RefreshCw,
	Search,
	ShieldCheck,
	UserRound,
} from "lucide-react";
import { useId, useMemo, useState } from "react";
import { toast } from "sonner";
import {
	type getContentManagementSetup,
	getContentTransferFolders,
	getContentTransferOperations,
	getContentTransferPreview,
	startContentTransfer,
} from "@/actions/organization/content-transfer";
import { getClientErrorMessage } from "@/lib/client-error-message";
import {
	type ContentTransferSource,
	isContentTransferProgress,
} from "@/lib/content-transfer";
import { SettingsSection } from "../_components/settings-ui";

type ContentManagementSetup = Awaited<
	ReturnType<typeof getContentManagementSetup>
>;

type ContentTransferPreview = Awaited<
	ReturnType<typeof getContentTransferPreview>
>;

function sourceFromKey(key: string): ContentTransferSource {
	if (key === "organization") return { type: "organization" };
	return { type: "space", spaceId: key.replace(/^space:/, "") };
}

function operationLabel(state: "queued" | "running" | "succeeded" | "failed") {
	if (state === "queued") return "Queued";
	if (state === "running") return "In progress";
	if (state === "succeeded") return "Completed";
	return "Needs attention";
}

function operationStatusClass(
	state: "queued" | "running" | "succeeded" | "failed",
) {
	if (state === "succeeded") return "bg-green-3 text-green-11";
	if (state === "failed") return "bg-app-danger-soft text-app-danger-text";
	return "bg-app-accent-soft text-app-accent-text";
}

function PreviewSummary({ preview }: { preview: ContentTransferPreview }) {
	const stats = [
		{ label: "Caps", value: preview.videoCount },
		{ label: "Folders", value: preview.folderCount },
		{ label: "Current owners", value: preview.ownerCount },
		{ label: "Folders to create", value: preview.foldersToCreate },
	];

	return (
		<div className="grid overflow-hidden grid-cols-2 gap-px rounded-lg border bg-app-line border-app-line sm:grid-cols-4">
			{stats.map((stat) => (
				<div key={stat.label} className="p-3 bg-app-surface">
					<p className="font-medium tabular-nums text-title-sm text-fg-1">
						{stat.value.toLocaleString()}
					</p>
					<p className="mt-1 text-caption text-fg-2">{stat.label}</p>
				</div>
			))}
		</div>
	);
}

export function ContentManagement({
	initialSetup,
}: {
	initialSetup: ContentManagementSetup;
}) {
	const queryClient = useQueryClient();
	const confirmationId = useId();
	const sourceHeadingId = useId();
	const [sourceKey, setSourceKey] = useState("organization");
	const [sourceFolderId, setSourceFolderId] = useState<string | null>(null);
	const [targetUserId, setTargetUserId] = useState<string | null>(null);
	const [folderSearch, setFolderSearch] = useState("");
	const [memberSearch, setMemberSearch] = useState("");
	const [confirmation, setConfirmation] = useState("");
	const source = useMemo(() => sourceFromKey(sourceKey), [sourceKey]);
	const sourceOptions = [
		{ value: "organization", label: "All organization" },
		...initialSetup.spaces.map((space) => ({
			value: `space:${space.id}`,
			label: space.name,
		})),
	];

	const foldersQuery = useQuery({
		queryKey: ["content-transfer-folders", sourceKey],
		queryFn: () => getContentTransferFolders(source),
		staleTime: 10_000,
	});
	const normalizedFolderSearch = folderSearch.trim().toLocaleLowerCase();
	const filteredFolders = useMemo(
		() =>
			(foldersQuery.data ?? []).filter((folder) =>
				normalizedFolderSearch
					? folder.path.toLocaleLowerCase().includes(normalizedFolderSearch)
					: true,
			),
		[foldersQuery.data, normalizedFolderSearch],
	);
	const normalizedMemberSearch = memberSearch.trim().toLocaleLowerCase();
	const filteredMembers = useMemo(
		() =>
			initialSetup.members.filter((member) => {
				if (!normalizedMemberSearch) return true;
				return `${member.name} ${member.email}`
					.toLocaleLowerCase()
					.includes(normalizedMemberSearch);
			}),
		[initialSetup.members, normalizedMemberSearch],
	);
	const target = initialSetup.members.find(
		(member) => member.id === targetUserId,
	);

	const previewQuery = useQuery({
		queryKey: [
			"content-transfer-preview",
			sourceKey,
			sourceFolderId,
			targetUserId,
		],
		queryFn: () => {
			if (!sourceFolderId || !targetUserId) {
				throw new Error("Choose a source folder and destination member");
			}
			return getContentTransferPreview({
				source,
				sourceRootFolderId: sourceFolderId,
				targetUserId,
			});
		},
		enabled: Boolean(sourceFolderId && targetUserId),
		retry: false,
		staleTime: 0,
	});

	const operationsQuery = useQuery({
		queryKey: ["content-transfer-operations"],
		queryFn: getContentTransferOperations,
		initialData: initialSetup.operations,
		refetchInterval: (query) =>
			query.state.data?.some(
				(operation) =>
					operation.state === "queued" || operation.state === "running",
			)
				? 3_000
				: false,
	});
	const activeOperation = operationsQuery.data.find(
		(operation) =>
			operation.state === "queued" || operation.state === "running",
	);

	const transferMutation = useMutation({
		mutationFn: async () => {
			const preview = previewQuery.data;
			if (!sourceFolderId || !targetUserId || !preview) {
				throw new Error("Review the transfer first");
			}
			return startContentTransfer({
				source,
				sourceRootFolderId: sourceFolderId,
				targetUserId,
				previewToken: preview.previewToken,
			});
		},
		onSuccess: async () => {
			toast.success("Content transfer started");
			setConfirmation("");
			await queryClient.invalidateQueries({
				queryKey: ["content-transfer-operations"],
			});
		},
		onError: (error) => {
			toast.error(getClientErrorMessage(error, "Unable to start transfer"));
			previewQuery.refetch();
		},
	});

	const preview = previewQuery.data;
	const confirmationMatches =
		Boolean(target) &&
		confirmation.trim().toLocaleLowerCase() ===
			target?.email.toLocaleLowerCase();
	const canStart =
		Boolean(preview) &&
		preview?.blockedReasons.length === 0 &&
		confirmationMatches &&
		!activeOperation &&
		!transferMutation.isPending;

	return (
		<div className="flex flex-col gap-10">
			<SettingsSection title="Content management">
				<p className="-mt-1 mb-3 text-ui text-fg-2">
					Move a folder of caps into a member's library.
				</p>
				<Card>
					<div className="grid gap-5 lg:grid-cols-[minmax(0,1fr)_40px_minmax(0,1fr)]">
						<div className="min-w-0">
							<div className="flex gap-2 items-center mb-3">
								<FolderTree aria-hidden className="size-4 text-fg-3" />
								<h3
									id={sourceHeadingId}
									className="font-medium text-ui text-fg-1"
								>
									Source folder
								</h3>
							</div>
							<SelectRoot
								value={sourceKey}
								onValueChange={(value) => {
									setSourceKey(value);
									setSourceFolderId(null);
									setFolderSearch("");
									setConfirmation("");
								}}
							>
								<SelectTrigger aria-labelledby={sourceHeadingId}>
									<SelectValue placeholder="Choose a source" />
								</SelectTrigger>
								<SelectContent>
									{sourceOptions.map((option) => (
										<SelectItem key={option.value} value={option.value}>
											<span className="block min-w-0 truncate">
												{option.label}
											</span>
										</SelectItem>
									))}
								</SelectContent>
							</SelectRoot>
							<div className="relative mt-3">
								<Search
									aria-hidden
									className="absolute left-3 top-1/2 z-10 size-4 -translate-y-1/2 text-fg-3"
								/>
								<Input
									value={folderSearch}
									onChange={(event) => setFolderSearch(event.target.value)}
									placeholder="Search folders"
									aria-label="Search folders"
									className="pl-9"
								/>
							</div>
							<div className="overflow-y-auto mt-2 h-72 rounded-lg border bg-app-surface border-app-line custom-scroll">
								{foldersQuery.isLoading ? (
									<div className="flex justify-center items-center h-full">
										<LoadingSpinner size={24} />
									</div>
								) : foldersQuery.isError ? (
									<div className="flex flex-col gap-3 justify-center items-center h-full">
										<p className="text-ui text-fg-2">Couldn't load folders</p>
										<Button
											variant="gray"
											size="sm"
											onClick={() => foldersQuery.refetch()}
										>
											<RefreshCw aria-hidden className="size-4" />
											Retry
										</Button>
									</div>
								) : filteredFolders.length === 0 ? (
									<div className="flex justify-center items-center px-5 h-full text-center text-ui text-fg-2">
										{normalizedFolderSearch
											? "No folders match your search"
											: "No shared folders yet"}
									</div>
								) : (
									<div className="py-1">
										{filteredFolders.map((folder) => (
											<button
												type="button"
												key={folder.id}
												aria-pressed={sourceFolderId === folder.id}
												title={folder.path}
												onClick={() => {
													setSourceFolderId(folder.id);
													setConfirmation("");
												}}
												className={clsx(
													"flex gap-3 items-center px-3 w-full h-11 text-left transition-colors duration-150 focus-ring",
													sourceFolderId === folder.id
														? "bg-app-accent-soft text-fg-1 shadow-[inset_2px_0_0_var(--app-accent)]"
														: "hover:bg-app-hover",
												)}
											>
												<Folder
													aria-hidden
													className="size-4 shrink-0 text-fg-3"
												/>
												<span className="flex-1 min-w-0 truncate text-ui text-fg-1">
													{folder.path}
												</span>
												<span className="tabular-nums shrink-0 text-caption text-fg-2">
													{folder.videoCount.toLocaleString()}
													<span className="sr-only"> caps</span>
												</span>
											</button>
										))}
									</div>
								)}
							</div>
						</div>

						<div className="hidden justify-center items-center lg:flex">
							<ArrowRight aria-hidden className="size-5 text-fg-3" />
						</div>

						<div className="min-w-0">
							<div className="flex gap-2 items-center mb-3">
								<UserRound aria-hidden className="size-4 text-fg-3" />
								<h3 className="font-medium text-ui text-fg-1">
									Destination member
								</h3>
							</div>
							{/* Same height as the source picker so both lists line up. */}
							<p className="flex items-center h-8 text-ui text-fg-2 [@media(pointer:coarse)]:h-10">
								Into their personal library
							</p>
							<div className="relative mt-3">
								<Search
									aria-hidden
									className="absolute left-3 top-1/2 z-10 size-4 -translate-y-1/2 text-fg-3"
								/>
								<Input
									value={memberSearch}
									onChange={(event) => setMemberSearch(event.target.value)}
									placeholder="Search members"
									aria-label="Search members"
									className="pl-9"
								/>
							</div>
							<div className="overflow-y-auto mt-2 h-72 rounded-lg border bg-app-surface border-app-line custom-scroll">
								{filteredMembers.length === 0 ? (
									<div className="flex justify-center items-center px-5 h-full text-center text-ui text-fg-2">
										No members match your search
									</div>
								) : (
									<div className="py-1">
										{filteredMembers.map((member) => (
											<button
												type="button"
												key={member.id}
												aria-pressed={targetUserId === member.id}
												onClick={() => {
													setTargetUserId(member.id);
													setConfirmation("");
												}}
												className={clsx(
													"flex gap-3 items-center px-3 w-full h-12 text-left transition-colors duration-150 focus-ring",
													targetUserId === member.id
														? "bg-app-accent-soft text-fg-1 shadow-[inset_2px_0_0_var(--app-accent)]"
														: "hover:bg-app-hover",
												)}
											>
												<div
													aria-hidden
													className="flex justify-center items-center font-medium rounded-full size-7 shrink-0 text-caption bg-app-sunken text-fg-2"
												>
													{member.name.slice(0, 1).toUpperCase()}
												</div>
												<span className="min-w-0">
													<span className="block truncate text-ui text-fg-1">
														{member.name}
													</span>
													<span className="block truncate text-caption text-fg-2">
														{member.email}
													</span>
												</span>
											</button>
										))}
									</div>
								)}
							</div>
						</div>
					</div>

					{sourceFolderId && targetUserId && (
						<div className="pt-5 mt-5 border-t border-app-line">
							{previewQuery.isLoading || previewQuery.isFetching ? (
								<output className="flex gap-3 justify-center items-center h-32 text-ui text-fg-2">
									<LoadingSpinner size={22} themeColors />
									Reviewing transfer
								</output>
							) : previewQuery.isError ? (
								<div
									role="alert"
									className="flex flex-wrap gap-3 justify-between items-center p-4 rounded-lg border bg-app-danger-soft border-app-danger-line"
								>
									<p className="min-w-0 text-ui text-app-danger-text">
										{getClientErrorMessage(
											previewQuery.error,
											"Unable to review transfer",
										)}
									</p>
									<Button
										variant="gray"
										size="sm"
										onClick={() => previewQuery.refetch()}
									>
										<RefreshCw aria-hidden className="size-4" />
										Retry
									</Button>
								</div>
							) : preview ? (
								<div className="flex flex-col gap-4">
									<div className="flex gap-3 items-start">
										<ShieldCheck
											aria-hidden
											className="mt-0.5 size-5 shrink-0 text-app-accent"
										/>
										<div className="min-w-0">
											<p className="font-medium break-words text-ui text-fg-1">
												{preview.sourceFolderPath} to {preview.target.email}
											</p>
											<p className="mt-1 text-caption text-fg-2">
												Ownership and media paths will change. Existing links,
												metadata, comments, and analytics remain attached to
												each Cap.
											</p>
										</div>
									</div>
									<PreviewSummary preview={preview} />

									{preview.publicFolderCount > 0 && (
										<div className="flex gap-3 items-start p-3 rounded-lg border bg-amber-2 border-amber-6">
											<AlertTriangle
												aria-hidden
												className="mt-0.5 size-4 shrink-0 text-amber-11"
											/>
											<p className="text-caption text-amber-12">
												{preview.publicFolderCount} public folder
												{preview.publicFolderCount === 1 ? "" : "s"} will become
												private in the destination library.
											</p>
										</div>
									)}

									{preview.blockedReasons.length > 0 && (
										<div className="p-3 rounded-lg border bg-app-danger-soft border-app-danger-line">
											{preview.blockedReasons.map((reason) => (
												<div key={reason} className="flex gap-2 items-start">
													<AlertTriangle
														aria-hidden
														className="mt-0.5 size-4 shrink-0 text-app-danger-text"
													/>
													<p className="text-caption text-app-danger-text">
														{reason}
													</p>
												</div>
											))}
											{preview.blockedVideos.slice(0, 5).map((video) => (
												<p
													key={video.videoId}
													className="mt-1 ml-6 break-words text-caption text-app-danger-text"
												>
													{video.name}: {video.reason}
												</p>
											))}
										</div>
									)}

									<div className="flex flex-col gap-3 sm:flex-row sm:items-end">
										<div className="flex-1 min-w-0">
											<label
												htmlFor={confirmationId}
												className="block mb-2 font-medium break-words text-caption text-fg-2"
											>
												Type {preview.target.email} to confirm
											</label>
											<Input
												id={confirmationId}
												value={confirmation}
												onChange={(event) =>
													setConfirmation(event.target.value)
												}
												autoComplete="off"
												placeholder={preview.target.email}
											/>
										</div>
										<Button
											variant="primary"
											disabled={!canStart}
											spinner={transferMutation.isPending}
											spinnerColor="currentColor"
											spinnerBorderColor="rgba(128,128,128,0.25)"
											onClick={() => transferMutation.mutate()}
											className="shrink-0 sm:min-w-44"
										>
											{!transferMutation.isPending && (
												<ArrowRight aria-hidden className="size-4" />
											)}
											{activeOperation
												? "Transfer in progress"
												: "Start transfer"}
										</Button>
									</div>
								</div>
							) : null}
						</div>
					)}
				</Card>
			</SettingsSection>

			<SettingsSection
				title="Transfer history"
				action={
					<Button
						variant="secondary"
						size="xs"
						onClick={() => operationsQuery.refetch()}
						disabled={operationsQuery.isFetching}
						className="gap-1.5 px-3 h-8 shrink-0"
					>
						<RefreshCw
							className={clsx(
								"size-3.5",
								operationsQuery.isFetching && "animate-spin",
							)}
						/>
						Refresh
					</Button>
				}
			>
				<Card className="overflow-hidden p-0">
					<div>
						{operationsQuery.data.length === 0 ? (
							<div className="flex justify-center items-center h-28 text-ui text-fg-2">
								No transfers yet
							</div>
						) : (
							operationsQuery.data.map((operation, index) => {
								const progress = isContentTransferProgress(operation.result)
									? operation.result
									: null;
								const percent = progress?.totalVideos
									? Math.round(
											(progress.processedVideos / progress.totalVideos) * 100,
										)
									: operation.state === "succeeded"
										? 100
										: 0;

								return (
									<div
										key={operation.id}
										className={clsx(
											"p-4 bg-app-surface",
											index > 0 && "border-t border-app-line",
										)}
									>
										<div className="flex flex-wrap gap-3 justify-between items-center">
											<div className="flex gap-3 items-center min-w-0">
												{operation.state === "succeeded" ? (
													<CheckCircle2
														aria-hidden
														className="size-4 shrink-0 text-green-11"
													/>
												) : operation.state === "failed" ? (
													<AlertTriangle
														aria-hidden
														className="size-4 shrink-0 text-app-danger-text"
													/>
												) : (
													<LoadingSpinner size={16} thickness={2} themeColors />
												)}
												<div className="min-w-0">
													<p className="font-medium text-ui text-fg-1">
														{progress
															? `${progress.processedVideos.toLocaleString()} of ${progress.totalVideos.toLocaleString()} Caps`
															: "Content transfer"}
													</p>
													<p className="mt-0.5 text-caption text-fg-2">
														{new Date(operation.createdAt).toLocaleString()}
													</p>
												</div>
											</div>
											<span
												className={clsx(
													"px-2 py-0.5 font-medium rounded-full text-caption",
													operationStatusClass(operation.state),
												)}
											>
												{operationLabel(operation.state)}
											</span>
										</div>

										{progress && (
											<>
												<div
													role="progressbar"
													aria-label="Transfer progress"
													aria-valuemin={0}
													aria-valuemax={100}
													aria-valuenow={Math.min(100, percent)}
													className="overflow-hidden mt-3 h-1.5 rounded-full bg-app-sunken"
												>
													<div
														className={clsx(
															"h-full transition-[width] duration-300 ease-snap motion-reduce:transition-none",
															operation.state === "failed"
																? "bg-app-danger"
																: operation.state === "succeeded"
																	? "bg-green-9"
																	: "bg-app-accent",
														)}
														style={{ width: `${Math.min(100, percent)}%` }}
													/>
												</div>
												<div className="flex flex-wrap gap-x-4 gap-y-1 mt-2 text-caption text-fg-2">
													<span>
														{progress.copiedObjects.toLocaleString()} objects
														copied
													</span>
													<span>
														{progress.transferredVideos.toLocaleString()}{" "}
														ownership changes
													</span>
													{progress.cleanupWarnings.length > 0 && (
														<span className="text-amber-11">
															{progress.cleanupWarnings.length} cleanup warning
															{progress.cleanupWarnings.length === 1 ? "" : "s"}
														</span>
													)}
												</div>
											</>
										)}

										{operation.errorMessage && (
											<p className="mt-2 text-caption text-app-danger-text">
												{operation.errorMessage}
											</p>
										)}
									</div>
								);
							})
						)}
					</div>
				</Card>
			</SettingsSection>
		</div>
	);
}
