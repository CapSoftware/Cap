"use client";
import type { Folder, Space } from "@cap/web-domain";
import clsx from "clsx";
import { Globe, Trash2 } from "lucide-react";
import { useReducedMotion } from "motion/react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import {
	moveFolderToFolder,
	moveVideosToFolder,
	moveVideoToFolder,
} from "@/actions/folders/moveVideoToFolder";
import { Icon } from "@/components/app-ui/icon";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import {
	CAP_DRAG_TYPE,
	describeDraggedCaps,
	FOLDER_DRAG_TYPE,
	moveLocationKey,
	parseCapDrag,
	parseFolderDrag,
	resolveMoveLocation,
	serializeFolderDrag,
} from "@/lib/move-items";
import { useCopyCollectionLink } from "@/lib/public-collection-client";
import { Fit, Layout, useRive } from "@/lib/rive";
import { ConfirmationDialog } from "../../_components/ConfirmationDialog";
import { libraryDoodleStyles } from "../../_components/library-doodles";
import { useDashboardContext } from "../../Contexts";
import { registerDropTarget } from "../../folder/[id]/components/ClientCapCard";
import { FoldersDropdown } from "./FoldersDropdown";
import { MoveItemsDialog } from "./MoveItemsDialog";
import { notifyCapsMoved } from "./useCapsMoved";

export type FolderLayout = "grid" | "list";

export type FolderDataType = {
	name: string;
	id: Folder.FolderId;
	color: "normal" | "blue" | "red" | "yellow";
	public: boolean;
	videoCount: number;
	// Drives "Newest/Oldest first" sorting. Optional so older callers that only
	// need the card for a move menu keep working; missing dates sort as oldest.
	createdAt?: Date | string | null;
	spaceId?: Space.SpaceIdOrOrganisationId | null;
	parentId: Folder.FolderId | null;
	canMove?: boolean;
	moveRootLabel?: string;
	layout?: FolderLayout;
};

