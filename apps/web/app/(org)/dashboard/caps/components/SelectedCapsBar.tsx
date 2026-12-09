"use client";

import type { Folder, Video } from "@cap/web-domain";
import NumberFlow from "@number-flow/react";
import { AnimatePresence, motion, useReducedMotion } from "framer-motion";
import { Archive, ArchiveRestore, FolderInput, Trash2, X } from "lucide-react";
import { useState } from "react";
import { DeleteCapsDialog } from "@/app/(org)/dashboard/_components/DeleteCapsDialog";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";
import type { MoveLocation } from "@/lib/move-items";
import { useLibraryDrag } from "./DragHint";
import { MoveItemsDialog } from "./MoveItemsDialog";
import { type CapSelection, focusCapCheckbox } from "./useCapSelection";

interface SelectedCapsBarProps {
	selectedCaps: Video.VideoId[];
	setSelectedCaps: (caps: Video.VideoId[]) => void;
	deleteSelectedCaps?: () => void;
	isDeleting?: boolean;
	moveLocation?: MoveLocation;
	moveRootLabel?: string;
	currentFolderId?: Folder.FolderId | null;
	selection?: Pick<
		CapSelection,
		| "canSelectAllMatching"
		| "isAllMatching"
		| "matchingTruncated"
		| "selectAllLimit"
		| "isSelectingAll"
		| "selectAllMatching"
		| "totalCount"
	>;
	archive?: {
		mode: "archive" | "unarchive";
		onArchive: () => void;
		isPending?: boolean;
	};
}

const capsNoun = (count: number) => (count === 1 ? "Cap" : "Caps");

const EASE_OUT = [0.23, 1, 0.32, 1] as const;

const BAR_BUTTON = "max-sm:h-10 [@media(pointer:coarse)]:h-10";

