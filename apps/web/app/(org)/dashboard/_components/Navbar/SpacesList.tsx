"use client";

import type { Space } from "@cap/web-domain";
import clsx from "clsx";
import { AnimatePresence, motion, useReducedMotion } from "framer-motion";
import { ChevronDown, ChevronUp, Lock, Plus } from "lucide-react";
import Link from "next/link";
import { useParams, usePathname, useRouter } from "next/navigation";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import { shareCap } from "@/actions/caps/share";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { Tooltip } from "@/components/Tooltip";
import {
	CAP_DRAG_TYPE,
	describeDraggedCaps,
	parseCapDrag,
} from "@/lib/move-items";
import { useDashboardContext } from "../../Contexts";
import type { Spaces } from "../../dashboard-data";
import { LayersIcon } from "../AnimatedIcons";
import type { LayersIconHandle } from "../AnimatedIcons/Layers";
import { sidebarRowFocus } from "./Items";
import { NavPendingMark } from "./NavPendingMark";
import SpaceDialog from "./SpaceDialog";

const SPACE_DROP_CONCURRENCY = 4;
const SPACE_LIMIT = 5;

const SpacesList = ({ toggleMobileNav }: { toggleMobileNav?: () => void }) => {
	const { spacesData, sidebarCollapsed } = useDashboardContext();
	const labelId = useId();
	const [showSpaceDialog, setShowSpaceDialog] = useState(false);
	const [showAllSpaces, setShowAllSpaces] = useState(false);
	const [activeDropTarget, setActiveDropTarget] = useState<string | null>(null);
	const router = useRouter();
	const params = useParams();
	const pathname = usePathname();
	const layersIconRef = useRef<LayersIconHandle>(null);
	const activeSpaceRef = useRef<HTMLLIElement>(null);
	const reduceMotion = useReducedMotion();
	const activeSpaceId =
		typeof params.spaceId === "string" ? params.spaceId : undefined;

	const { displayedSpaces, hiddenSpacesCount } = useMemo(() => {
		const spaces = spacesData ?? [];
		if (showAllSpaces) {
			return { displayedSpaces: spaces, hiddenSpacesCount: 0 };
		}
		const base = spaces.slice(0, SPACE_LIMIT);
		const active = spaces.find((space) => space.id === activeSpaceId);
		const displayed =
			active && !base.includes(active) ? [...base, active] : base;
		return {
			displayedSpaces: displayed,
			hiddenSpacesCount: spaces.length - displayed.length,
		};
	}, [spacesData, showAllSpaces, activeSpaceId]);

	useEffect(() => {
		if (!displayedSpaces.some((space) => space.id === activeSpaceId)) return;
		activeSpaceRef.current?.scrollIntoView({ block: "nearest" });
	}, [activeSpaceId, displayedSpaces]);

	if (!spacesData) return null;

	const handleDragOver = (e: React.DragEvent, spaceId: string) => {
		if (!e.dataTransfer.types.includes(CAP_DRAG_TYPE)) return;
		e.preventDefault();
		setActiveDropTarget(spaceId);
	};

	const handleDragLeave = () => {
		setActiveDropTarget(null);
	};

	const handleDrop = async (
		e: React.DragEvent,
		spaceId: Space.SpaceIdOrOrganisationId,
	) => {
		e.preventDefault();
		setActiveDropTarget(null);

		const payload = parseCapDrag(e.dataTransfer.getData(CAP_DRAG_TYPE));
		if (!payload) return;

		const spaceName = spacesData.find((s) => s.id === spaceId)?.name || "space";

		const toastId =
			payload.ids.length > 1
				? toast.loading(`Sharing ${payload.ids.length} Caps to ${spaceName}...`)
				: undefined;

		try {
			let shared = 0;
			let failure: string | undefined;
			let next = 0;
			const shareNext = async () => {
				while (next < payload.ids.length) {
					const capId = payload.ids[next++];
					if (!capId) continue;
					// A drop adds the space. It must not replace the spaces and
					// organizations the Cap is already shared with.
					const result = await shareCap({
						capId,
						spaceIds: [spaceId],
						keepExisting: true,
					}).catch(() => ({ success: false as const, error: undefined }));
					if (result.success) shared += 1;
					else failure ??= result.error;
				}
			};
			await Promise.all(
				Array.from(
					{ length: Math.min(SPACE_DROP_CONCURRENCY, payload.ids.length) },
					shareNext,
				),
			);

			if (shared === payload.ids.length) {
				toast.success(
					`Shared ${describeDraggedCaps(payload)} to ${spaceName}`,
					{ id: toastId },
				);
			} else if (shared > 0) {
				toast.warning(
					`Shared ${shared} of ${payload.ids.length} Caps to ${spaceName}`,
					{ id: toastId },
				);
			} else {
				toast.error(failure || "Failed to share cap", { id: toastId });
			}
			if (shared > 0) router.refresh();
		} catch (error) {
			console.error("Error sharing cap:", error);
			toast.error("Failed to share cap", { id: toastId });
		}
	};

	const activeSpaceParams = (spaceId: Space.SpaceIdOrOrganisationId) =>
		params.spaceId === spaceId;

	const browseActive = pathname.includes("/dashboard/spaces/browse");

	return (
		<div className="flex flex-col mt-5">
			<div
				className={clsx(
					"flex items-center mb-1 h-8",
					sidebarCollapsed ? "justify-center" : "justify-between",
				)}
			>
				<p
					id={labelId}
					className={clsx(
						"pl-2 font-medium truncate text-caption text-fg-3",
						sidebarCollapsed ? "sr-only" : "flex",
					)}
				>
					Spaces
				</p>
				<Tooltip position="right" content="Create space">
					<AppButton
						variant="ghost"
						square
						size="md"
						aria-label="Create space"
						className="hit"
						onClick={() => {
							setShowSpaceDialog(true);
						}}
					>
						<Icon icon={Plus} size={14} />
					</AppButton>
				</Tooltip>
			</div>

			<Tooltip
				content="Browse spaces"
				disable={sidebarCollapsed === false}
				position="right"
			>
				<Link
					passHref
					onClick={() => toggleMobileNav?.()}
					prefetch={true}
					onMouseEnter={() => layersIconRef.current?.startAnimation()}
					onMouseLeave={() => layersIconRef.current?.stopAnimation()}
					href="/dashboard/spaces/browse"
					aria-current={browseActive ? "page" : undefined}
					className={clsx(
						"flex relative isolate items-center mb-px rounded-lg transition-colors duration-150 ease-snap text-ui",
						sidebarRowFocus,
						sidebarCollapsed
							? "justify-center mx-auto size-8"
							: "gap-2.5 px-2 w-full h-8",
						browseActive
							? "font-medium dashboard-nav-active text-fg-1"
							: "text-fg-2 hover:text-fg-1 dashboard-nav-hover",
					)}
				>
					<span className="flex justify-center items-center size-5 shrink-0">
						<LayersIcon
							ref={layersIconRef}
							className={browseActive ? "text-fg-1" : "text-fg-3"}
							size={sidebarCollapsed ? 17 : 15}
						/>
					</span>
					<span className={sidebarCollapsed ? "sr-only" : "truncate"}>
						Browse spaces
					</span>
					<NavPendingMark spinner={!sidebarCollapsed} />
				</Link>
			</Tooltip>

			{/* biome-ignore lint/a11y/useSemanticElements: Safari VoiceOver drops list semantics from unstyled lists. */}
			<ul
				// biome-ignore lint/a11y/noRedundantRoles: Safari VoiceOver drops list semantics from unstyled lists.
				role="list"
				aria-labelledby={labelId}
				className={clsx("flex flex-col", sidebarCollapsed && "items-center")}
			>
				{displayedSpaces.map((space: Spaces) => {
					const isActive = activeSpaceParams(space.id);
					const isDropTarget = activeDropTarget === space.id;
					return (
						<Tooltip
							position="right"
							disable={!sidebarCollapsed}
							content={space.name}
							key={space.id}
						>
							<li
								ref={isActive ? activeSpaceRef : undefined}
								className={clsx(
									"relative mb-px rounded-lg",
									sidebarCollapsed ? "size-8" : "w-full",
								)}
								onDragOver={(e) => handleDragOver(e, space.id)}
								onDragLeave={handleDragLeave}
								onDrop={(e) => handleDrop(e, space.id)}
							>
								{isActive && (
									<motion.div
										layoutId="navlinks"
										className="absolute inset-0 rounded-lg pointer-events-none dashboard-nav-active"
										style={{ willChange: "transform" }}
										transition={{
											layout: {
												type: "tween",
												duration: reduceMotion ? 0 : 0.1,
											},
										}}
									/>
								)}
								<AnimatePresence>
									{isDropTarget && (
										<motion.div
											className="absolute inset-0 z-10 rounded-lg ring-1 pointer-events-none ring-app-accent bg-app-accent-soft"
											initial={{ opacity: reduceMotion ? 1 : 0 }}
											animate={{ opacity: 1 }}
											exit={{ opacity: reduceMotion ? 1 : 0 }}
											transition={{
												duration: reduceMotion ? 0 : 0.15,
												ease: [0.23, 1, 0.32, 1],
											}}
										/>
									)}
								</AnimatePresence>
								<Link
									href={`/dashboard/spaces/${space.id}`}
									onClick={() => toggleMobileNav?.()}
									aria-current={isActive ? "page" : undefined}
									className={clsx(
										"flex relative isolate z-10 items-center rounded-lg transition-colors duration-150 ease-snap text-ui",
										sidebarRowFocus,
										sidebarCollapsed
											? "justify-center mx-auto size-8"
											: "gap-2.5 px-2 w-full h-8",
										isActive || isDropTarget
											? "font-medium text-fg-1"
											: "text-fg-2 hover:text-fg-1 dashboard-nav-hover",
										isActive && "cursor-default",
									)}
								>
									<span
										className={clsx(
											"flex justify-center items-center shrink-0",
											sidebarCollapsed ? "size-6" : "size-5",
										)}
									>
										<SignedImageUrl
											image={space.iconUrl}
											name={space.name}
											letterClass={
												sidebarCollapsed ? "text-caption" : "text-micro"
											}
											className={clsx(
												"relative flex-shrink-0",
												sidebarCollapsed ? "size-6" : "size-[18px]",
											)}
										/>
									</span>
									<span
										className={
											sidebarCollapsed ? "sr-only" : "min-w-0 truncate"
										}
									>
										{space.name}
									</span>
									{space.hasPassword && (
										<>
											{!sidebarCollapsed && (
												<Icon
													icon={Lock}
													size={12}
													className="shrink-0 text-fg-3"
												/>
											)}
											<span className="sr-only">, password protected</span>
										</>
									)}
									<NavPendingMark spinner={!sidebarCollapsed} />
								</Link>
							</li>
						</Tooltip>
					);
				})}
			</ul>

			<SpaceToggleControl
				showAllSpaces={showAllSpaces}
				sidebarCollapsed={sidebarCollapsed}
				hiddenSpacesCount={hiddenSpacesCount}
				setShowAllSpaces={setShowAllSpaces}
				onNavigate={toggleMobileNav}
			/>

			<SpaceDialog
				open={showSpaceDialog}
				onClose={() => setShowSpaceDialog(false)}
				onSpaceUpdated={() => {
					router.refresh();
					setShowSpaceDialog(false);
				}}
			/>
		</div>
	);
};

