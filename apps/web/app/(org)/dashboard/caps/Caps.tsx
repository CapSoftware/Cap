"use client";

import type { videos as videosSchema } from "@cap/database/schema";
import type { VideoMetadata } from "@cap/database/types";
import type { SpaceRuleSource, ViewerSettingKey } from "@cap/web-backend";
import type { ImageUpload, Video } from "@cap/web-domain";
import clsx from "clsx";
import { Effect, Exit } from "effect";
import { AnimatePresence } from "framer-motion";
import { Archive, FolderPlus } from "lucide-react";
import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import {
	type SeededThumbnails,
	SeededThumbnailsProvider,
} from "@/components/VideoThumbnail";
import { DEFAULT_DASHBOARD_PAGE_SIZE } from "@/lib/dashboard-page-size";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { parsePageParam } from "@/lib/page-param";
import { useVideosAnalyticsQuery } from "@/lib/Queries/Analytics";
import { DeleteCapsDialog } from "../_components/DeleteCapsDialog";
import {
	ArchiveDoodle,
	libraryDoodleHost,
} from "../_components/library-doodles";
import { useDashboardContext } from "../Contexts";
import {
	NewFolderDialog,
	SelectedCapsBar,
	UploadPlaceholderCard,
} from "./components";
import { CapCard } from "./components/CapCard/CapCard";
import { CapGridItem } from "./components/CapGridItem";
import {
	CapListHeader,
	listControlClass,
	PageSizeSelect,
} from "./components/CapListHeader";
import { CapPagination } from "./components/CapPagination";
import { DragHint } from "./components/DragHint";
import { EmptyCapState } from "./components/EmptyCapState";
import type { FolderDataType } from "./components/Folder";
import { FoldersSection } from "./components/FoldersSection";
import { useArchiveCaps, useLeavingCaps } from "./components/useArchiveCaps";
import { useCapSelection } from "./components/useCapSelection";
import { useCapsMoved } from "./components/useCapsMoved";
import { useUploadingStatus } from "./UploadingContext";

export type VideoData = {
	id: Video.VideoId;
	ownerId: string;
	name: string;
	createdAt: Date;
	public: boolean;
	totalComments: number;
	totalReactions: number;
	foldersData: FolderDataType[];
	sharedOrganizations: {
		id: string;
		name: string;
		iconUrl?: ImageUpload.ImageUrl | null;
	}[];
	sharedSpaces?: {
		id: string;
		name: string;
		isOrg: boolean;
		organizationId: string;
		iconUrl?: ImageUpload.ImageUrl | null;
		settings?: Partial<Record<ViewerSettingKey, boolean>> | null;
		hasPassword?: boolean;
	}[];
	ownerName: string;
	metadata?: VideoMetadata;
	source: typeof videosSchema.$inferSelect.source;
	isScreenshot: boolean;
	hasPassword: boolean;
	hasInheritedPassword?: boolean;
	inheritedPasswordSources?: SpaceRuleSource[];
	inheritedSpaceSettings?: Partial<Record<ViewerSettingKey, SpaceRuleSource[]>>;
	hasActiveUpload: boolean;
	settings?: Partial<Record<ViewerSettingKey, boolean>> | null;
	archivedAt?: Date | null;
	linkExpiresAt?: Date | null;
	linkExpiryAction?: Video.LinkExpiryAction | null;
	linkExpiredAt?: Date | null;
}[];

const capCount = (n: number) => `${n} Cap${n === 1 ? "" : "s"}`;

