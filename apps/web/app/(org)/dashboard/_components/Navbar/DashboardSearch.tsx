"use client";

import "./dashboard-search.css";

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
	Archive,
	ArrowDown,
	ArrowUp,
	BarChart3,
	Bell,
	Building2,
	CornerDownLeft,
	CreditCard,
	FileVideo,
	Image,
	Loader2,
	type LucideIcon,
	Radio,
	RotateCw,
	Search,
	Settings,
	SlidersHorizontal,
	Upload,
	UserRound,
	UsersRound,
	X,
} from "lucide-react";
import { usePathname, useRouter } from "next/navigation";
import {
	type KeyboardEvent as ReactKeyboardEvent,
	type ReactNode,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { Icon as AppIcon } from "@/components/app-ui/icon";
import { Kbd } from "@/components/app-ui/kbd";
import { SignedImageUrl } from "@/components/SignedImageUrl";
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
import { SpacesIcon } from "../spaces-icon";
import {
	type DashboardVideoSearchResult,
	searchDashboardVideos,
} from "./search";

function stopCommandEnter(event: ReactKeyboardEvent<HTMLButtonElement>) {
	if (event.key === "Enter") event.stopPropagation();
}
const MAX_LOCAL_RESULTS = 6;
const MAX_SPACE_RESULTS = 5;
const MAX_VIDEO_CACHE_SIZE = 25;
const MAX_SEARCH_QUERY_LENGTH = 80;
const VIDEO_SEARCH_DEBOUNCE_MS = 180;
const VIDEO_SEARCH_ERROR = "Couldn’t search videos and screenshots.";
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
	space?: Spaces;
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
	].filter((part): part is string => Boolean(part));

	return parts.join(" · ");
};

