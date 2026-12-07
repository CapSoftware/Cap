"use client";

import {
	Dialog,
	DialogContent,
	DialogHeader,
	DialogTitle,
	Input,
	LoadingSpinner,
} from "@cap/ui";
import type { Video } from "@cap/web-domain";
import { zodResolver } from "@hookform/resolvers/zod";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { Search, Video as VideoIcon } from "lucide-react";
import {
	type KeyboardEvent,
	useCallback,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { useForm } from "react-hook-form";
import { toast } from "sonner";
import * as z from "zod";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import VirtualizedVideoGrid from "./VirtualizedVideoGrid";

export interface VideoData {
	id: Video.VideoId;
	ownerId: string;
	name: string;
	createdAt: Date;
	isScreenshot?: boolean;
	totalComments: number;
	totalReactions: number;
	ownerName: string;
	folderName?: string | null;
	folderColor?: "normal" | "blue" | "red" | "yellow" | null;
	metadata?: {
		customCreatedAt?: string;
	};
}

type UpdateVideosResult = {
	success: boolean;
	message?: string;
	error?: string;
};

type VideosResult = {
	success: boolean;
	data?: VideoData[];
	error?: string;
};

type VideoIdsResult = {
	success: boolean;
	data?: Video.VideoId[];
	error?: string;
};

interface AddVideosDialogBaseProp<T> {
	open: boolean;
	onClose: () => void;
	entityId: T;
	entityName: string;
	onVideosAdded?: () => void;
	addVideos: (
		entityId: T,
		videoIds: Video.VideoId[],
	) => Promise<UpdateVideosResult>;
	removeVideos: (
		entityId: T,
		videoIds: Video.VideoId[],
	) => Promise<UpdateVideosResult>;
	getVideos: () => Promise<VideosResult>;
	getEntityVideoIds: () => Promise<VideoIdsResult>;
}

const filterTabs = [
	{ id: "all", label: "All" },
	{ id: "added", label: "Added" },
	{ id: "notAdded", label: "Not added" },
] as const;
type FilterTab = (typeof filterTabs)[number]["id"];

const GRID_HEIGHT = "min(52vh, 520px)";

const videoCount = (count: number) => `${count} video${count === 1 ? "" : "s"}`;

const formSchema = z.object({
	search: z.string(),
});

function AddVideosDialogBase<T>({
	open,
	onClose,
	entityId,
	entityName,
	onVideosAdded,
	addVideos,
	removeVideos,
	getVideos,
	getEntityVideoIds,
}: AddVideosDialogBaseProp<T>) {
	const [selectedVideos, setSelectedVideos] = useState<Video.VideoId[]>([]);
	const dialogSession = useRef(0);
	const [searchTerm, setSearchTerm] = useState("");
	const tabsId = useId();
	const tabRefs = useRef<(HTMLButtonElement | null)[]>([]);

	const queryClient = useQueryClient();

	const form = useForm<z.infer<typeof formSchema>>({
		resolver: zodResolver(formSchema),
		defaultValues: {
			search: "",
		},
	});

	const { data: videosData, isLoading } = useQuery<VideoData[]>({
		queryKey: ["user-videos"],
		queryFn: async () => {
			const result = await getVideos();
			if (!result.success || !result.data) {
				throw new Error(result.error ?? "Failed to fetch videos");
			}
			return result.data;
		},
		enabled: open,
		refetchOnWindowFocus: false,
		gcTime: 1000 * 60 * 5,
	});

	const { data: entityVideoIds } = useQuery<Video.VideoId[]>({
		queryKey: ["entity-video-ids", entityId, entityName],
		queryFn: async () => {
			const result = await getEntityVideoIds();
			if (!result.success || !result.data) {
				throw new Error(result.error ?? "Failed to fetch video ids");
			}
			return result.data;
		},
		enabled: open,
		refetchOnWindowFocus: false,
		refetchOnMount: true,
		staleTime: 0, // Always fetch fresh data
		gcTime: 0, // Don't cache
	});

	const updateVideosMutation = useMutation({
		mutationFn: async ({
			toAdd,
			toRemove,
		}: {
			toAdd: Video.VideoId[];
			toRemove: Video.VideoId[];
			session: number;
		}) => {
			let addResult: UpdateVideosResult = { success: true };
			let removeResult: UpdateVideosResult = { success: true };
			if (toAdd.length > 0) {
				addResult = await addVideos(entityId, toAdd);
			}
			if (toRemove.length > 0) {
				removeResult = await removeVideos(entityId, toRemove);
			}
			return { addResult, removeResult };
		},
		onSuccess: async (result, { toAdd, toRemove, session }) => {
			const { addResult, removeResult } = result;
			const completed = addResult.success && removeResult.success;

			// Invalidate both queries to ensure UI updates
			await Promise.all([
				queryClient.invalidateQueries({ queryKey: ["user-videos"] }),
				queryClient.invalidateQueries({
					queryKey: ["entity-video-ids", entityId],
				}),
			]);

			if (completed) onVideosAdded?.();
			if (session !== dialogSession.current) return;

			setSelectedVideos((selected) =>
				selected.filter(
					(id) =>
						!(addResult.success && toAdd.includes(id)) &&
						!(removeResult.success && toRemove.includes(id)),
				),
			);

			if (completed) {
				toast.success("Videos updated");
				setSelectedVideos([]);
				onClose();
			} else {
				toast.error(
					addResult.error || removeResult.error || "Couldn't update the videos",
				);
			}
		},
		onError: (error) => {
			toast.error("Couldn't update the videos");
			console.error("Error updating videos:", error);
		},
	});

	const [videoTab, setVideoTab] = useState<FilterTab>("all");

	const handleTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
		const current = filterTabs.findIndex((tab) => tab.id === videoTab);
		let next = current;
		if (event.key === "ArrowRight") next = (current + 1) % filterTabs.length;
		else if (event.key === "ArrowLeft")
			next = (current - 1 + filterTabs.length) % filterTabs.length;
		else if (event.key === "Home") next = 0;
		else if (event.key === "End") next = filterTabs.length - 1;
		else return;
		event.preventDefault();
		const tab = filterTabs[next];
		if (!tab) return;
		setVideoTab(tab.id);
		tabRefs.current[next]?.focus();
	};

	// Memoize filtered videos for stable reference
	const filteredVideos: VideoData[] = useMemo(() => {
		let vids =
			videosData?.filter((video: VideoData) =>
				video.name.toLowerCase().includes(searchTerm.toLowerCase()),
			) || [];
		if (videoTab === "added") {
			vids = vids.filter((video: VideoData) =>
				entityVideoIds?.includes(video.id),
			);
		} else if (videoTab === "notAdded") {
			vids = vids.filter(
				(video: VideoData) => !entityVideoIds?.includes(video.id),
			);
		}
		return vids;
	}, [videosData, searchTerm, videoTab, entityVideoIds]);

	// Memoize handleVideoToggle for stable reference
	const handleVideoToggle = useCallback((videoId: Video.VideoId) => {
		setSelectedVideos((prev) =>
			prev.includes(videoId)
				? prev.filter((id) => id !== videoId)
				: [...prev, videoId],
		);
	}, []);

	// Selecting a video that is already in the entity marks it for removal.
	const toAddCount = entityVideoIds
		? selectedVideos.filter((id) => !entityVideoIds.includes(id)).length
		: 0;
	const toRemoveCount = entityVideoIds ? selectedVideos.length - toAddCount : 0;
	const submitLabel = updateVideosMutation.isPending
		? "Saving…"
		: toAddCount === 0 && toRemoveCount === 0
			? "Add videos"
			: toRemoveCount === 0
				? `Add ${videoCount(toAddCount)}`
				: toAddCount === 0
					? `Remove ${videoCount(toRemoveCount)}`
					: `Save ${toAddCount + toRemoveCount} changes`;

	const handleUpdateVideos = () => {
		if (!entityVideoIds || selectedVideos.length === 0) return;
		const toAdd = selectedVideos.filter((id) => !entityVideoIds.includes(id));
		const toRemove = selectedVideos.filter((id) => entityVideoIds.includes(id));
		updateVideosMutation.mutate({
			toAdd,
			toRemove,
			session: dialogSession.current,
		});
	};

	// Reset state when dialog closes
	useEffect(() => {
		if (!open) {
			setSelectedVideos([]);
			setSearchTerm("");
			form.reset();
		}
		return () => {
			dialogSession.current += 1;
		};
	}, [open, form]);

	const trimmedSearch = searchTerm.trim();
	const empty = trimmedSearch
		? {
				title: `Nothing matches “${trimmedSearch}”`,
				body: "Try a different search.",
			}
		: videoTab === "added"
			? {
					title: "Nothing added yet",
					body: `Videos you add to ${entityName} show up here.`,
				}
			: videoTab === "notAdded"
				? {
						title: "Nothing left to add",
						body: `All your videos are already in ${entityName}.`,
					}
				: {
						title: "No videos yet",
						body: "Record or upload a video to see it here.",
					};

	return (
		<Dialog open={open} onOpenChange={(open) => !open && onClose()}>
			<DialogContent className="flex flex-col p-0 max-w-2xl">
				<DialogHeader
					icon={<Icon icon={VideoIcon} size={16} />}
					description={`Pick videos to share with ${entityName}.`}
				>
					<DialogTitle>Add videos</DialogTitle>
				</DialogHeader>

				<div className="flex flex-col flex-1 gap-3 px-4 pt-4 pb-2 min-h-0 sm:px-6">
					<div className="flex flex-col gap-2 sm:flex-row sm:items-center">
						<div
							role="tablist"
							aria-label="Filter videos"
							className="flex shrink-0 gap-1 p-1 rounded-lg bg-app-sunken"
						>
							{filterTabs.map((tab, index) => {
								const selected = videoTab === tab.id;
								return (
									<button
										key={tab.id}
										ref={(node) => {
											tabRefs.current[index] = node;
										}}
										type="button"
										role="tab"
										id={`${tabsId}-tab-${tab.id}`}
										aria-selected={selected}
										aria-controls={`${tabsId}-panel`}
										tabIndex={selected ? 0 : -1}
										onClick={() => setVideoTab(tab.id)}
										onKeyDown={handleTabKeyDown}
										className={clsx(
											"flex-1 px-3 h-8 font-medium whitespace-nowrap rounded-md transition-colors duration-150 ease-snap text-ui focus-ring sm:flex-none [@media(pointer:coarse)]:h-9",
											selected
												? "shadow-xs bg-app-surface text-fg-1"
												: "text-fg-2 hover:text-fg-1",
										)}
									>
										{tab.label}
									</button>
								);
							})}
						</div>
						<div className="flex relative flex-1 min-w-0">
							<div className="flex absolute inset-y-0 left-3 z-10 items-center pointer-events-none">
								<Icon icon={Search} size={14} className="text-fg-3" />
							</div>
							<Input
								aria-label="Search your videos"
								placeholder="Search your videos"
								value={searchTerm}
								onChange={(e) => setSearchTerm(e.target.value)}
								className="flex-1 pr-3 pl-8 w-full min-w-full"
							/>
						</div>
					</div>

					<div
						id={`${tabsId}-panel`}
						role="tabpanel"
						aria-labelledby={`${tabsId}-tab-${videoTab}`}
						className="w-full"
						style={{ height: GRID_HEIGHT }}
					>
						{isLoading ? (
							<div className="flex justify-center items-center w-full h-full">
								<LoadingSpinner size={28} />
							</div>
						) : filteredVideos.length === 0 ? (
							<div className="flex flex-col gap-1 justify-center items-center px-6 h-full text-center">
								<p className="font-medium text-body text-fg-1 [overflow-wrap:anywhere]">
									{empty.title}
								</p>
								<p className="max-w-sm text-ui text-fg-2 [overflow-wrap:anywhere]">
									{empty.body}
								</p>
							</div>
						) : (
							<VirtualizedVideoGrid
								videos={filteredVideos}
								selectedVideos={selectedVideos}
								handleVideoToggle={handleVideoToggle}
								entityVideoIds={entityVideoIds || []}
								height={GRID_HEIGHT}
								rowHeight={230}
							/>
						)}
					</div>
				</div>

				<div className="flex flex-shrink-0 gap-3 justify-between items-center px-4 py-3 border-t sm:px-6 border-app-line">
					<p aria-live="polite" className="tabular-nums text-caption text-fg-2">
						{selectedVideos.length > 0 &&
							`${videoCount(selectedVideos.length)} selected`}
					</p>
					<div className="flex gap-2">
						<AppButton
							variant="secondary"
							className="[@media(pointer:coarse)]:h-10"
							onClick={onClose}
						>
							Cancel
						</AppButton>
						<AppButton
							variant="primary"
							className="[@media(pointer:coarse)]:h-10"
							disabled={
								selectedVideos.length === 0 ||
								!entityVideoIds ||
								updateVideosMutation.isPending
							}
							onClick={handleUpdateVideos}
						>
							{submitLabel}
						</AppButton>
					</div>
				</div>
			</DialogContent>
		</Dialog>
	);
}

export default AddVideosDialogBase;
