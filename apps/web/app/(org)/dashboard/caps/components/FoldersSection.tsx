"use client";

import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuRadioGroup,
	DropdownMenuTrigger,
} from "@cap/ui";
import clsx from "clsx";
import {
	ArrowDownAZ,
	ArrowDownWideNarrow,
	ArrowDownZA,
	ArrowUpNarrowWide,
	Check,
	ChevronDown,
	FolderPlus,
	LayoutGrid,
	List,
	type LucideIcon,
} from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import {
	DEFAULT_FOLDER_SORT,
	FOLDER_SORT_OPTIONS,
	type FolderSort,
	isFolderSort,
	sortFolders,
} from "@/lib/folder-sort";
import FolderCard, { type FolderDataType, type FolderLayout } from "./Folder";

const SORT_STORAGE_KEY = "cap-dashboard-folder-sort";
const LAYOUT_STORAGE_KEY = "cap-dashboard-folder-layout";
const COLLAPSED_STORAGE_KEY = "cap-dashboard-folders-collapsed";

const SORT_ICONS: Record<FolderSort, LucideIcon> = {
	"name-asc": ArrowDownAZ,
	"name-desc": ArrowDownZA,
	newest: ArrowDownWideNarrow,
	oldest: ArrowUpNarrowWide,
};

const PHONE_QUERY = "(max-width: 639px)";

// Phones show folders as one swipeable row of cards so the first Caps stay in
// the first screen; the list layout has no room there.
const useIsPhone = () => {
	const [isPhone, setIsPhone] = useState(false);
	useEffect(() => {
		const query = window.matchMedia(PHONE_QUERY);
		const update = () => setIsPhone(query.matches);
		update();
		query.addEventListener("change", update);
		return () => query.removeEventListener("change", update);
	}, []);
	return isPhone;
};

const isFolderLayout = (value: unknown): value is FolderLayout =>
	value === "grid" || value === "list";

const isBooleanString = (value: unknown): value is "true" | "false" =>
	value === "true" || value === "false";

const readStored = <T,>(key: string, guard: (v: unknown) => v is T) => {
	try {
		const raw = window.localStorage.getItem(key);
		return guard(raw) ? raw : null;
	} catch {
		return null;
	}
};

const writeStored = (key: string, value: string) => {
	try {
		window.localStorage.setItem(key, value);
	} catch {
		// Storage may be unavailable (private mode, quota); the choice still
		// applies for this page view.
	}
};

// Preferences are remembered per location ("personal", or one space), so a
// numbered-folder scheme in My Caps doesn't force its sort onto every space.
// Subfolder pages share their container's setting.
const useFolderViewPreferences = (scope: string) => {
	const sortKey = `${SORT_STORAGE_KEY}:${scope}`;
	const layoutKey = `${LAYOUT_STORAGE_KEY}:${scope}`;
	const collapsedKey = `${COLLAPSED_STORAGE_KEY}:${scope}`;
	const [sort, setSort] = useState<FolderSort>(DEFAULT_FOLDER_SORT);
	const [layout, setLayout] = useState<FolderLayout>("grid");
	const [collapsed, setCollapsed] = useState(false);

	useEffect(() => {
		setSort(readStored(sortKey, isFolderSort) ?? DEFAULT_FOLDER_SORT);
		setLayout(readStored(layoutKey, isFolderLayout) ?? "grid");
		setCollapsed(readStored(collapsedKey, isBooleanString) === "true");
	}, [sortKey, layoutKey, collapsedKey]);

	return {
		sort,
		layout,
		collapsed,
		toggleCollapsed: () => {
			setCollapsed((current) => {
				writeStored(collapsedKey, String(!current));
				return !current;
			});
		},
		updateSort: (next: FolderSort) => {
			setSort(next);
			writeStored(sortKey, next);
		},
		updateLayout: (next: FolderLayout) => {
			setLayout(next);
			writeStored(layoutKey, next);
		},
	};
};

type FolderItem = Omit<FolderDataType, "layout" | "canMove" | "moveRootLabel">;

interface FoldersSectionProps {
	title: string;
	/** Preference scope: "personal" for My Caps and its subfolders, or a space id. */
	scope: string;
	folders: FolderItem[];
	canMove?: boolean;
	moveRootLabel?: string;
	/** @deprecated Sibling sections share one heading size; ignored. */
	headingSize?: "lg" | "md";
	onNewFolder?: () => void;
}

const LAYOUT_OPTIONS = [
	{ value: "grid", icon: LayoutGrid, label: "Grid" },
	{ value: "list", icon: List, label: "List" },
] as const;

