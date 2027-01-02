"use client";

import {
	Command,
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
	Captions,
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
	Sparkles,
	Upload,
	UserRound,
	UsersRound,
} from "lucide-react";
import { usePathname, useRouter } from "next/navigation";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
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
	type DashboardSearchResults,
	type DashboardTranscriptSearchResult,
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
	subtitle: string;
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

const emptyVideoResults: DashboardSearchResults = {
	videos: [],
	transcripts: [],
	transcriptsTruncated: false,
};

const formatTimestamp = (seconds: number) => formatDuration(seconds) ?? "0:00";

const formatTranscriptSubtitle = (
	video: DashboardTranscriptSearchResult,
	momentIndex: number,
) => {
	const hidden = video.momentCount - video.moments.length;
	const parts = [
		video.name,
		video.ownerName ? `by ${video.ownerName}` : null,
		videoDateFormatter.format(new Date(video.createdAt)),
		momentIndex === video.moments.length - 1 && hidden > 0
			? `${hidden} more ${hidden === 1 ? "mention" : "mentions"}`
			: null,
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
	const activeOrganizationId = activeOrganization?.organization.id;
	const { platform } = useDetectPlatform();
	const [open, setOpen] = useState(false);
	const [query, setQuery] = useState("");
	const [videoResults, setVideoResults] =
		useState<DashboardSearchResults>(emptyVideoResults);
	const [videoLoading, setVideoLoading] = useState(false);
	const inputRef = useRef<HTMLInputElement>(null);
	const requestIdRef = useRef(0);
	const lastSearchRef = useRef<Promise<void>>(Promise.resolve());
	const videoCacheRef = useRef(new Map<string, DashboardSearchResults>());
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
				subtitle: "Open your video library",
				href: "/dashboard/caps",
				value: "my caps videos recordings library",
				icon: FileVideo,
			},
			{
				id: "record-cap",
				title: "Record a Cap",
				subtitle: "Start a new browser recording",
				href: "/dashboard/caps/record",
				value: "record cap screen video browser recorder",
				icon: Radio,
			},
			{
				id: "import-video",
				title: "Import Media",
				subtitle: "Bring an existing video or image into Cap",
				href: loomImportPageHref(loomImportDestinationFromPathname(pathname)),
				value: "import upload loom video image media file",
				icon: Upload,
			},
			{
				id: "analytics",
				title: "Analytics",
				subtitle: "Review views and engagement",
				href: "/dashboard/analytics",
				value: "analytics stats views engagement",
				icon: BarChart3,
			},
			{
				id: "browse-spaces",
				title: "Browse Spaces",
				subtitle: "Find shared organization spaces",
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
				title: "Account Settings",
				subtitle: "Profile, avatar, and personal details",
				href: "/dashboard/settings/account",
				value: "account settings profile avatar name personal",
				icon: UserRound,
			},
			{
				id: "notification-settings",
				title: "Notification Settings",
				subtitle: "Comments, views, replies, and reactions",
				href: "/dashboard/settings/notifications",
				value: "notification settings comments views replies reactions",
				icon: Bell,
			},
			...(canViewSettings
				? [
						{
							id: "organization-settings",
							title: "Organization Settings",
							subtitle: "General organization configuration",
							href: "/dashboard/settings/organization",
							value: "organization settings general workspace",
							icon: Settings,
						},
						{
							id: "organization-members",
							title: "Organization Members",
							subtitle: "Invite and manage teammates",
							href: "/dashboard/settings/organization/members",
							value: "organization members invites teammates seats",
							icon: UsersRound,
						},
						{
							id: "organization-billing",
							title: "Billing",
							subtitle: "Subscription, seats, and invoices",
							href: "/dashboard/settings/organization/billing",
							value: "billing subscription seats invoices organization",
							icon: CreditCard,
						},
						{
							id: "organization-preferences",
							title: "Cap Settings",
							subtitle: "Default summaries, captions, and viewer options",
							href: "/dashboard/settings/organization/preferences",
							value:
								"cap settings preferences summaries captions chapters comments reactions transcript",
							icon: Sparkles,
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

	// Caps can change while the dialog is closed.
	useEffect(() => {
		if (!open) videoCacheRef.current.clear();
	}, [open]);

	useEffect(() => {
		if (!open || !canSearchVideos) {
			requestIdRef.current += 1;
			setVideoResults(emptyVideoResults);
			setVideoLoading(false);
			return;
		}

		const cacheKey = `${activeOrganizationId}:${normalizedQuery}`;
		const cachedResults = videoCacheRef.current.get(cacheKey);
		if (cachedResults) {
			requestIdRef.current += 1;
			setVideoResults(cachedResults);
			setVideoLoading(false);
			return;
		}

		const requestId = requestIdRef.current + 1;
		requestIdRef.current = requestId;
		setVideoLoading(true);

		const timeout = window.setTimeout(async () => {
			// Next.js sends server actions one at a time, so an outdated search
			// that is sent anyway holds up the current one.
			await lastSearchRef.current;
			if (requestIdRef.current !== requestId) return;
			lastSearchRef.current = searchDashboardVideos(
				normalizedQuery,
				activeOrganizationId,
			)
				.then((results) => {
					if (requestIdRef.current !== requestId) return;

					if (!results.transcriptsFailed && !results.transcriptsTruncated)
						videoCacheRef.current.set(cacheKey, results);
					if (videoCacheRef.current.size > MAX_VIDEO_CACHE_SIZE) {
						const firstKey = videoCacheRef.current.keys().next().value;
						if (firstKey) videoCacheRef.current.delete(firstKey);
					}
					setVideoResults(results);
				})
				.catch(() => {
					if (requestIdRef.current !== requestId) return;
					setVideoResults(emptyVideoResults);
				})
				.finally(() => {
					if (requestIdRef.current === requestId) setVideoLoading(false);
				});
		}, VIDEO_SEARCH_DEBOUNCE_MS);

		return () => {
			requestIdRef.current += 1;
			window.clearTimeout(timeout);
		};
	}, [activeOrganizationId, canSearchVideos, normalizedQuery, open]);

	const navigateTo = (href: string) => {
		setOpen(false);
		setQuery("");
		router.push(href);
	};

	const hasLocalResults =
		actionResults.length > 0 ||
		spaceResults.length > 0 ||
		settingsResults.length > 0;
	const hasVideoResults = videoResults.videos.length > 0;
	const hasTranscriptResults = videoResults.transcripts.length > 0;
	const mayHaveTranscriptResults =
		hasTranscriptResults ||
		videoResults.transcriptsFailed ||
		videoResults.transcriptsTruncated;

	return (
		<>
			<button
				type="button"
				onClick={() => setOpen(true)}
				className={clsx(
					"flex group gap-2 items-center px-3 max-w-[480px] h-9 lg:h-8 rounded-lg border transition-colors duration-200 bg-gray-2 border-gray-3 hover:bg-gray-3 hover:border-gray-4 focus:outline-none focus-visible:ring-2 focus-visible:ring-gray-6",
					compact ? "w-auto" : "w-full",
				)}
				aria-label="Search dashboard"
			>
				<Search className="flex-shrink-0 size-3.5 transition-colors text-gray-9 group-hover:text-gray-11" />
				<span
					className={clsx(
						"flex-1 text-[13px] text-left truncate text-gray-10",
						compact && "hidden",
					)}
				>
					Search caps, transcripts, spaces…
				</span>
				<kbd className="hidden items-center px-1.5 h-[18px] text-[11px] font-medium rounded-[5px] border select-none sm:inline-flex text-gray-10 border-gray-4 bg-gray-1">
					{shortcutKey}
				</kbd>
			</button>
			<Dialog open={open} onOpenChange={setOpen}>
				<DialogContent
					aria-describedby={undefined}
					className="overflow-hidden p-0 w-[calc(100vw-2rem)] !max-w-2xl shadow-2xl outline-none"
				>
					<DialogTitle className="sr-only">Search the dashboard</DialogTitle>
					<Command shouldFilter={false}>
						<CommandInput
							ref={inputRef}
							value={query}
							onValueChange={updateQuery}
							placeholder="Search caps, transcripts, spaces…"
							className="h-[52px] text-[15px] pr-12 outline-none"
						/>
						<CommandList className="overflow-y-auto px-2 pt-1 pb-2 h-[min(60vh,440px)] max-h-[min(60vh,440px)]">
							{canSearchVideos && (
								<>
									<SectionHeader>Videos and screenshots</SectionHeader>
									{videoLoading ? (
										<div className="flex gap-3 items-center px-2.5 py-2 text-[13px] text-gray-10">
											<Loader2 className="flex-shrink-0 animate-spin size-4" />
											Searching videos…
										</div>
									) : hasVideoResults ? (
										videoResults.videos.map((video) => (
											<ResultRow
												key={video.id}
												icon={video.isScreenshot ? Image : FileVideo}
												title={video.name}
												subtitle={formatVideoSubtitle(video)}
												value={`video-${video.id}`}
												onSelect={() => navigateTo(`/s/${video.id}`)}
											/>
										))
									) : mayHaveTranscriptResults ? (
										<p className="px-2.5 py-2 text-[13px] text-gray-10">
											No titles match{" "}
											<span className="font-medium text-gray-12">
												“{query.trim()}”
											</span>
										</p>
									) : (
										<p className="px-3 py-6 text-[13px] text-center text-gray-10">
											No videos or screenshots match{" "}
											<span className="font-medium text-gray-12">
												“{query.trim()}”
											</span>
										</p>
									)}
									{!videoLoading && hasTranscriptResults && (
										<>
											<SectionHeader>Mentioned in videos</SectionHeader>
											{videoResults.transcripts.map((video) =>
												video.moments.map((moment, momentIndex) => (
													<ResultRow
														key={`${video.id}-${momentIndex}`}
														icon={Captions}
														title={
															<>
																{moment.before}
																<mark className="px-0.5 rounded-sm bg-blue-4 text-blue-12">
																	{moment.match}
																</mark>
																{moment.after}
															</>
														}
														subtitle={formatTranscriptSubtitle(
															video,
															momentIndex,
														)}
														badge={formatTimestamp(moment.seconds)}
														value={`transcript-${video.id}-${momentIndex}`}
														onSelect={() =>
															navigateTo(`/s/${video.id}?t=${moment.seconds}`)
														}
													/>
												)),
											)}
										</>
									)}
									{!videoLoading && videoResults.transcriptsFailed && (
										<p className="px-2.5 py-2 text-[13px] text-gray-10">
											Transcripts couldn't be searched. Try again.
										</p>
									)}
									{!videoLoading && videoResults.transcriptsTruncated && (
										<p className="px-2.5 py-2 text-[13px] text-gray-10">
											Too many videos mention these words to check them all. Add
											another word to narrow the search.
										</p>
									)}
								</>
							)}
							{actionResults.length > 0 && (
								<>
									<SectionHeader>
										{normalizedQuery ? "Navigation" : "Jump to"}
									</SectionHeader>
									{actionResults.map((item) => (
										<ResultRow
											key={item.id}
											icon={item.icon}
											title={item.title}
											subtitle={item.subtitle}
											value={item.id}
											onSelect={() => navigateTo(item.href)}
										/>
									))}
								</>
							)}
							{spaceResults.length > 0 && (
								<>
									<SectionHeader>Spaces</SectionHeader>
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
								</>
							)}
							{settingsResults.length > 0 && (
								<>
									<SectionHeader>Settings</SectionHeader>
									{settingsResults.map((item) => (
										<ResultRow
											key={item.id}
											icon={item.icon}
											title={item.title}
											subtitle={item.subtitle}
											value={item.id}
											onSelect={() => navigateTo(item.href)}
										/>
									))}
								</>
							)}
							{normalizedQuery && !canSearchVideos && !hasLocalResults && (
								<p className="px-3 py-6 text-[13px] text-center text-gray-10">
									Keep typing to search videos…
								</p>
							)}
						</CommandList>
						<div className="hidden gap-4 justify-end items-center px-3 h-10 border-t sm:flex border-gray-4 bg-gray-2">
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
		<div className="px-2.5 pt-3 pb-1 text-[11px] font-medium text-gray-9">
			{children}
		</div>
	);
}

function ResultRow({
	icon: Icon,
	title,
	subtitle,
	badge,
	value,
	onSelect,
}: {
	icon: LucideIcon;
	title: ReactNode;
	subtitle?: string;
	badge?: string;
	value: string;
	onSelect: () => void;
}) {
	return (
		<CommandItem
			value={value}
			onSelect={onSelect}
			className="flex gap-3 items-center px-2.5 py-2 rounded-lg transition-colors cursor-pointer text-gray-12 aria-selected:bg-gray-3 data-[selected=true]:bg-gray-3"
		>
			<Icon className="flex-shrink-0 size-[18px] text-gray-10" />
			<div className="flex flex-col flex-1 min-w-0">
				<span className="text-[13px] font-medium truncate text-gray-12">
					{title}
				</span>
				{subtitle && (
					<span className="text-[11px] truncate text-gray-10">{subtitle}</span>
				)}
			</div>
			{badge && (
				<span className="flex-shrink-0 text-[10px] font-medium tracking-wide uppercase text-gray-9">
					{badge}
				</span>
			)}
		</CommandItem>
	);
}

function FooterHint({ keys, label }: { keys: string[]; label: string }) {
	return (
		<span className="flex gap-1.5 items-center text-[11px] text-gray-10">
			<span className="flex gap-1 items-center">
				{keys.map((key) => (
					<kbd
						key={key}
						className="inline-flex justify-center items-center px-1 h-5 text-[10px] font-medium rounded-[5px] border min-w-[20px] border-gray-4 bg-gray-1 text-gray-10"
					>
						{key}
					</kbd>
				))}
			</span>
			{label}
		</span>
	);
}