export const Caps = ({
	data,
	count,
	analyticsEnabled,
	folders,
	thumbnails,
	pageSize = DEFAULT_DASHBOARD_PAGE_SIZE,
	archivedCount = 0,
	view = "library",
	teamPath,
	inbox,
}: {
	data: VideoData;
	count: number;
	folders: FolderDataType[];
	analyticsEnabled: boolean;
	thumbnails?: SeededThumbnails;
	pageSize?: number;
	archivedCount?: number;
	view?: "library" | "archived";
	teamPath?: ReactNode;
	inbox?: ReactNode;
}) => {
	const router = useRouter();
	const params = useSearchParams();
	const page = parsePageParam(params.get("page"));
	const { user } = useDashboardContext();
	const isArchivedView = view === "archived";
	const [openNewFolderDialog, setOpenNewFolderDialog] = useState(false);
	const [keyDeleteOpen, setKeyDeleteOpen] = useState(false);
	const totalPages = Math.ceil(count / pageSize);
	const moveLocation = { type: "personal" } as const;

	const [isUploading, uploadingCapId] = useUploadingStatus();
	const listedVideos = useMemo(
		() =>
			!isArchivedView && isUploading && uploadingCapId
				? data.filter((video) => video.id !== uploadingCapId)
				: data,
		[data, isArchivedView, isUploading, uploadingCapId],
	);
	const leavingCaps = useLeavingCaps(listedVideos);
	const visibleVideos = leavingCaps.present;
	const pageIds = useMemo(
		() => visibleVideos.map((video) => video.id),
		[visibleVideos],
	);
	const selectAllView = useMemo(
		() =>
			isArchivedView
				? ({ type: "archived" } as const)
				: ({ type: "personal" } as const),
		[isArchivedView],
	);
	const selection = useCapSelection({
		pageIds,
		totalCount: count,
		view: selectAllView,
	});
	const selectedCaps = selection.selected;
	const setSelectedCaps = selection.setSelected;

	useCapsMoved((ids) =>
		setSelectedCaps((current) => current.filter((id) => !ids.includes(id))),
	);

	const archiveCaps = useArchiveCaps({
		onDone: (ids) =>
			setSelectedCaps((current) => current.filter((id) => !ids.includes(id))),
		onLeave: leavingCaps.leave,
		onReturn: leavingCaps.restore,
	});
	const shownCount = count - leavingCaps.leavingCount;
	const shownArchivedCount =
		archivedCount + (isArchivedView ? 0 : leavingCaps.leavingCount);

	const anyCapSelected = selectedCaps.length > 0;

	const analyticsQuery = useVideosAnalyticsQuery(
		data.map((video) => video.id),
		analyticsEnabled,
	);
	const analytics: Partial<Record<Video.VideoId, number>> =
		analyticsQuery.data || {};
	const isLoadingAnalytics = analyticsEnabled && analyticsQuery.isLoading;

	const rpc = useRpcClient() as {
		VideoDelete: (id: Video.VideoId) => Effect.Effect<void, unknown, never>;
	};

	const { mutate: deleteCaps, isPending: isDeletingCaps } = useEffectMutation({
		mutationFn: Effect.fn(function* (ids: Video.VideoId[]) {
			if (ids.length === 0) return { success: 0 };

			const results = yield* Effect.all(
				ids.map((id) => rpc.VideoDelete(id).pipe(Effect.exit)),
				{ concurrency: 10 },
			);

			const successCount = results.filter(Exit.isSuccess).length;

			const errorCount = ids.length - successCount;

			if (successCount > 0 && errorCount > 0) {
				return { success: successCount, error: errorCount };
			} else if (successCount > 0) {
				return { success: successCount };
			} else {
				return yield* Effect.fail(
					new Error(`Couldn't delete ${capCount(errorCount)}. Try again.`),
				);
			}
		}),
		onMutate: (ids: Video.VideoId[]) =>
			toast.loading(`Deleting ${capCount(ids.length)}`),
		onSuccess: (
			data: { success: number; error?: number },
			_ids: Video.VideoId[],
			toastId: string | number | undefined,
		) => {
			setSelectedCaps([]);
			router.refresh();
			if (data.error) {
				toast.warning(
					`${data.success} deleted, ${data.error} couldn't be deleted`,
					{ id: toastId },
				);
			} else {
				toast.success(`Deleted ${capCount(data.success)}`, { id: toastId });
			}
		},
		onError: (
			error: unknown,
			_ids: Video.VideoId[],
			toastId: string | number | undefined,
		) => {
			const message =
				error instanceof Error
					? error.message
					: "Couldn't delete these Caps. Try again.";
			toast.error(message, { id: toastId });
		},
	});

	const { mutateAsync: deleteCapAsync, isPending: isDeletingCap } =
		useEffectMutation({
			mutationFn: Effect.fn(function* (id: Video.VideoId) {
				yield* rpc.VideoDelete(id);
			}),
			onSuccess: () => {
				toast.success("Cap deleted");
				router.refresh();
			},
			onError: (_error: unknown) => toast.error("Couldn't delete this Cap"),
		});

	useEffect(() => {
		const handleKeyDown = (e: KeyboardEvent) => {
			const isDeleteKey =
				e.key === "Delete" || (e.key === "Backspace" && e.metaKey);
			if (!isDeleteKey || selectedCaps.length === 0) return;
			const active = document.activeElement;
			// The key only asks: it opens the same confirmation as the bar's
			// delete button, and never from text fields, dialogs, menus or a held
			// key.
			if (
				e.repeat ||
				isDeletingCaps ||
				["INPUT", "TEXTAREA", "SELECT"].includes(active?.tagName || "") ||
				(active instanceof HTMLElement && active.isContentEditable) ||
				active?.closest('[role="dialog"], [role="alertdialog"], [role="menu"]')
			)
				return;
			e.preventDefault();
			setKeyDeleteOpen(true);
		};

		window.addEventListener("keydown", handleKeyDown);

		return () => {
			window.removeEventListener("keydown", handleKeyDown);
		};
	}, [selectedCaps.length, isDeletingCaps]);

	if (
		!isArchivedView &&
		shownCount === 0 &&
		folders.length === 0 &&
		shownArchivedCount === 0
	)
		return teamPath || inbox ? (
			<div className="flex flex-col w-full h-full">
				{teamPath}
				{inbox}
				<EmptyCapState />
			</div>
		) : (
			<EmptyCapState />
		);

	const archivedLink =
		!isArchivedView && shownArchivedCount > 0 ? (
			<Link
				href="/dashboard/caps/archived"
				className={clsx(listControlClass, "gap-2 px-3")}
			>
				<Icon icon={Archive} size={14} className="text-fg-3" />
				<span>Archived</span>
				<span className="tabular-nums text-fg-2">
					{shownArchivedCount.toLocaleString("en-US")}
				</span>
			</Link>
		) : null;

	const newFolderButton =
		!isArchivedView && folders.length === 0 ? (
			<AppButton
				variant="ghost"
				onClick={() => setOpenNewFolderDialog(true)}
				aria-label="New folder"
				className="max-sm:w-10 max-sm:h-10 max-sm:px-0"
			>
				<Icon icon={FolderPlus} size={16} className="text-fg-3" />
				<span className="max-sm:hidden">New folder</span>
			</AppButton>
		) : null;

	return (
		<div className="flex relative flex-col w-full h-full">
			{isArchivedView ? (
				visibleVideos.length > 0 && (
					<p className="mb-8 max-w-xl text-body text-fg-2 text-pretty">
						Archived Caps are hidden from My Caps and your folders. Their links,
						comments and any spaces they are shared with keep working.
					</p>
				)
			) : (
				<>
					<NewFolderDialog
						open={openNewFolderDialog}
						onOpenChange={setOpenNewFolderDialog}
					/>
					{teamPath}
					{inbox}
					<FoldersSection
						title="Folders"
						scope="personal"
						folders={folders}
						canMove
						moveRootLabel="My Caps"
						onNewFolder={() => setOpenNewFolderDialog(true)}
					/>
				</>
			)}
			{isArchivedView && visibleVideos.length === 0 && (
				<div
					className={clsx(
						libraryDoodleHost,
						"flex flex-col gap-3 items-center px-6 py-16 mx-auto w-full max-w-2xl text-center rounded-2xl border border-dashed animate-in fade-in motion-reduce:animate-none border-app-line-strong bg-app-surface",
					)}
				>
					<ArchiveDoodle />
					<div className="flex flex-col gap-1 items-center">
						<h2 className="text-title-sm text-fg-1">Nothing archived</h2>
						<p className="max-w-sm text-body text-fg-2 text-pretty">
							Archived Caps leave My Caps and folders. Links, comments and
							spaces keep working.
						</p>
					</div>
					<Link
						href="/dashboard/caps"
						className={clsx(listControlClass, "px-3 mt-1")}
					>
						Back to My Caps
					</Link>
				</div>
			)}
			{visibleVideos.length === 0 && (archivedLink || newFolderButton) && (
				<div className="flex gap-2 justify-end items-center mb-5">
					{newFolderButton}
					{archivedLink}
				</div>
			)}
			{visibleVideos.length > 0 && (
				<>
					<CapListHeader
						title="Videos and screenshots"
						count={shownCount}
						selectionState={selection.pageState}
						onToggleSelectAll={selection.togglePage}
						actions={
							<>
								{newFolderButton}
								{archivedLink}
								<PageSizeSelect pageSize={pageSize} />
							</>
						}
					/>

					<SeededThumbnailsProvider value={thumbnails}>
						<div className="grid relative grid-cols-1 gap-x-5 gap-y-6 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4 2xl:grid-cols-5">
							{!isArchivedView && isUploading && (
								<UploadPlaceholderCard key={"upload-placeholder"} />
							)}
							<AnimatePresence
								initial={false}
								mode="popLayout"
								custom={leavingCaps.leaving}
							>
								{visibleVideos.map((video) => {
									const videoAnalytics = analytics[video.id];
									return (
										<CapGridItem
											key={video.id}
											id={video.id}
											layoutDependency={visibleVideos}
											returning={leavingCaps.returning.has(video.id)}
										>
											<CapCard
												key={video.id}
												cap={video}
												analytics={videoAnalytics ?? 0}
												onDelete={() => deleteCapAsync(video.id)}
												userId={user?.id}
												isLoadingAnalytics={isLoadingAnalytics}
												isSelected={selectedCaps.includes(video.id)}
												anyCapSelected={anyCapSelected}
												onSelectToggle={(options) =>
													selection.toggle(video.id, options)
												}
												selectedIds={selectedCaps}
												canMove={!isArchivedView}
												moveLocation={moveLocation}
												moveRootLabel="My Caps"
												isArchived={isArchivedView}
												onArchiveToggle={() =>
													void archiveCaps.mutate({
														ids: [video.id],
														archived: !isArchivedView,
													})
												}
											/>
										</CapGridItem>
									);
								})}
							</AnimatePresence>
						</div>
					</SeededThumbnailsProvider>
				</>
			)}
			{(data.length >= pageSize || page !== 1) && (
				<div className="mt-7">
					<CapPagination
						currentPage={page}
						totalPages={totalPages}
						hrefForPage={
							isArchivedView
								? (target) => `/dashboard/caps/archived?page=${target}`
								: undefined
						}
					/>
				</div>
			)}
			{/* Room to scroll the last row and the pager clear of the fixed
			    selection bar. */}
			{anyCapSelected && (
				<div aria-hidden className="h-28 shrink-0 max-sm:h-[232px]" />
			)}
			<SelectedCapsBar
				selectedCaps={selectedCaps}
				setSelectedCaps={setSelectedCaps}
				deleteSelectedCaps={() => deleteCaps(selectedCaps)}
				isDeleting={isDeletingCaps || isDeletingCap}
				moveLocation={isArchivedView ? undefined : moveLocation}
				moveRootLabel={isArchivedView ? undefined : "My Caps"}
				selection={selection}
				archive={{
					mode: isArchivedView ? "unarchive" : "archive",
					isPending: archiveCaps.isPending,
					onArchive: () =>
						void archiveCaps.mutate({
							ids: selectedCaps,
							archived: !isArchivedView,
						}),
				}}
			/>
			<DeleteCapsDialog
				open={keyDeleteOpen && anyCapSelected}
				count={selectedCaps.length}
				loading={isDeletingCaps}
				onConfirm={() => {
					deleteCaps(selectedCaps);
					setKeyDeleteOpen(false);
				}}
				onCancel={() => setKeyDeleteOpen(false)}
			/>
			{!isArchivedView && (
				<DragHint caps="Drop on a folder to move, or on a space to share" />
			)}
		</div>
	);
};