const createSpaceItem = (space: Spaces): SearchItem => ({
	id: `space-${space.id}`,
	title: space.name,
	space,
	subtitle: [
		Number.isFinite(space.videoCount)
			? `${space.videoCount} ${space.videoCount === 1 ? "video" : "videos"}`
			: null,
		Number.isFinite(space.memberCount)
			? `${space.memberCount} ${space.memberCount === 1 ? "member" : "members"}`
			: null,
	]
		.filter(Boolean)
		.join(" · "),
	href: `/dashboard/spaces/${space.id}`,
	value: `${space.name} ${space.description ?? ""} ${space.privacy} space`,
	icon: space.primary ? Building2 : SpacesIcon,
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
	const [videoSearch, setVideoSearch] = useState<{
		key: string;
		results: DashboardVideoSearchResult[] | null;
	} | null>(null);
	const inputRef = useRef<HTMLInputElement>(null);
	const videoCacheRef = useRef(new Map<string, DashboardVideoSearchResult[]>());
	const shortcutKey = platform === "macos" ? "⌘ K" : "Ctrl K";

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
	const searchKey =
		open && canSearchVideos
			? JSON.stringify([
					user.id,
					activeOrganization?.organization.id,
					normalizedQuery,
				])
			: null;
	const currentSearch = videoSearch?.key === searchKey ? videoSearch : null;
	const videoLoading = searchKey !== null && !currentSearch;
	const videoFailed = currentSearch?.results === null;
	const videoResults = currentSearch?.results ?? [];

	const quickActions = useMemo<SearchItem[]>(
		() => [
			{
				id: "record-cap",
				title: "Record a Cap",
				href: "/dashboard/caps/record",
				value: "record cap new screen video browser recorder",
				icon: Radio,
			},
			{
				id: "import-video",
				title: "Import or upload",
				href: loomImportPageHref(loomImportDestinationFromPathname(pathname)),
				value: "import upload loom video image media file",
				icon: Upload,
			},
			{
				id: "my-caps",
				title: "My Caps",
				href: "/dashboard/caps",
				value: "my caps videos recordings library",
				icon: FileVideo,
			},
			{
				id: "archived-caps",
				title: "Archived Caps",
				href: "/dashboard/caps/archived",
				value: "archived caps hidden restore library",
				icon: Archive,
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
				icon: SpacesIcon,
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
		if (!searchKey) {
			setVideoSearch(null);
			return;
		}
		if (!videoLoading) return;

		const cachedResults = videoCacheRef.current.get(searchKey);
		if (cachedResults) {
			setVideoSearch({ key: searchKey, results: cachedResults });
			return;
		}

		setVideoSearch(null);
		let cancelled = false;
		const timeout = window.setTimeout(() => {
			searchDashboardVideos(normalizedQuery)
				.then((results) => {
					if (cancelled) return;

					videoCacheRef.current.set(searchKey, results);
					if (videoCacheRef.current.size > MAX_VIDEO_CACHE_SIZE) {
						const firstKey = videoCacheRef.current.keys().next().value;
						if (firstKey) videoCacheRef.current.delete(firstKey);
					}
					setVideoSearch({ key: searchKey, results });
				})
				.catch(() => {
					if (!cancelled) setVideoSearch({ key: searchKey, results: null });
				});
		}, VIDEO_SEARCH_DEBOUNCE_MS);

		return () => {
			cancelled = true;
			window.clearTimeout(timeout);
		};
	}, [normalizedQuery, searchKey, videoLoading]);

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
		!videoLoading &&
		!videoFailed;
	const statusText = videoLoading
		? "Searching videos"
		: videoFailed
			? VIDEO_SEARCH_ERROR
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
				aria-label="Search dashboard"
				aria-haspopup="dialog"
				aria-expanded={open}
				className={clsx("dashboard-search focus-ring", compact && "is-compact")}
			>
				<AppIcon icon={Search} size={16} />
				{!compact && (
					<span className="flex-1 truncate text-left">Search workspace</span>
				)}
				<Kbd className="dashboard-search-key">{shortcutKey}</Kbd>
			</button>
			<Dialog open={open} onOpenChange={setOpen}>
				<DialogContent
					aria-describedby={undefined}
					overlayClassName="dashboard-search-shade [@media(prefers-reduced-transparency:reduce)]:!backdrop-filter-none"
					hideCloseButton
					className="dashboard-search-dialog [@media(prefers-reduced-transparency:reduce)]:!bg-app-surface overflow-hidden p-0 outline-none"
					onOpenAutoFocus={(event) => {
						event.preventDefault();
						inputRef.current?.focus();
					}}
				>
					<DialogTitle className="sr-only">Search the dashboard</DialogTitle>
					<Command
						label="Search caps, spaces and settings"
						shouldFilter={false}
						className="min-h-0 rounded-none"
					>
						<div className="dashboard-search-input">
							<CommandInput
								ref={inputRef}
								value={query}
								onValueChange={updateQuery}
								placeholder="Search Cap…"
								className="min-w-0 outline-none"
							/>
							{query && (
								<button
									type="button"
									aria-label="Clear search"
									className="search-clear focus-ring"
									onKeyDown={stopCommandEnter}
									onClick={() => {
										setQuery("");
										inputRef.current?.focus();
									}}
								>
									<AppIcon icon={X} size={14} />
								</button>
							)}
							<button
								type="button"
								aria-label="Close search"
								className="search-close focus-ring"
								onKeyDown={stopCommandEnter}
								onClick={() => setOpen(false)}
							>
								<Kbd className="hidden sm:inline-flex">Esc</Kbd>
								<span className="sm:hidden">Cancel</span>
							</button>
						</div>
						<CommandList className="dashboard-search-list custom-scroll overflow-y-auto overscroll-contain px-2 pb-2">
							{videoFailed && (
								<CommandItem
									value="retry-video-search"
									onSelect={() => setVideoSearch(null)}
									className="flex gap-2 items-center px-2.5 min-h-11 rounded-lg cursor-pointer text-ui text-fg-2 data-[selected=true]:bg-app-press"
								>
									<span className="flex-1">{VIDEO_SEARCH_ERROR}</span>
									<span className="inline-flex gap-1.5 items-center font-medium text-fg-1">
										<AppIcon icon={RotateCw} size={14} />
										Retry
									</span>
								</CommandItem>
							)}
							{hasVideoResults && (
								<CommandGroup
									className="p-0"
									heading={
										<SectionHeader>Videos and screenshots</SectionHeader>
									}
								>
									{videoResults.map((video) => (
										<ResultRow
											key={video.id}
											icon={video.isScreenshot ? Image : FileVideo}
											title={video.name}
											subtitle={formatVideoSubtitle(video)}
											badge={
												video.isScreenshot
													? undefined
													: (formatDuration(video.duration) ?? undefined)
											}
											value={`video-${video.id}`}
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
											space={item.space}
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
									className="px-4 py-10 text-center text-body text-fg-2 [overflow-wrap:anywhere]"
								>
									{canSearchVideos ? (
										<>
											<span className="mb-3 flex justify-center text-fg-3">
												<AppIcon icon={Search} size={24} />
											</span>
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
						<div className="dashboard-search-footer">
							<span>
								<Kbd>
									<AppIcon icon={ArrowUp} size={12} />
								</Kbd>
								<Kbd>
									<AppIcon icon={ArrowDown} size={12} />
								</Kbd>{" "}
								Navigate
							</span>
							<span>
								<Kbd>
									<AppIcon icon={CornerDownLeft} size={12} />
								</Kbd>{" "}
								Open
							</span>
						</div>
					</Command>
				</DialogContent>
			</Dialog>
		</>
	);
}

function SectionHeader({ children }: { children: ReactNode }) {
	return <span className="search-section-title">{children}</span>;
}
function ResultRow({
	icon,
	title,
	subtitle,
	badge,
	space,
	value,
	onSelect,
}: {
	icon: LucideIcon;
	title: string;
	subtitle?: string;
	badge?: string;
	space?: Spaces;
	value: string;
	onSelect: () => void;
}) {
	const media = value.startsWith("video-");
	return (
		<CommandItem
			value={value}
			onSelect={onSelect}
			className="dashboard-search-result"
		>
			<span
				aria-hidden="true"
				className={clsx("search-result-icon", media && "is-media")}
			>
				{space ? (
					<SignedImageUrl
						name={title}
						image={space.iconUrl}
						className="dashboard-space-icon size-6"
						letterClass="text-caption"
					/>
				) : value === "record-cap" ? (
					<span className="new-cap-record" />
				) : (
					<AppIcon icon={icon} size={16} />
				)}
			</span>
			<span className="flex min-w-0 flex-1 flex-col">
				<span className="truncate text-body text-fg-1">{title}</span>
				{subtitle && (
					<span className="truncate text-caption text-fg-3 tabular-nums">
						{subtitle}
					</span>
				)}
			</span>
			{badge && <span className="search-result-badge">{badge}</span>}
			<AppIcon
				icon={CornerDownLeft}
				size={14}
				className="search-result-enter"
			/>
		</CommandItem>
	);
}