export const FoldersSection = ({
	title,
	scope,
	folders,
	canMove,
	moveRootLabel,
	onNewFolder,
}: FoldersSectionProps) => {
	const { sort, layout, collapsed, toggleCollapsed, updateSort, updateLayout } =
		useFolderViewPreferences(scope);
	const isPhone = useIsPhone();
	const listId = useId();

	const sorted = useMemo(() => sortFolders(folders, sort), [folders, sort]);
	const activeSort =
		FOLDER_SORT_OPTIONS.find((option) => option.value === sort) ??
		FOLDER_SORT_OPTIONS[0];

	if (folders.length === 0) return null;

	const shownLayout: FolderLayout = isPhone ? "grid" : layout;

	return (
		<section className={collapsed ? "mb-6" : "mb-8 sm:mb-10"}>
			<div
				className={clsx(
					"flex flex-wrap gap-3 justify-between items-center w-full",
					!collapsed && "mb-3",
				)}
			>
				<h2 className="min-w-0 text-title-sm">
					<button
						type="button"
						onClick={toggleCollapsed}
						aria-expanded={!collapsed}
						aria-controls={listId}
						className="flex gap-2 items-center pr-2 pl-1.5 -ml-1.5 h-8 min-w-0 text-left rounded-lg transition-colors duration-150 ease-snap group hover:bg-app-hover focus-ring [@media(pointer:coarse)]:h-10"
					>
						<span className="font-semibold truncate text-fg-1">{title}</span>
						<span className="font-normal tabular-nums text-body text-fg-2">
							{folders.length}
						</span>
						<Icon
							icon={ChevronDown}
							size={14}
							className={clsx(
								"transition-[transform,color] duration-150 ease-snap text-fg-3 group-hover:text-fg-2 motion-reduce:transition-none",
								collapsed && "-rotate-90",
							)}
						/>
					</button>
				</h2>
				{!collapsed && (
					<div className="flex gap-2 items-center">
						{onNewFolder && (
							<AppButton
								variant="ghost"
								square
								onClick={onNewFolder}
								aria-label="New folder"
								className="max-sm:size-10 sm:w-auto sm:px-3"
							>
								<Icon icon={FolderPlus} size={16} className="text-fg-3" />
								<span className="max-sm:hidden">New folder</span>
							</AppButton>
						)}
						<DropdownMenu>
							<DropdownMenuTrigger asChild>
								<AppButton
									variant="secondary"
									aria-label={`Sort folders: ${activeSort?.label}`}
									className="[@media(pointer:coarse)]:h-10"
								>
									<Icon
										icon={SORT_ICONS[sort]}
										size={16}
										className="text-fg-3"
									/>
									<span>{activeSort?.label}</span>
									<Icon icon={ChevronDown} size={14} className="text-fg-3" />
								</AppButton>
							</DropdownMenuTrigger>
							<DropdownMenuContent align="end" className="min-w-44">
								<DropdownMenuRadioGroup value={sort}>
									{FOLDER_SORT_OPTIONS.map((option) => {
										const checked = option.value === sort;
										return (
											<DropdownMenuItem
												key={option.value}
												role="menuitemradio"
												aria-checked={checked}
												onClick={() => updateSort(option.value)}
												className={clsx(checked && "text-fg-1")}
											>
												<Icon
													icon={SORT_ICONS[option.value]}
													size={14}
													className="text-fg-3"
												/>
												<span className="flex-1">{option.label}</span>
												{checked && (
													<Icon icon={Check} size={14} className="text-fg-1" />
												)}
											</DropdownMenuItem>
										);
									})}
								</DropdownMenuRadioGroup>
							</DropdownMenuContent>
						</DropdownMenu>
						<fieldset className="flex gap-0.5 p-0.5 rounded-lg max-sm:hidden bg-gray-a3">
							<legend className="sr-only">Folder layout</legend>
							{LAYOUT_OPTIONS.map((option) => {
								const selected = layout === option.value;
								return (
									<button
										key={option.value}
										type="button"
										aria-label={`${option.label} layout`}
										aria-pressed={selected}
										onClick={() => updateLayout(option.value)}
										className={clsx(
											"flex justify-center items-center w-8 h-7 rounded-md transition-colors duration-150 ease-snap focus-ring",
											selected
												? "bg-app-surface text-fg-1 shadow-app-xs dark:bg-gray-a5"
												: "text-fg-2 hover:text-fg-1",
										)}
									>
										<Icon icon={option.icon} size={16} />
									</button>
								);
							})}
						</fieldset>
					</div>
				)}
			</div>
			{!collapsed && (
				// biome-ignore lint/a11y/useSemanticElements: Safari VoiceOver drops list semantics from unstyled lists.
				<ul
					id={listId}
					// biome-ignore lint/a11y/noRedundantRoles: Safari VoiceOver drops list semantics from unstyled lists.
					role="list"
					aria-label={title}
					className={
						shownLayout === "list"
							? "flex overflow-hidden flex-col rounded-xl border divide-y border-app-line bg-app-surface divide-app-line"
							: "flex overflow-x-auto gap-3 px-5 py-1 -mx-5 -my-1 snap-x snap-mandatory scroll-px-5 [scrollbar-width:none] sm:grid sm:grid-cols-[repeat(auto-fill,minmax(220px,1fr))] sm:overflow-visible sm:p-0 sm:m-0 sm:snap-none"
					}
				>
					{sorted.map((folder) => (
						<li
							key={folder.id}
							className={clsx(
								"min-w-0",
								shownLayout === "grid" &&
									(sorted.length > 1
										? "shrink-0 snap-start max-sm:w-[min(15rem,72%)]"
										: "shrink-0 snap-start max-sm:w-full"),
							)}
						>
							<FolderCard
								{...folder}
								layout={shownLayout}
								canMove={canMove}
								moveRootLabel={moveRootLabel}
							/>
						</li>
					))}
				</ul>
			)}
		</section>
	);
};

export default FoldersSection;