const SpaceToggleControl = ({
	showAllSpaces,
	sidebarCollapsed,
	hiddenSpacesCount,
	setShowAllSpaces,
	onNavigate,
}: {
	showAllSpaces: boolean;
	sidebarCollapsed: boolean;
	hiddenSpacesCount: number;
	setShowAllSpaces: (show: boolean) => void;
	onNavigate?: () => void;
}) => {
	if (sidebarCollapsed) {
		if (hiddenSpacesCount === 0) return null;
		return (
			<Tooltip position="right" content="Browse all spaces">
				<Link
					href="/dashboard/spaces/browse"
					onClick={() => onNavigate?.()}
					aria-label={`${hiddenSpacesCount} more ${hiddenSpacesCount === 1 ? "space" : "spaces"}`}
					className={clsx(
						"flex justify-center items-center mx-auto font-medium tabular-nums rounded-lg transition-colors duration-150 ease-snap size-8 text-caption text-fg-2 bg-app-sunken hover:text-fg-1 hover:bg-app-press",
						sidebarRowFocus,
					)}
				>
					+{hiddenSpacesCount}
				</Link>
			</Tooltip>
		);
	}
	if (!showAllSpaces && hiddenSpacesCount === 0) return null;
	const expanded = showAllSpaces;
	return (
		<button
			type="button"
			onClick={() => setShowAllSpaces(!expanded)}
			aria-expanded={expanded}
			className={clsx(
				"flex gap-2.5 items-center px-2 w-full h-8 rounded-lg transition-colors duration-150 ease-snap cursor-pointer text-ui text-fg-2 hover:text-fg-1 dashboard-nav-hover",
				sidebarRowFocus,
			)}
		>
			<span className="flex justify-center items-center size-5 shrink-0">
				<Icon
					icon={expanded ? ChevronUp : ChevronDown}
					size={16}
					className="text-fg-3"
				/>
			</span>
			<span className="truncate">
				{expanded ? "Show less" : `${hiddenSpacesCount} more`}
			</span>
		</button>
	);
};

export default SpacesList;