const FolderCard = ({
	name,
	color,
	public: isPublic,
	id,
	parentId,
	videoCount,
	spaceId,
	canMove,
	moveRootLabel,
	layout = "grid",
}: FolderDataType) => {
	const isList = layout === "list";
	const router = useRouter();
	const reduceMotion = useReducedMotion() ?? false;
	const [confirmDeleteFolderOpen, setConfirmDeleteFolderOpen] = useState(false);
	const [isRenaming, setIsRenaming] = useState(false);
	const [updateName, setUpdateName] = useState(name);
	const [publicEnabled, setPublicEnabled] = useState(isPublic);
	const nameRef = useRef<HTMLInputElement>(null);
	const renameClosedRef = useRef(false);
	const folderRef = useRef<HTMLDivElement>(null);
	const [isDragOver, setIsDragOver] = useState(false);
	const [isMovingVideo, setIsMovingVideo] = useState(false);
	const [isDraggingSelf, setIsDraggingSelf] = useState(false);
	const [isMoveDialogOpen, setIsMoveDialogOpen] = useState(false);
	const { activeOrganization, setUpgradeModalOpen } = useDashboardContext();
	const ownerIsPro = Boolean(activeOrganization?.ownerIsPro);
	const folderHref = spaceId
		? `/dashboard/spaces/${spaceId}/folder/${id}`
		: `/dashboard/folder/${id}`;
	const moveEnabled = canMove ?? !spaceId;
	const effectiveMoveRootLabel =
		moveRootLabel ??
		(!spaceId ? "My Caps" : (activeOrganization?.organization.name ?? "Space"));
	const moveLocation = resolveMoveLocation(
		spaceId,
		activeOrganization?.organization.id,
	);

	const dragStateRef = useRef({
		isDragging: false,
		isAnimating: false,
	});

	const animationTimerRef = useRef<NodeJS.Timeout | null>(null);

	// The mid-grey folder reads on both grounds; the light one glares in dark.
	const artboard = color === "normal" ? "folder-dark" : `folder-${color}`;

	const { rive, RiveComponent: FolderRive } = useRive({
		src: "/rive/dashboard.riv",
		artboard,
		animations: "idle",
		autoplay: false,
		layout: new Layout({
			fit: Fit.Contain,
		}),
	});

	const rpc = useRpcClient();
	const { copy: copyPublicLink } = useCopyCollectionLink(id);

	const deleteFolder = useEffectMutation({
		mutationFn: (id: Folder.FolderId) => rpc.FolderDelete(id),
		onSuccess: () => {
			router.refresh();
			toast.success("Folder deleted");
			setConfirmDeleteFolderOpen(false);
		},
		onError: () => {
			toast.error("Couldn't delete folder");
		},
	});

	const updateFolder = useEffectMutation({
		mutationFn: (data: Folder.FolderUpdate) => rpc.FolderUpdate(data),
		onSuccess: (_result, variables) => {
			if (variables.public === true) {
				toast.success("Folder is public", {
					action: {
						label: "Copy link",
						onClick: () => void copyPublicLink(),
					},
				});
			} else if (variables.public === false) {
				toast.success("Folder is private");
			} else if (variables.name !== undefined) {
				toast.success("Folder renamed");
			}
			router.refresh();
		},
		onError: (_error, variables) => {
			setPublicEnabled(isPublic);
			const failedName = variables.name;
			// Only undo the rename that failed, not one typed since.
			if (failedName !== undefined)
				setUpdateName((current) => (current === failedName ? name : current));
			toast.error(
				variables.public !== undefined
					? "Couldn't change sharing"
					: "Couldn't rename folder",
			);
		},
		onSettled: () => setIsRenaming(false),
	});

	const commitRename = () => {
		// Enter or Escape already closed the field; ignore the blur that
		// follows when it unmounts.
		if (renameClosedRef.current) return;
		renameClosedRef.current = true;
		setIsRenaming(false);
		const nextName = updateName.trim();
		if (!nextName) {
			setUpdateName(name);
			return;
		}
		setUpdateName(nextName);
		if (nextName !== name) updateFolder.mutate({ id, name: nextName });
	};

	const cancelRename = () => {
		renameClosedRef.current = true;
		setUpdateName(name);
		setIsRenaming(false);
		folderRef.current
			?.querySelector<HTMLElement>('[aria-haspopup="menu"]')
			?.focus();
	};

	useEffect(() => {
		if (isRenaming) renameClosedRef.current = false;
		if (isRenaming && nameRef.current) {
			nameRef.current.focus();
			nameRef.current.select();
		}
	}, [isRenaming]);

	useEffect(() => {
		setPublicEnabled(isPublic);
	}, [isPublic]);

	useEffect(() => {
		if (!folderRef.current || !moveEnabled) return;

		const unregister = registerDropTarget(
			folderRef.current,
			async (data) => {
				if (!data || !data.id) return;

				try {
					setIsMovingVideo(true);
					await moveVideoToFolder({
						videoId: data.id,
						folderId: id,
						spaceId,
					});
					toast.success(`Moved to ${name}`);
					router.refresh();
				} catch (error) {
					console.error("Error moving video to folder:", error);
					toast.error(`Couldn't move to ${name}`);
				} finally {
					setIsMovingVideo(false);
					dragStateRef.current.isDragging = false;
				}
			},
			// onDragOver handler
			() => {
				dragStateRef.current.isDragging = true;
				setIsDragOver(true);

				// Clear any pending animation timer
				if (animationTimerRef.current) {
					clearTimeout(animationTimerRef.current);
					animationTimerRef.current = null;
				}

				// Play the folder-open animation
				if (rive) {
					rive.stop();
					rive.play("folder-open");
				}
			},
			// onDragLeave handler
			() => {
				setIsDragOver(false);

				// Clear any pending animation timer
				if (animationTimerRef.current) {
					clearTimeout(animationTimerRef.current);
					animationTimerRef.current = null;
				}

				// Play the folder-close animation
				if (rive) {
					rive.stop();
					rive.play("folder-close");
				}
			},
		);

		// Add global drag end listener
		const handleDragEnd = () => {
			if (dragStateRef.current.isDragging) {
				dragStateRef.current.isDragging = false;
				if (!isDragOver) {
					// Only reset animation if we're not currently over this folder
					if (rive) {
						// Clear any pending animation timer
						if (animationTimerRef.current) {
							clearTimeout(animationTimerRef.current);
							animationTimerRef.current = null;
						}
					}
				}
			}
		};

		document.addEventListener("dragend", handleDragEnd);

		return () => {
			unregister();
			document.removeEventListener("dragend", handleDragEnd);
		};
	}, [id, name, rive, isDragOver, spaceId, moveEnabled, router]);

	const handleDragStart = (e: React.DragEvent<HTMLDivElement>) => {
		if (!moveEnabled || isRenaming) return;

		e.dataTransfer.setData(
			FOLDER_DRAG_TYPE,
			serializeFolderDrag({
				id,
				name: updateName,
				locationKey: moveLocationKey(moveLocation),
			}),
		);
		e.dataTransfer.effectAllowed = "move";

		try {
			const dragPreview = document.createElement("div");
			dragPreview.textContent = updateName;
			dragPreview.className =
				"px-2 py-1.5 text-sm font-medium rounded-lg shadow-md text-gray-1 bg-gray-12";
			dragPreview.style.position = "absolute";
			dragPreview.style.top = "-9999px";
			dragPreview.style.left = "-9999px";
			document.body.appendChild(dragPreview);
			e.dataTransfer.setDragImage(dragPreview, 10, 10);
			setTimeout(() => dragPreview.remove(), 100);
		} catch (error) {
			console.error("Error setting drag image:", error);
		}

		setIsDraggingSelf(true);
	};

	const handleDragOver = (e: React.DragEvent<HTMLDivElement>) => {
		if (!moveEnabled || isDraggingSelf) return;
		const types = e.dataTransfer.types;
		if (!types.includes(CAP_DRAG_TYPE) && !types.includes(FOLDER_DRAG_TYPE))
			return;

		e.preventDefault();
		e.stopPropagation();
		e.dataTransfer.dropEffect = "move";

		if (!isDragOver) {
			setIsDragOver(true);
			dragStateRef.current.isDragging = true;

			if (animationTimerRef.current) {
				clearTimeout(animationTimerRef.current);
				animationTimerRef.current = null;
			}
			if (rive) {
				rive.stop();
				rive.play("folder-open");
			}
		}
	};

	const handleDragLeave = (e: React.DragEvent<HTMLDivElement>) => {
		e.preventDefault();
		e.stopPropagation();

		// Check if this is a real leave event (not just moving within the element)
		// by checking if the related target is not a child of our folder element
		const relatedTarget = e.relatedTarget as Node;
		if (folderRef.current && !folderRef.current.contains(relatedTarget)) {
			setIsDragOver(false);

			// Clear any pending animation timer
			if (animationTimerRef.current) {
				clearTimeout(animationTimerRef.current);
				animationTimerRef.current = null;
			}
			if (rive) {
				rive.stop();
				rive.play("folder-close");
			}
		}
	};

	const handleDrop = async (e: React.DragEvent<HTMLDivElement>) => {
		if (!moveEnabled) return;
		e.preventDefault();
		e.stopPropagation();
		setIsDragOver(false);
		dragStateRef.current.isDragging = false;

		// Clear any pending animation timer
		if (animationTimerRef.current) {
			clearTimeout(animationTimerRef.current);
			animationTimerRef.current = null;
		}

		// Keep the folder open after a successful drop
		if (rive) {
			rive.stop();
			rive.play("folder-close");
		}

		const folderPayload = parseFolderDrag(
			e.dataTransfer.getData(FOLDER_DRAG_TYPE),
		);
		if (folderPayload) {
			if (
				folderPayload.id === id ||
				folderPayload.locationKey !== moveLocationKey(moveLocation)
			)
				return;

			try {
				setIsMovingVideo(true);
				await moveFolderToFolder({
					folderId: folderPayload.id,
					parentId: id,
					spaceId,
				});
				toast.success(`Moved to ${name}`);
				router.refresh();
			} catch (error) {
				console.error("Error moving folder:", error);
				toast.error(`Couldn't move to ${name}`);
			} finally {
				setIsMovingVideo(false);
			}
			return;
		}

		const capPayload = parseCapDrag(e.dataTransfer.getData(CAP_DRAG_TYPE));
		if (!capPayload) return;

		try {
			setIsMovingVideo(true);
			await moveVideosToFolder({
				videoIds: capPayload.ids,
				folderId: id,
				spaceId,
			});
			toast.success(
				capPayload.ids.length > 1
					? `${describeDraggedCaps(capPayload)} moved to ${name}`
					: `Moved to ${name}`,
			);
			notifyCapsMoved(capPayload.ids);
			router.refresh();
		} catch (error) {
			console.error("Error moving video to folder:", error);
			toast.error(`Couldn't move to ${name}`);
		} finally {
			setIsMovingVideo(false);
		}
	};

	const playHover = (animation: "folder-open" | "folder-close") => {
		if (reduceMotion || dragStateRef.current.isDragging || !rive) return;
		if (animationTimerRef.current) {
			clearTimeout(animationTimerRef.current);
			animationTimerRef.current = null;
		}
		animationTimerRef.current = setTimeout(() => {
			rive.stop();
			rive.play(animation);
		}, 50);
	};

	return (
		// biome-ignore lint/a11y/noStaticElementInteractions: drag and drop target; the controls inside are real buttons.
		<div
			ref={folderRef}
			onMouseEnter={() => playHover("folder-open")}
			onMouseLeave={() => playHover("folder-close")}
			draggable={moveEnabled && !isRenaming}
			onDragStart={handleDragStart}
			onDragEnd={() => setIsDraggingSelf(false)}
			onDragOver={handleDragOver}
			onDragLeave={handleDragLeave}
			onDrop={handleDrop}
			className={clsx(
				"flex relative justify-between items-center w-full min-w-0 transition-[border-color,background-color,opacity] duration-150 ease-snap",
				isList
					? clsx(
							"gap-3 px-3 h-10 rounded-none",
							isDragOver ? "bg-app-accent-soft" : "hover:bg-app-hover",
						)
					: clsx(
							"gap-2 pr-1.5 pl-3 h-14 rounded-xl border",
							isDragOver
								? "border-transparent bg-app-accent-soft"
								: "border-app-line bg-app-surface hover:bg-app-hover hover:border-app-line-strong",
						),
				isMovingVideo && "opacity-70",
				isDraggingSelf && "opacity-50",
			)}
		>
			{isDragOver && (
				<svg className={libraryDoodleStyles.dropZone} aria-hidden="true">
					<rect
						x="1"
						y="1"
						rx={isList ? 0 : 11}
						className={clsx(
							libraryDoodleStyles.accent,
							libraryDoodleStyles.march,
						)}
						strokeWidth={2}
					/>
				</svg>
			)}
			{!isRenaming && (
				<Link
					href={folderHref}
					prefetch={false}
					aria-label={`Open folder ${updateName}`}
					className={clsx(
						"absolute inset-0",
						// List rows sit in a clipped container, so their ring is inset.
						isList
							? "outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)]"
							: "rounded-xl focus-ring",
					)}
				/>
			)}
			{moveEnabled && (
				<MoveItemsDialog
					open={isMoveDialogOpen}
					onOpenChange={setIsMoveDialogOpen}
					location={moveLocation}
					rootLabel={effectiveMoveRootLabel}
					item={{
						type: "folder",
						folderId: id,
						currentParentId: parentId,
					}}
				/>
			)}
			<div className="flex flex-1 gap-3 items-center min-w-0">
				<div className="shrink-0 pointer-events-none">
					<FolderRive key={`${color}folder${id}`} className="size-8" />
				</div>
				<div
					className={clsx(
						"flex flex-1 min-w-0",
						isList ? "gap-3 items-center" : "flex-col gap-0.5 justify-center",
					)}
				>
					{isRenaming ? (
						<input
							ref={nameRef}
							type="text"
							aria-label="Folder name"
							maxLength={255}
							value={updateName}
							onClick={(e) => {
								e.preventDefault();
								e.stopPropagation();
							}}
							onChange={(e) => setUpdateName(e.target.value)}
							onBlur={commitRename}
							onKeyDown={(e) => {
								if (e.key === "Enter") {
									e.preventDefault();
									commitRename();
								} else if (e.key === "Escape") {
									e.preventDefault();
									e.stopPropagation();
									cancelRename();
								}
							}}
							className={clsx(
								"relative z-10 px-1.5 -mx-1.5 min-w-0 h-6 font-medium rounded-md outline-none w-[calc(100%+12px)] max-w-none bg-app-surface text-ui text-fg-1 shadow-[0_0_0_1px_var(--app-accent),0_0_0_3px_var(--app-accent-soft)]",
								isList && "flex-1",
							)}
						/>
					) : (
						<span
							title={updateName}
							className={clsx(
								"block min-w-0 font-medium truncate text-ui text-fg-1",
								isList && "flex-1",
							)}
						>
							{updateName}
						</span>
					)}
					<div
						className={clsx(
							"flex gap-1.5 items-center h-4 leading-4",
							isList && "justify-end shrink-0",
						)}
					>
						<span className="leading-4 whitespace-nowrap tabular-nums text-caption text-fg-2">{`${videoCount} ${videoCount === 1 ? "video" : "videos"}`}</span>
						{publicEnabled && (
							<>
								<span aria-hidden className="leading-4 text-caption text-fg-3">
									·
								</span>
								<span className="inline-flex gap-1 items-center font-medium leading-4 text-caption text-app-accent-text">
									<Icon icon={Globe} size={12} />
									<span
										className={clsx("leading-4", isList && "max-sm:sr-only")}
									>
										Public
									</span>
								</span>
							</>
						)}
					</div>
				</div>
			</div>
			<ConfirmationDialog
				loading={deleteFolder.isPending}
				open={confirmDeleteFolderOpen}
				icon={<Icon icon={Trash2} size={16} />}
				onConfirm={() => deleteFolder.mutate(id)}
				onCancel={() => setConfirmDeleteFolderOpen(false)}
				confirmLabel="Delete folder"
				confirmVariant="destructive"
				title="Delete folder?"
				description={`"${name}" and its subfolders will be removed. Caps inside move to ${parentId ? "the parent folder" : effectiveMoveRootLabel}.`}
			/>
			<div className="relative z-10 shrink-0">
				<FoldersDropdown
					id={id}
					name={updateName}
					parentId={parentId}
					public={publicEnabled}
					setIsRenaming={setIsRenaming}
					setConfirmDeleteFolderOpen={setConfirmDeleteFolderOpen}
					nameRef={nameRef}
					onPublicToggle={() => {
						const nextPublic = !publicEnabled;
						if (nextPublic && !ownerIsPro) {
							setUpgradeModalOpen(true);
							return;
						}
						setPublicEnabled(nextPublic);
						updateFolder.mutate({
							id,
							public: nextPublic,
						});
					}}
					onCopyPublicLink={async () => {
						await copyPublicLink();
					}}
					canEdit={moveEnabled}
					canMove={moveEnabled}
					onMove={() => setIsMoveDialogOpen(true)}
				/>
			</div>
		</div>
	);
};

export default FolderCard;
