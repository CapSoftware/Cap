"use client";

import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
	LoadingSpinner,
} from "@cap/ui";
import type {
	Folder as FolderDomain,
	Organisation,
	Video,
} from "@cap/web-domain";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { Option } from "effect";
import { Folder, FolderPlus, FolderRoot, Search } from "lucide-react";
import { useRouter } from "next/navigation";
import {
	type FormEvent,
	type KeyboardEvent,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import {
	getMoveFolderDestinations,
	getOwnedVideoMoveDestinations,
	moveFolder,
	moveVideos,
	placeOwnedVideos,
} from "@/actions/folders/move-items";
import {
	CheckDoodle,
	EyeDoodle,
	FOLDER_TINTS,
	FolderDoodle,
	libraryDoodleHost,
	MoveDoodle,
	PersonDoodle,
	SpaceDoodle,
	TeamDoodle,
} from "@/app/(org)/dashboard/_components/library-doodles";
import { useDashboardContext } from "@/app/(org)/dashboard/DashboardContext";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { Icon } from "@/components/app-ui/icon";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import {
	buildMoveFolderDestinationRows,
	MAX_MOVE_ITEMS,
	type MoveDestinationGroup,
	type MoveLocation,
	moveLocationFolderSpaceId,
	moveLocationKey,
} from "@/lib/move-items";
import { chunkIds } from "@/lib/video-archive";

type MoveItem =
	| {
			type: "videos";
			videoIds: Video.VideoId[];
			currentFolderId: FolderDomain.FolderId | null;
	  }
	| {
			type: "folder";
			folderId: FolderDomain.FolderId;
			currentParentId: FolderDomain.FolderId | null;
	  };

interface MoveItemsDialogProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	location: MoveLocation;
	rootLabel: string;
	organizationId?: Organisation.OrganisationId;
	item: MoveItem;
	onMoved?: () => void;
}

const SEARCH_THRESHOLD = 6;
const LOCATION_SEARCH_THRESHOLD = 6;

// Radio rows: arrow keys move between options and pick them, as native
// radios do; only the checked row (or the first) sits in the tab order.
function moveRadioFocus(event: KeyboardEvent<HTMLElement>) {
	const step =
		event.key === "ArrowDown" || event.key === "ArrowRight"
			? 1
			: event.key === "ArrowUp" || event.key === "ArrowLeft"
				? -1
				: 0;
	if (step === 0) return;
	const radios = Array.from(
		event.currentTarget.querySelectorAll<HTMLButtonElement>(
			'[role="radio"]:not(:disabled)',
		),
	);
	if (radios.length === 0) return;
	event.preventDefault();
	const index = radios.indexOf(document.activeElement as HTMLButtonElement);
	const next =
		radios[(index + step + radios.length) % radios.length] ?? radios[0];
	next?.focus();
	next?.click();
}

const RADIO_ROW =
	"outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)]";

const LOCATIONS = {
	personal: { Doodle: PersonDoodle, hint: "Only you" },
	organization: { Doodle: TeamDoodle, hint: "Everyone on the team" },
	space: { Doodle: SpaceDoodle, hint: "Space members" },
} as const;

