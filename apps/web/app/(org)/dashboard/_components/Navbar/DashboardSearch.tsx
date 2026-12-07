"use client";

import {
	Command,
	CommandGroup,
	CommandInput,
	CommandItem,
	CommandList,
	Dialog,
	DialogContent,
	DialogTitle,
} from "@cap/ui";
import clsx from "clsx";
import { useDetectPlatform } from "hooks/useDetectPlatform";
import {
	BarChart3,
	Bell,
	Building2,
	CreditCard,
	FileVideo,
	FolderSearch,
	Image,
	Layers3,
	Loader2,
	type LucideIcon,
	Radio,
	Search,
	Settings,
	SlidersHorizontal,
	Upload,
	UserRound,
	UsersRound,
} from "lucide-react";
import { usePathname, useRouter } from "next/navigation";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { Icon as AppIcon } from "@/components/app-ui/icon";
import { Kbd } from "@/components/app-ui/kbd";
import {
	loomImportDestinationFromPathname,
	loomImportPageHref,
} from "@/lib/loom-import-destination";
import {
	canViewOrganizationSettings,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import { useDashboardContext } from "../../Contexts";
import type { Spaces } from "../../dashboard-data";
import {
	type DashboardVideoSearchResult,
	searchDashboardVideos,
} from "./search";

const MAX_LOCAL_RESULTS = 6;
const MAX_SPACE_RESULTS = 5;
const MAX_VIDEO_CACHE_SIZE = 25;
const MAX_SEARCH_QUERY_LENGTH = 80;
const VIDEO_SEARCH_DEBOUNCE_MS = 180;
const MIN_VIDEO_QUERY_LENGTH = 2;

const videoDateFormatter = new Intl.DateTimeFormat("en", {
	month: "short",
	day: "numeric",
	year: "numeric",
});

type SearchItem = {
	id: string;
	title: string;
	subtitle?: string;
	href: string;
	value: string;
	icon: LucideIcon;
	badge?: string;
};

const normalizeQuery = (query: string) =>
	query.trim().replace(/\s+/g, " ").toLowerCase();

const matchesQuery = (item: SearchItem, query: string) =>
	item.value.toLowerCase().includes(query);

const filterItems = (items: SearchItem[], query: string, limit: number) =>
	(query ? items.filter((item) => matchesQuery(item, query)) : items).slice(
		0,
		limit,
	);

const formatDuration = (duration: number | null) => {
	if (!duration || duration <= 0) return null;
	const totalSeconds = Math.round(duration);
	const minutes = Math.floor(totalSeconds / 60);
	const seconds = totalSeconds % 60;

	if (minutes < 60) return `${minutes}:${seconds.toString().padStart(2, "0")}`;

	const hours = Math.floor(minutes / 60);
	const remainingMinutes = minutes % 60;
	return `${hours}:${remainingMinutes.toString().padStart(2, "0")}:${seconds
		.toString()
		.padStart(2, "0")}`;
};

const formatVideoSubtitle = (video: DashboardVideoSearchResult) => {
	const parts = [
		video.isScreenshot ? "Screenshot" : "Video",
		video.ownerName ? `by ${video.ownerName}` : null,
		videoDateFormatter.format(new Date(video.createdAt)),
		formatDuration(video.duration),
	].filter((part): part is string => Boolean(part));

	return parts.join(" · ");
};

const createSpaceItem = (space: Spaces): SearchItem => ({
	id: `space-${space.id}`,
	title: space.name,
	subtitle: `${space.videoCount} ${
		space.videoCount === 1 ? "video" : "videos"
	} · ${space.memberCount} ${space.memberCount === 1 ? "member" : "members"}`,
	href: `/dashboard/spaces/${space.id}`,
	value: `${space.name} ${space.description ?? ""} ${space.privacy} space`,
	icon: space.primary ? Building2 : Layers3,
	badge: space.primary ? "Org" : space.privacy,
});

export function DashboardSearch({
	shortcutEnabled = true,
	compact = false,
}: {
	shortcutEnabled?: boolean;
	compact?: boolean;
} = {}) {
	const router = useRouter();
	const pathname = usePathname();
	const { activeOrganization, spacesData, user } = useDashboardContext();
	const { platform } = useDetectPlatform();
	const [open, setOpen] = useState(false);
	const [query, setQuery] = useState("");
	const [videoResults, setVideoResults] = useState<
		DashboardVideoSearchResult[]
	>([]);
	const [videoLoading, setVideoLoading] = useState(false);
	const inputRef = useRef<HTMLInputElement>(null);
	const requestIdRef = useRef(0);
	const videoCacheRef = useRef(new Map<string, DashboardVideoSearchResult[]>());
	const shortcutKey = platform === "macos" ? "⌘K" : "Ctrl K";

	const currentMember = activeOrganization?.members.find(
		(member) => member.userId === user.id,
	);
	const currentRole = getEffectiveOrganizationRole({
		userId: user.id,
		ownerId: activeOrganization?.organization.ownerId,
		memberRole: currentMember?.role,
	});
	const canViewSettings = canViewOrganizationSettings(currentRole);
	const normalizedQuery = normalizeQuery(query);
	const canSearchVideos = normalizedQuery.length >= MIN_VIDEO_QUERY_LENGTH;

	const quickActions = useMemo<SearchItem[]>(
		() => [
			{
				id: "my-caps",
				title: "My Caps",
				href: "/dashboard/caps",
				value: "my caps videos recordings library",
				icon: FileVideo,
			},
			{
				id: "record-cap",
				title: "Record a Cap",
				href: "/dashboard/caps/record",
				value: "record cap screen video browser recorder",
				icon: Radio,
			},
			{
				id: "import-video",
				title: "Upload or import",
				href: loomImportPageHref(loomImportDestinationFromPathname(pathname)),
				value: "import upload loom video image media file",
				icon: Upload,
			},
			{
				id: "analytics",
				title: "Analytics",
				href: "/dashboard/analytics",
				value: "analytics stats views engagement",
				icon: BarChart3,
			},
			{
				id: "browse-spaces",
				title: "Browse spaces",
				href: "/dashboard/spaces/browse",
				value: "browse spaces shared organization",
				icon: FolderSearch,
			},
		],
		[pathname],
	);

	const settingsItems = useMemo<SearchItem[]>(
		() => [
			{
				id: "account-settings",
				title: "Account settings",
				href: "/dashboard/settings/account",
				value: "account settings profile avatar name personal",
				icon: UserRound,
			},
			{
				id: "notification-settings",
				title: "Notification settings",
				href: "/dashboard/settings/notifications",
				value: "notification settings comments views replies reactions",
				icon: Bell,
			},
			...(canViewSettings
				? [
						{
							id: "organization-settings",
							title: "Organization settings",
							href: "/dashboard/settings/organization",
							value: "organization settings general workspace",
							icon: Settings,
						},
						{
							id: "organization-members",
							title: "Organization members",
							href: "/dashboard/settings/organization/members",
							value: "organization members invites teammates seats",
							icon: UsersRound,
						},
						{
							id: "organization-billing",
							title: "Billing",
							href: "/dashboard/settings/organization/billing",
							value: "billing subscription seats invoices organization",
							icon: CreditCard,
						},
						{
							id: "organization-preferences",
							title: "Organization preferences",
							href: "/dashboard/settings/organization/preferences",
							value:
								"cap defaults settings preferences summaries captions chapters comments reactions transcript viewer options",
							icon: SlidersHorizontal,
						},
					]
				: []),
		],
		[canViewSettings],
	);

	const spaceItems = useMemo(
		() => (spacesData ?? []).map(createSpaceItem),
		[spacesData],
	);

	const actionResults = useMemo(
		() => filterItems(quickActions, normalizedQuery, MAX_LOCAL_RESULTS),
		[quickActions, normalizedQuery],
	);
	const spaceResults = useMemo(
		() => filterItems(spaceItems, normalizedQuery, MAX_SPACE_RESULTS),
		[spaceItems, normalizedQuery],
	);
	const settingsResults = useMemo(
		() => filterItems(settingsItems, normalizedQuery, MAX_LOCAL_RESULTS),
		[settingsItems, normalizedQuery],
	);
	const updateQuery = (value: string) => {
		setQuery(value.slice(0, MAX_SEARCH_QUERY_LENGTH));
	};

	useEffect(() => {
		if (!shortcutEnabled) return;

		const handleKeyDown = (event: KeyboardEvent) => {
			if (event.key.toLowerCase() === "k" && (event.metaKey || event.ctrlKey)) {
				event.preventDefault();
				setOpen((value) => !value);
			}
		};

		window.addEventListener("keydown", handleKeyDown);
		return () => window.removeEventListener("keydown", handleKeyDown);
	}, [shortcutEnabled]);

	useEffect(() => {
		if (!open) return;
		const animationFrame = window.requestAnimationFrame(() =>
			inputRef.current?.focus(),
		);

		return () => window.cancelAnimationFrame(animationFrame);
	}, [open]);

	useEffect(() => {
		if (!open || !canSearchVideos) {
			requestIdRef.current += 1;
			setVideoResults([]);
			setVideoLoading(false);
			return;
		}

		const cachedResults = videoCacheRef.current.get(normalizedQuery);
		if (cachedResults) {
			requestIdRef.current += 1;
			setVideoResults(cachedResults);
			setVideoLoading(false);
			return;
		}

		const requestId = requestIdRef.current + 1;
		requestIdRef.current = requestId;
		setVideoLoading(true);

		const timeout = window.setTimeout(() => {
			searchDashboardVideos(normalizedQuery)
				.then((results) => {
					if (requestIdRef.current !== requestId) return;

					videoCacheRef.current.set(normalizedQuery, results);
					if (videoCacheRef.current.size > MAX_VIDEO_CACHE_SIZE) {
						const firstKey = videoCacheRef.current.keys().next().value;
						if (firstKey) videoCacheRef.current.delete(firstKey);
					}
					setVideoResults(results);
				})
				.catch(() => {
					if (requestIdRef.current !== requestId) return;
					setVideoResults([]);
				})
				.finally(() => {
					if (requestIdRef.current === requestId) setVideoLoading(false);
				});
		}, VIDEO_SEARCH_DEBOUNCE_MS);

		return () => {
			requestIdRef.current += 1;
			window.clearTimeout(timeout);
		};
	}, [canSearchVideos, normalizedQuery, open]);

	const navigateTo = (href: string) => {
		setOpen(false);
		setQuery("");
		router.push(href);
	};

	const hasLocalResults =
		actionResults.length > 0 ||
		spaceResults.length > 0 ||
		settingsResults.length > 0;
	const hasVideoResults = videoResults.length > 0;
	const trimmedQuery = query.trim();
	const nothingFound =
		normalizedQuery.length > 0 &&
		!hasLocalResults &&
		!hasVideoResults &&
		(!canSearchVideos || !videoLoading);
	const statusText = videoLoading
		? "Searching videos"
		: nothingFound
			? canSearchVideos
				? `No results for “${trimmedQuery}”`
				: "Keep typing to search videos"
			: "";

	return (
		<>
			<button
				type="button"
				onClick={() => setOpen(true)}
				className={clsx(
					"flex group gap-2 items-center px-2.5 max-w-[480px] h-10 lg:h-8 rounded-lg border transition-colors duration-150 bg-app-sunken border-app-line hover:border-app-line-strong focus-ring",
					// Below lg the trigger is icon-only in CSS, so server HTML already
					// matches before the width hook runs.
					"max-lg:justify-center max-lg:px-0 max-lg:size-10 max-lg:bg-transparent max-lg:border-transparent max-lg:hover:border-transparent max-lg:hover:bg-app-hover",
					compact ? "w-auto" : "w-full",
				)}
				aria-label="Search dashboard"
			>
				<AppIcon
					icon={Search}
					size={14}
					className="flex-shrink-0 transition-colors duration-150 text-fg-3 group-hover:text-fg-2"
				/>
				<span
					className={clsx(
						"flex-1 text-left truncate text-ui text-fg-2 max-lg:hidden",
						compact && "hidden",
					)}
				>
					Search caps, spaces, settings…
				</span>
				<span className="hidden lg:inline-flex">
					<Kbd className="px-1.5 select-none [@media(hover:none)_and_(pointer:coarse)]:hidden">
						{shortcutKey}
					</Kbd>
				</span>
			</button>
			<Dialog open={open} onOpenChange={setOpen}>
				<DialogContent
					aria-describedby={undefined}
					className="overflow-hidden p-0 max-w-2xl shadow-app-pop outline-none max-sm:top-2 max-sm:h-[calc(100dvh-1rem)] max-sm:max-h-none sm:[&>[data-cap-dialog-close]]:hidden"
				>
					<DialogTitle className="sr-only">Search the dashboard</DialogTitle>
					<Command
						label="Search caps, spaces and settings"
						shouldFilter={false}
						className="[&_[cmdk-input-wrapper]]:border-app-line"
					>
						<CommandInput
							ref={inputRef}
							value={query}
							onValueChange={updateQuery}
							placeholder="Search caps, spaces, settings…"
							className="h-[52px] text-body max-lg:text-body-lg text-fg-1 placeholder:text-fg-3 pr-12 sm:pr-0 outline-none"
						/>
						<CommandList className="overflow-y-auto overscroll-contain px-2 pt-1 pb-2 max-h-[min(60vh,440px)] max-sm:flex-1 max-sm:max-h-none">
							{hasVideoResults && (
								<CommandGroup
									className="p-0"
									heading={
										<SectionHeader>
											Videos and screenshots
											{videoLoading && (
												<AppIcon
													icon={Loader2}
													size={12}
													className="text-fg-3 motion-safe:animate-spin"
												/>
											)}
										</SectionHeader>
									}
								>
									{videoResults.map((video) => (
										<ResultRow
											key={video.id}
											icon={video.isScreenshot ? Image : FileVideo}
											title={video.name}
											subtitle={formatVideoSubtitle(video)}
											value={`video-${video.id}`}
											dimmed={videoLoading}
											onSelect={() => navigateTo(`/s/${video.id}`)}
										/>
									))}
								</CommandGroup>
							)}
							{actionResults.length > 0 && (
								<CommandGroup
									className="p-0"
									heading={
										<SectionHeader>
											{normalizedQuery ? "Navigation" : "Jump to"}
										</SectionHeader>
									}
								>
									{actionResults.map((item) => (
										<ResultRow
											key={item.id}
											icon={item.icon}
											title={item.title}
											value={item.id}
											onSelect={() => navigateTo(item.href)}
										/>
									))}
								</CommandGroup>
							)}
							{spaceResults.length > 0 && (
								<CommandGroup
									className="p-0"
									heading={<SectionHeader>Spaces</SectionHeader>}
								>
									{spaceResults.map((item) => (
										<ResultRow
											key={item.id}
											icon={item.icon}
											title={item.title}
											subtitle={item.subtitle}
											badge={item.badge}
											value={item.id}
											onSelect={() => navigateTo(item.href)}
										/>
									))}
								</CommandGroup>
							)}
							{settingsResults.length > 0 && (
								<CommandGroup
									className="p-0"
									heading={<SectionHeader>Settings</SectionHeader>}
								>
									{settingsResults.map((item) => (
										<ResultRow
											key={item.id}
											icon={item.icon}
											title={item.title}
											value={item.id}
											onSelect={() => navigateTo(item.href)}
										/>
									))}
								</CommandGroup>
							)}
							{!hasLocalResults && !hasVideoResults && videoLoading && (
								<div
									aria-hidden
									className="flex gap-2 justify-center items-center px-3 py-8 text-ui text-fg-2"
								>
									<AppIcon
										icon={Loader2}
										size={12}
										className="text-fg-3 motion-safe:animate-spin"
									/>
									Searching
								</div>
							)}
							{nothingFound && (
								<p
									aria-hidden
									className="px-3 py-8 text-center text-ui text-fg-2"
								>
									{canSearchVideos ? (
										<>
											No results for{" "}
											<span className="font-medium text-fg-1">
												“{trimmedQuery}”
											</span>
										</>
									) : (
										"Keep typing to search videos"
									)}
								</p>
							)}
						</CommandList>
						<output className="sr-only">{statusText}</output>
						<div className="hidden gap-4 justify-end items-center px-3 h-10 border-t sm:flex border-app-line bg-[color-mix(in_oklab,var(--app-sunken)_50%,transparent)]">
							<FooterHint keys={["↑", "↓"]} label="Navigate" />
							<FooterHint keys={["↵"]} label="Open" />
							<FooterHint keys={["esc"]} label="Close" />
						</div>
					</Command>
				</DialogContent>
			</Dialog>
		</>
	);
}

function SectionHeader({ children }: { children: ReactNode }) {
	return (
		<span className="flex gap-1.5 items-center px-2.5 pt-3 pb-1 text-caption text-fg-3">
			{children}
		</span>
	);
}

function ResultRow({
	icon,
	title,
	subtitle,
	badge,
	value,
	dimmed = false,
	onSelect,
}: {
	icon: LucideIcon;
	title: string;
	subtitle?: string;
	badge?: string;
	value: string;
	dimmed?: boolean;
	onSelect: () => void;
}) {
	return (
		<CommandItem
			value={value}
			onSelect={onSelect}
			className={clsx(
				"flex group gap-2.5 items-center px-2.5 rounded-lg transition-[background-color,opacity] duration-100 cursor-pointer text-fg-1 data-[selected=true]:bg-app-press",
				subtitle ? "py-1.5 min-h-11" : "h-9 py-0 [@media(pointer:coarse)]:h-10",
				dimmed && "opacity-60",
			)}
		>
			<AppIcon
				icon={icon}
				size={16}
				className="flex-shrink-0 transition-colors duration-100 text-fg-3 group-data-[selected=true]:text-fg-1"
			/>
			<span className="flex flex-col flex-1 min-w-0">
				<span className="truncate text-ui text-fg-1">{title}</span>
				{subtitle && (
					<span className="tabular-nums truncate transition-colors duration-100 text-caption text-fg-3 group-data-[selected=true]:text-fg-2">
						{subtitle}
					</span>
				)}
			</span>
			{badge && (
				<span className="flex-shrink-0 text-caption text-fg-3 group-data-[selected=true]:text-fg-2">
					{badge}
				</span>
			)}
		</CommandItem>
	);
}

function FooterHint({ keys, label }: { keys: string[]; label: string }) {
	return (
		<span className="flex gap-1.5 items-center text-caption text-fg-2">
			<span className="flex gap-1 items-center">
				{keys.map((key) => (
					<Kbd key={key}>{key}</Kbd>
				))}
			</span>
			{label}
		</span>
	);
}