export const SelectedCapsBar = ({
	selectedCaps,
	setSelectedCaps,
	deleteSelectedCaps,
	isDeleting = false,
	moveLocation,
	moveRootLabel,
	currentFolderId = null,
	selection,
	archive,
}: SelectedCapsBarProps) => {
	const [confirmOpen, setConfirmOpen] = useState(false);
	const [moveOpen, setMoveOpen] = useState(false);
	const dragging = useLibraryDrag() !== null;
	const reduceMotion = useReducedMotion() ?? false;
	const count = selectedCaps.length;
	const noun = capsNoun(count);

	const hidden = reduceMotion
		? { opacity: 0 }
		: { opacity: 0, y: 8, scale: 0.98 };
	const secondaryMotion = {
		initial: reduceMotion ? { opacity: 0 } : { opacity: 0, y: 3 },
		animate: { opacity: 1, y: 0 },
		exit: reduceMotion ? { opacity: 0 } : { opacity: 0, y: -3 },
		transition: { duration: 0.15, ease: EASE_OUT },
	};

	const handleConfirmDelete = () => {
		deleteSelectedCaps?.();
		setConfirmOpen(false);
	};

	const clearSelection = () => {
		const last = selectedCaps[selectedCaps.length - 1];
		setSelectedCaps([]);
		// The bar unmounts with the selection; keep focus in the grid.
		if (last) focusCapCheckbox(last);
	};

	return (
		<AnimatePresence>
			{count > 0 && (
				<>
					<motion.div
						data-selection-bar=""
						className="flex flex-wrap fixed inset-x-3 bottom-[calc(80px+env(safe-area-inset-bottom))] z-50 gap-x-3 gap-y-2 justify-between items-center p-2 mx-auto max-w-2xl rounded-2xl shadow-app-pop md:inset-x-0 md:bottom-10 md:max-lg:max-w-[min(42rem,calc(100vw-200px))] bg-app-raised"
						initial={hidden}
						animate={dragging ? hidden : { opacity: 1, y: 0, scale: 1 }}
						aria-hidden={dragging || undefined}
						style={{ pointerEvents: dragging ? "none" : undefined }}
						exit={hidden}
						transition={
							reduceMotion
								? { duration: 0.15 }
								: { duration: 0.2, ease: EASE_OUT }
						}
					>
						<div className="flex gap-1.5 items-center min-w-0">
							<Tooltip content="Clear selection" kbd={["Esc"]}>
								<button
									type="button"
									aria-label="Clear selection"
									onClick={clearSelection}
									className="flex justify-center items-center rounded-lg transition-colors duration-150 size-8 shrink-0 ease-snap text-fg-2 hover:bg-app-hover hover:text-fg-1 focus-ring [@media(pointer:coarse)]:size-10"
								>
									<Icon icon={X} size={16} />
								</button>
							</Tooltip>
							<div className="flex flex-col gap-0.5 min-w-0">
								<output
									aria-live="polite"
									className="flex gap-1 items-baseline font-medium whitespace-nowrap text-ui text-fg-1"
								>
									<NumberFlow
										value={count}
										locales="en-US"
										className="tabular-nums"
									/>
									<span className="leading-[18px]">{noun} selected</span>
								</output>
								<AnimatePresence initial={false} mode="popLayout">
									{selection?.canSelectAllMatching &&
									!selection.isAllMatching ? (
										<motion.button
											key="select-all"
											type="button"
											{...secondaryMotion}
											onClick={() => void selection.selectAllMatching()}
											disabled={selection.isSelectingAll}
											className="self-start font-medium rounded-sm text-caption text-app-accent-text hover:underline underline-offset-2 focus-ring disabled:opacity-60"
										>
											{selection.isSelectingAll
												? "Selecting..."
												: (selection.totalCount ?? 0) > selection.selectAllLimit
													? `Select the first ${selection.selectAllLimit.toLocaleString("en-US")}`
													: `Select all ${selection.totalCount?.toLocaleString("en-US")}`}
										</motion.button>
									) : selection?.isAllMatching ? (
										<motion.p
											key="all-selected"
											{...secondaryMotion}
											className="text-caption text-fg-2"
										>
											{selection.matchingTruncated
												? `The first ${selection.selectAllLimit.toLocaleString("en-US")} are selected`
												: "Every Cap here is selected"}
										</motion.p>
									) : (
										moveLocation &&
										moveRootLabel && (
											<motion.p
												key="drag-tip"
												{...secondaryMotion}
												className="hidden truncate sm:block text-caption text-fg-2"
											>
												{count === 1
													? "Drag it onto a folder, or use Move"
													: "Drag them onto a folder, or use Move"}
											</motion.p>
										)
									)}
								</AnimatePresence>
							</div>
						</div>
						<div className="flex gap-1.5 ml-auto shrink-0">
							{moveLocation && moveRootLabel && (
								<AppButton
									variant="secondary"
									onClick={() => setMoveOpen(true)}
									className={BAR_BUTTON}
								>
									<Icon icon={FolderInput} size={14} />
									Move
								</AppButton>
							)}
							{archive && (
								<AppButton
									variant={
										archive.mode === "unarchive" ? "primary" : "secondary"
									}
									onClick={archive.onArchive}
									disabled={archive.isPending}
									aria-label={
										archive.mode === "archive" ? "Archive" : "Unarchive"
									}
									className={BAR_BUTTON}
								>
									<Icon
										icon={archive.mode === "archive" ? Archive : ArchiveRestore}
										size={14}
									/>
									<span className="hidden sm:inline">
										{archive.mode === "archive" ? "Archive" : "Unarchive"}
									</span>
								</AppButton>
							)}
							{deleteSelectedCaps && (
								<>
									<AppButton
										variant="secondary"
										onClick={() => setConfirmOpen(true)}
										disabled={isDeleting}
										aria-label={`Delete ${count} ${noun}`}
										className={BAR_BUTTON}
									>
										<Icon
											icon={Trash2}
											size={14}
											className="text-app-danger-text"
										/>
										<span className="hidden sm:inline">Delete</span>
									</AppButton>
									<DeleteCapsDialog
										open={confirmOpen}
										count={count}
										loading={isDeleting}
										onConfirm={handleConfirmDelete}
										onCancel={() => setConfirmOpen(false)}
									/>
								</>
							)}
						</div>
					</motion.div>
					{moveLocation && moveRootLabel && (
						<MoveItemsDialog
							open={moveOpen}
							onOpenChange={setMoveOpen}
							location={moveLocation}
							rootLabel={moveRootLabel}
							item={{
								type: "videos",
								videoIds: selectedCaps,
								currentFolderId,
							}}
							onMoved={() => setSelectedCaps([])}
						/>
					)}
				</>
			)}
		</AnimatePresence>
	);
};