export function MoveItemsDialog({
	open,
	onOpenChange,
	location,
	rootLabel,
	organizationId,
	item,
	onMoved,
}: MoveItemsDialogProps) {
	const router = useRouter();
	const user = useCurrentUser();
	const { activeOrganization } = useDashboardContext();
	const queryClient = useQueryClient();
	const rpc = useRpcClient();
	const currentDestinationId =
		item.type === "videos" ? item.currentFolderId : item.currentParentId;
	const [selectedFolderId, setSelectedFolderId] =
		useState<FolderDomain.FolderId | null>(currentDestinationId);
	const sourceLocationKey = moveLocationKey(location);
	const [selectedLocationKey, setSelectedLocationKey] =
		useState(sourceLocationKey);
	const ownedVideos = item.type === "videos" && location.type === "personal";
	const [search, setSearch] = useState("");
	const [locationSearch, setLocationSearch] = useState("");
	const contentRef = useRef<HTMLDivElement>(null);
	const whereLabelId = useId();
	const [newFolderName, setNewFolderName] = useState<string | null>(null);
	const browsedOrganizationId =
		organizationId ?? activeOrganization?.organization.id;

	useEffect(() => {
		if (!open) return;
		setSelectedFolderId(currentDestinationId);
		setSelectedLocationKey(sourceLocationKey);
		setSearch("");
		setLocationSearch("");
		setNewFolderName(null);
	}, [currentDestinationId, open, sourceLocationKey]);

	const destinations = useQuery({
		queryKey: [
			"move-folder-destinations",
			sourceLocationKey,
			user?.id,
			organizationId ?? activeOrganization?.organization.id,
			ownedVideos,
		],
		queryFn: async (): Promise<MoveDestinationGroup[]> =>
			ownedVideos
				? getOwnedVideoMoveDestinations(organizationId)
				: [
						{
							location,
							name: rootLabel,
							folders: await getMoveFolderDestinations(location),
							canCreateFolder: true,
						},
					],
		enabled: open,
		// Folders are created, renamed and deleted elsewhere on the page
		// without touching this cache, so every open fetches them again.
		staleTime: 0,
	});

	const selectedGroup = destinations.data?.find(
		(group) => moveLocationKey(group.location) === selectedLocationKey,
	);
	const sameLocation = selectedLocationKey === sourceLocationKey;
	const manyLocations =
		(destinations.data?.length ?? 0) > LOCATION_SEARCH_THRESHOLD;
	const normalizedLocationSearch = locationSearch.trim().toLocaleLowerCase();
	const visibleGroups =
		destinations.data?.filter(
			(group) =>
				!normalizedLocationSearch ||
				group.name.toLocaleLowerCase().includes(normalizedLocationSearch),
		) ?? [];
	const rows = useMemo(
		() =>
			buildMoveFolderDestinationRows(
				selectedGroup?.folders ?? [],
				item.type === "folder" ? item.folderId : undefined,
			),
		[selectedGroup, item],
	);
	const normalizedSearch = search.trim().toLocaleLowerCase();
	const filteredRows = useMemo(
		() =>
			normalizedSearch
				? rows.filter((row) =>
						row.path.toLocaleLowerCase().includes(normalizedSearch),
					)
				: rows,
		[normalizedSearch, rows],
	);

	const moveMutation = useMutation({
		mutationFn: async () => {
			if (item.type === "videos") {
				if (!selectedGroup) throw new Error("Select a destination");
				// "Select all" can hold more Caps than one request accepts. If a
				// later batch fails, the earlier ones already moved, so say so and
				// refresh instead of reporting a plain failure.
				let moved = 0;
				for (const videoIds of chunkIds(item.videoIds, MAX_MOVE_ITEMS)) {
					const placement = {
						videoIds,
						folderId: selectedFolderId,
						location: selectedGroup.location,
					};
					try {
						await (ownedVideos
							? placeOwnedVideos({ ...placement, organizationId })
							: moveVideos(placement));
					} catch (error) {
						if (moved === 0) throw error;
						router.refresh();
						throw new Error(
							`Moved ${moved.toLocaleString("en-US")} of ${item.videoIds.length.toLocaleString("en-US")} Caps. Try again to move the rest.`,
						);
					}
					moved += videoIds.length;
				}
				return;
			}

			await moveFolder({
				folderId: item.folderId,
				parentId: selectedFolderId,
				location,
			});
		},
		onSuccess: () => {
			const count = item.type === "videos" ? item.videoIds.length : 1;
			toast.success(
				item.type === "folder"
					? "Folder moved"
					: `${count} Cap${count === 1 ? "" : "s"} ${sameLocation ? "moved" : `added to ${selectedGroup?.name}`}`,
			);
			onMoved?.();
			if (item.type === "folder") {
				queryClient.invalidateQueries({
					queryKey: ["move-folder-destinations", moveLocationKey(location)],
				});
			}
			onOpenChange(false);
			router.refresh();
		},
		onError: (error) => {
			toast.error(error instanceof Error ? error.message : "Move failed");
		},
	});

	const selectedRow = rows.find((row) => row.id === selectedFolderId);
	const newFolderParent =
		selectedRow && !selectedRow.disabled ? selectedRow : null;
	const canCreateFolder =
		Boolean(selectedGroup?.canCreateFolder) && Boolean(browsedOrganizationId);

	const createFolder = useEffectMutation({
		mutationFn: (variables: {
			name: string;
			group: MoveDestinationGroup;
			parentId: FolderDomain.FolderId | null;
			organizationId: Organisation.OrganisationId;
		}) =>
			rpc.FolderCreate({
				name: variables.name,
				color: "normal",
				public: false,
				spaceId: Option.fromNullable(
					moveLocationFolderSpaceId(
						variables.group.location,
						variables.organizationId,
					),
				),
				parentId: Option.fromNullable(variables.parentId),
			}),
		onSuccess: async (_result, variables) => {
			const known = new Set(variables.group.folders.map((folder) => folder.id));
			const groupKey = moveLocationKey(variables.group.location);
			const refreshed = await destinations.refetch();
			const created = refreshed.data
				?.find((group) => moveLocationKey(group.location) === groupKey)
				?.folders.find(
					(folder) =>
						!known.has(folder.id) &&
						folder.name === variables.name &&
						folder.parentId === variables.parentId,
				);
			if (created) setSelectedFolderId(created.id);
			setNewFolderName(null);
			setSearch("");
			router.refresh();
		},
		onError: () => {
			toast.error("Failed to create folder");
		},
	});

	const submitNewFolder = (event: FormEvent<HTMLFormElement>) => {
		event.preventDefault();
		event.stopPropagation();
		const name = newFolderName?.trim();
		if (
			!name ||
			!selectedGroup ||
			!browsedOrganizationId ||
			createFolder.isPending
		)
			return;
		createFolder.mutate({
			name,
			group: selectedGroup,
			parentId: newFolderParent?.id ?? null,
			organizationId: browsedOrganizationId,
		});
	};

	const itemCount = item.type === "videos" ? item.videoIds.length : 1;
	const plural = itemCount !== 1;
	const title =
		item.type === "folder"
			? "Move folder"
			: `Move ${itemCount} Cap${plural ? "s" : ""}`;
	const destinationChanged =
		!sameLocation || selectedFolderId !== currentDestinationId;
	const sharing = !sameLocation && selectedGroup?.location.type !== "personal";
	const busy = moveMutation.isPending || createFolder.isPending;
	const rootSelectable = !sameLocation || currentDestinationId !== null;
	const rootSelected = selectedFolderId === null && rootSelectable;
	// The one folder radio in the tab order: the checked row, or else the
	// first row that can be picked.
	const folderTabStop: FolderDomain.FolderId | "root" | undefined = rootSelected
		? "root"
		: (filteredRows.find(
				(row) =>
					row.id === selectedFolderId &&
					!(sameLocation && row.id === currentDestinationId),
			)?.id ??
			(!normalizedSearch && rootSelectable
				? "root"
				: filteredRows.find(
						(row) =>
							!row.disabled &&
							!(sameLocation && row.id === currentDestinationId),
					)?.id));

	return (
		<Dialog
			open={open}
			onOpenChange={(nextOpen) => {
				if (!busy) onOpenChange(nextOpen);
			}}
		>
			<DialogContent
				ref={contentRef}
				onOpenAutoFocus={(event) => {
					// The first field is a search box; focusing it would open the
					// on-screen keyboard on phones every time the dialog opens.
					event.preventDefault();
					contentRef.current?.focus();
				}}
				className="flex flex-col p-0 w-[calc(100%-20px)] max-w-lg max-h-[min(640px,calc(100dvh-40px))] rounded-xl border outline-none bg-gray-2 border-gray-4"
			>
				<DialogHeader
					className={clsx(libraryDoodleHost, "shrink-0")}
					icon={<MoveDoodle size={24} />}
					description={
						ownedVideos
							? "Pick a folder, or add it to a space your team can see."
							: `Pick a folder in ${rootLabel}.`
					}
				>
					<DialogTitle className="text-lg leading-7 text-gray-12">
						{title}
					</DialogTitle>
				</DialogHeader>

				<div className="flex overflow-y-auto flex-col flex-1 gap-3 p-5 min-h-0 custom-scroll">
					{ownedVideos && destinations.data && (
						<div className="flex flex-col min-w-0 shrink-0">
							<p
								id={whereLabelId}
								className="mb-2 font-medium text-ui text-fg-1"
							>
								Where to
							</p>
							{manyLocations && (
								<div className="relative mb-2">
									<Icon
										icon={Search}
										size={16}
										className="absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none text-fg-3"
									/>
									<Input
										value={locationSearch}
										onChange={(event) => setLocationSearch(event.target.value)}
										placeholder={`Search ${destinations.data.length} places`}
										aria-label="Search places"
										className="pl-9"
									/>
								</div>
							)}
							<div
								role="radiogroup"
								aria-labelledby={whereLabelId}
								onKeyDown={moveRadioFocus}
								className={clsx(
									"flex overflow-y-auto flex-col gap-0.5 custom-scroll",
									manyLocations && "max-h-[188px]",
								)}
							>
								{visibleGroups.length === 0 && (
									<p className="py-4 text-center text-ui text-fg-2">
										Nothing matches "{locationSearch.trim()}"
									</p>
								)}
								{visibleGroups.map((group, index) => {
									const key = moveLocationKey(group.location);
									const { Doodle, hint } = LOCATIONS[group.location.type];
									const active = key === selectedLocationKey;
									const tabStop =
										active ||
										(index === 0 &&
											!visibleGroups.some(
												(candidate) =>
													moveLocationKey(candidate.location) ===
													selectedLocationKey,
											));
									return (
										// biome-ignore lint/a11y/useSemanticElements: tiles in an ARIA radiogroup with roving focus.
										<button
											type="button"
											role="radio"
											key={key}
											title={group.name}
											aria-checked={active}
											tabIndex={tabStop ? 0 : -1}
											disabled={busy}
											onClick={() => {
												if (active) return;
												setSelectedLocationKey(key);
												setSelectedFolderId(
													key === sourceLocationKey
														? currentDestinationId
														: null,
												);
												setSearch("");
												setNewFolderName(null);
											}}
											className={clsx(
												libraryDoodleHost,
												RADIO_ROW,
												"flex gap-3 items-center px-3 h-9 text-left rounded-lg transition-colors duration-150 ease-snap shrink-0",
												active ? "bg-app-sunken" : "hover:bg-app-hover",
											)}
										>
											<Doodle size={20} />
											<span className="flex-1 min-w-0 truncate text-ui text-fg-1">
												{group.name}
											</span>
											<span className="truncate text-caption text-fg-2 max-w-[45%] shrink-0">
												{hint}
											</span>
											<span className="flex justify-center items-center size-4 shrink-0">
												{active && <CheckDoodle size={16} />}
											</span>
										</button>
									);
								})}
							</div>
						</div>
					)}
					{sharing && (
						<div
							className={clsx(
								libraryDoodleHost,
								"flex gap-3 items-center p-3 rounded-xl border shrink-0 border-app-line bg-app-surface",
							)}
						>
							<EyeDoodle size={22} />
							<p className="text-ui text-fg-2 text-pretty">
								People in {selectedGroup?.name} will be able to watch{" "}
								{plural ? "them" : "it"}.{" "}
								{plural ? "They also stay" : "It also stays"} in My Caps, and
								existing sharing is kept.
							</p>
						</div>
					)}

					<div className="flex overflow-hidden flex-col flex-1 min-h-52 rounded-lg border transition-colors duration-150 shrink-0 bg-app-surface border-app-line-strong [&:has(input:focus)]:border-app-accent sm:shrink">
						{rows.length > SEARCH_THRESHOLD && (
							<div className="relative border-b shrink-0 border-app-line">
								<Icon
									icon={Search}
									size={16}
									className="absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none text-fg-3"
								/>
								<Input
									value={search}
									onChange={(event) => setSearch(event.target.value)}
									placeholder="Search folders"
									aria-label="Search folders"
									className="pl-9 bg-transparent rounded-none border-0 ring-0 hover:bg-transparent focus:bg-transparent focus:ring-0 focus:ring-offset-0 focus:border-0 focus:outline-none"
								/>
							</div>
						)}
						<div className="overflow-y-auto flex-1 custom-scroll">
							{destinations.isLoading ? (
								<div className="flex justify-center items-center h-56">
									<LoadingSpinner size={28} />
								</div>
							) : destinations.isError ? (
								<div className="flex flex-col gap-3 justify-center items-center px-6 h-56 text-center">
									<p className="text-ui text-fg-2">Unable to load folders.</p>
									<Button
										variant="gray"
										size="sm"
										onClick={() => destinations.refetch()}
									>
										Retry
									</Button>
								</div>
							) : (
								<div className="py-1">
									<div
										role="radiogroup"
										aria-label="Folder"
										onKeyDown={moveRadioFocus}
									>
										{!normalizedSearch && (
											// biome-ignore lint/a11y/useSemanticElements: rows in an ARIA radiogroup with roving focus.
											<button
												type="button"
												role="radio"
												aria-checked={rootSelected}
												aria-current={rootSelectable ? undefined : "true"}
												tabIndex={folderTabStop === "root" ? 0 : -1}
												disabled={busy || !rootSelectable}
												title={selectedGroup?.name ?? rootLabel}
												onClick={() => setSelectedFolderId(null)}
												className={clsx(
													RADIO_ROW,
													"flex gap-3 items-center px-3 w-full h-10 text-left transition-colors duration-150 ease-snap",
													rootSelected
														? "bg-app-accent-soft"
														: rootSelectable
															? "hover:bg-app-hover"
															: "cursor-default",
												)}
											>
												<Icon
													icon={FolderRoot}
													size={16}
													className="shrink-0 text-fg-3"
												/>
												<span
													className={clsx(
														"flex-1 min-w-0 truncate text-ui",
														rootSelectable ? "text-fg-1" : "text-fg-2",
													)}
												>
													{selectedGroup?.name ?? rootLabel}
												</span>
												{rootSelected ? (
													<CheckDoodle key="root" />
												) : rootSelectable ? (
													<span className="shrink-0 text-caption text-fg-2">
														No folder
													</span>
												) : (
													<CurrentBadge />
												)}
											</button>
										)}

										{filteredRows.map((row) => {
											const isCurrent =
												sameLocation && row.id === currentDestinationId;
											const isDisabled = busy || row.disabled || isCurrent;
											const isSelected =
												row.id === selectedFolderId && !isCurrent;

											return (
												// biome-ignore lint/a11y/useSemanticElements: rows in an ARIA radiogroup with roving focus.
												<button
													type="button"
													role="radio"
													aria-checked={isSelected}
													aria-current={isCurrent ? "true" : undefined}
													tabIndex={folderTabStop === row.id ? 0 : -1}
													key={row.id}
													title={row.path}
													disabled={isDisabled}
													onClick={() => setSelectedFolderId(row.id)}
													className={clsx(
														RADIO_ROW,
														"flex gap-3 items-center pr-3 w-full h-10 text-left transition-colors duration-150 ease-snap",
														isSelected
															? "bg-app-accent-soft"
															: isCurrent
																? "cursor-default"
																: isDisabled
																	? "cursor-not-allowed opacity-50"
																	: "hover:bg-app-hover",
													)}
													style={{
														paddingLeft: `${12 + Math.min(row.depth, 8) * 16}px`,
													}}
												>
													<Icon
														icon={Folder}
														size={16}
														className="shrink-0 text-fg-3"
														fill={FOLDER_TINTS[row.color ?? "normal"]}
													/>
													<span className="flex-1 min-w-0">
														<span
															className={clsx(
																"block truncate text-ui",
																isCurrent ? "text-fg-2" : "text-fg-1",
															)}
														>
															{row.name}
														</span>
														{normalizedSearch && row.path !== row.name && (
															<span className="block truncate text-caption text-fg-2">
																{row.path}
															</span>
														)}
													</span>
													{isSelected ? (
														<CheckDoodle key={row.id} />
													) : (
														isCurrent && <CurrentBadge />
													)}
												</button>
											);
										})}
									</div>

									{rows.length === 0 && !normalizedSearch && (
										<div
											className={clsx(
												libraryDoodleHost,
												"flex flex-col gap-2 items-center px-6 pt-6 pb-3 text-center",
											)}
										>
											<FolderDoodle size={40} />
											<p className="text-ui text-fg-2">
												No folders in {selectedGroup?.name ?? rootLabel} yet.
											</p>
										</div>
									)}

									{filteredRows.length === 0 && normalizedSearch && (
										<div className="flex justify-center items-center px-5 h-24 text-ui text-fg-2">
											No folders found
										</div>
									)}

									{canCreateFolder &&
										!normalizedSearch &&
										(newFolderName === null ? (
											<button
												type="button"
												disabled={busy}
												onClick={() => setNewFolderName("")}
												className="flex gap-3 items-center px-3 w-full h-10 text-left transition-colors duration-150 ease-snap outline-none text-ui text-fg-2 hover:bg-app-hover hover:text-fg-1 focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)]"
											>
												<Icon
													icon={FolderPlus}
													size={16}
													className="shrink-0 text-fg-3"
												/>
												New folder
											</button>
										) : (
											<form
												onSubmit={submitNewFolder}
												className="flex gap-2 items-center px-3 py-1.5"
											>
												<Icon
													icon={FolderPlus}
													size={16}
													className="shrink-0 text-fg-3"
												/>
												<Input
													autoFocus
													value={newFolderName}
													disabled={createFolder.isPending}
													maxLength={255}
													onChange={(event) =>
														setNewFolderName(event.target.value)
													}
													onKeyDown={(event) => {
														if (event.key !== "Escape") return;
														event.preventDefault();
														event.stopPropagation();
														setNewFolderName(null);
													}}
													placeholder={
														newFolderParent
															? `New folder in ${newFolderParent.name}`
															: "Folder name"
													}
													aria-label="New folder name"
													className="flex-1 min-w-0 h-9"
												/>
												<Button
													type="submit"
													variant="dark"
													size="sm"
													spinner={createFolder.isPending}
													disabled={
														!newFolderName.trim() || createFolder.isPending
													}
												>
													Create
												</Button>
											</form>
										))}
								</div>
							)}
						</div>
					</div>
				</div>

				<DialogFooter className="shrink-0">
					<Button
						variant="gray"
						size="sm"
						disabled={busy}
						onClick={() => onOpenChange(false)}
					>
						Cancel
					</Button>
					<Button
						variant="dark"
						size="sm"
						spinner={moveMutation.isPending}
						title={sharing ? `Add to ${selectedGroup?.name}` : undefined}
						className="w-full min-w-0 sm:w-auto sm:max-w-[60%]"
						disabled={
							!destinationChanged ||
							!selectedGroup ||
							destinations.isLoading ||
							destinations.isError ||
							busy
						}
						onClick={() => moveMutation.mutate()}
					>
						<span className="truncate">
							{moveMutation.isPending
								? "Saving..."
								: sharing
									? `Add to ${selectedGroup?.name}`
									: "Move"}
						</span>
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}

function CurrentBadge() {
	return (
		<span className="px-2 py-0.5 font-medium rounded-full shrink-0 text-caption bg-app-sunken text-fg-2">
			Current
		</span>
	);
}
