"use client";

import { Button } from "@cap/ui";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { type MotionProps, motion, useReducedMotion } from "framer-motion";
import { BellOff } from "lucide-react";
import {
	forwardRef,
	useCallback,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { markAsRead } from "@/actions/notifications/mark-as-read";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { Icon } from "@/components/app-ui/icon";
import { useApiClient } from "@/utils/web-api";
import { Filters, type FilterType, matchNotificationFilter } from "./Filter";
import {
	FilterTabs,
	NOTIFICATIONS_PANEL_ID,
	notificationTabId,
} from "./FilterTabs";
import { NotificationFooter } from "./NotificationFooter";
import { NotificationHeader } from "./NotificationHeader";
import {
	NotificationItem,
	type NotificationWithVideo,
} from "./NotificationItem";
import { showNotificationReadError } from "./read-error";
import { NotificationsSkeleton } from "./Skeleton";

type NotificationsData = {
	notifications: NotificationWithVideo[];
	count: Record<Exclude<FilterType, "all">, number>;
};

type NotificationsProps = MotionProps &
	React.HTMLAttributes<HTMLDivElement> & {
		onClose?: () => void;
		/** Called once the server has marked everything read. */
		onMarkedRead?: () => void;
	};

const EMPTY_COPY: Record<FilterType, string> = {
	all: "You're all caught up",
	comment: "No comments yet",
	reply: "No replies yet",
	view: "No views yet",
	reaction: "No reactions yet",
};

const EASE = [0.23, 1, 0.32, 1] as const;

type NotificationTimeBucket = "Today" | "Yesterday" | "This week" | "Earlier";

const TIME_BUCKET_ORDER: readonly NotificationTimeBucket[] = [
	"Today",
	"Yesterday",
	"This week",
	"Earlier",
];

function getTimeBucket(
	createdAt: Date | string | undefined,
	now: Date,
): NotificationTimeBucket {
	if (!createdAt) return "Earlier";
	const date = createdAt instanceof Date ? createdAt : new Date(createdAt);
	if (!Number.isFinite(date.getTime())) return "Earlier";
	const startOfToday = new Date(
		now.getFullYear(),
		now.getMonth(),
		now.getDate(),
	).getTime();
	const time = date.getTime();
	if (time >= startOfToday) return "Today";
	const dayMs = 24 * 60 * 60 * 1000;
	if (time >= startOfToday - dayMs) return "Yesterday";
	if (time >= startOfToday - 7 * dayMs) return "This week";
	return "Earlier";
}

function groupNotificationsByTime(
	items: readonly NotificationWithVideo[],
	now = new Date(),
): { label: NotificationTimeBucket; items: NotificationWithVideo[] }[] {
	const grouped = new Map<NotificationTimeBucket, NotificationWithVideo[]>();
	for (const item of items) {
		const bucket = getTimeBucket(item.createdAt, now);
		const list = grouped.get(bucket);
		if (list) list.push(item);
		else grouped.set(bucket, [item]);
	}
	return TIME_BUCKET_ORDER.flatMap((label) => {
		const bucketItems = grouped.get(label);
		return bucketItems?.length ? [{ label, items: bucketItems }] : [];
	});
}

const Notifications = forwardRef<HTMLDivElement, NotificationsProps>(
	(props, ref) => {
		const { className, onClose, onMarkedRead, ...rest } = props;
		const { activeOrganization } = useDashboardContext();
		const [activeFilter, setActiveFilter] = useState<FilterType>("all");
		const [unreadOnly, setUnreadOnly] = useState(false);
		const api = useApiClient();
		const queryClient = useQueryClient();
		const reduceMotion = useReducedMotion();
		const queryKey = useMemo(
			() => ["notifications", activeOrganization?.organization.id],
			[activeOrganization?.organization.id],
		);

		const notifications = useQuery({
			queryKey,
			queryFn: async (): Promise<NotificationsData> => {
				const resp = await api.notifications.get();
				if (!resp.ok) throw new Error("notifications");
				return resp.body as NotificationsData;
			},
			refetchOnWindowFocus: false,
			retry: 1,
		});

		// Rows that were unread when they first showed up while the panel is
		// open. They keep their unread look until the panel closes, and closing
		// is what marks them read.
		const [unread, setUnread] = useState<ReadonlySet<string>>(() => new Set());
		const [seenData, setSeenData] = useState<NotificationsData>();
		if (notifications.data && notifications.data !== seenData) {
			setSeenData(notifications.data);
			const fresh = notifications.data.notifications.filter(
				(n) => n.readAt === null && !unread.has(n.id),
			);
			if (fresh.length > 0) {
				setUnread(new Set([...unread, ...fresh.map((n) => n.id)]));
			}
		}

		const callbacks = useRef({ onMarkedRead, onClose });
		callbacks.current.onMarkedRead = onMarkedRead;
		callbacks.current.onClose = onClose;
		const unreadRef = useRef(unread);
		unreadRef.current = unread;

		const applyAllRead = useCallback(() => {
			const readAt = new Date();
			queryClient.setQueryData<NotificationsData>(queryKey, (data) =>
				data
					? {
							...data,
							notifications: data.notifications.map((n) =>
								n.readAt === null ? { ...n, readAt } : n,
							),
						}
					: data,
			);
			callbacks.current.onMarkedRead?.();
		}, [queryClient, queryKey]);
		const applyAllReadRef = useRef(applyAllRead);
		applyAllReadRef.current = applyAllRead;

		useEffect(
			() => () => {
				if (unreadRef.current.size === 0) return;
				const apply = applyAllReadRef.current;
				markAsRead().then(apply, showNotificationReadError);
			},
			[],
		);

		// Focus moves into the panel on open; Escape closes it and hands focus
		// back to whatever opened it. Up and down move between rows.
		const openerRef = useRef<HTMLElement | null>(null);
		const panelRef = useRef<HTMLDivElement | null>(null);
		const listRef = useRef<HTMLDivElement | null>(null);
		const dismiss = useCallback(() => {
			openerRef.current?.focus({ preventScroll: true });
			callbacks.current.onClose?.();
		}, []);
		useEffect(() => {
			const panel = panelRef.current;
			const active = document.activeElement;
			if (
				active instanceof HTMLElement &&
				active !== document.body &&
				!panel?.contains(active)
			) {
				openerRef.current = active;
			}
			panel?.focus({ preventScroll: true });

			const moveRow = (e: KeyboardEvent, direction: 1 | -1) => {
				const list = listRef.current;
				if (!list || !(e.target instanceof Node)) return;
				if (!panel?.contains(e.target)) return;
				const rows = Array.from(
					list.querySelectorAll<HTMLAnchorElement>("a[href]"),
				);
				if (rows.length === 0) return;
				e.preventDefault();
				const index = rows.indexOf(e.target as HTMLAnchorElement);
				const next =
					direction === 1
						? Math.min(index + 1, rows.length - 1)
						: index === -1
							? rows.length - 1
							: Math.max(index - 1, 0);
				rows[next]?.focus();
			};

			const onKeyDown = (e: KeyboardEvent) => {
				if (e.defaultPrevented) return;
				if (e.key === "ArrowDown" || e.key === "ArrowUp") {
					moveRow(e, e.key === "ArrowDown" ? 1 : -1);
					return;
				}
				if (
					!e.metaKey &&
					!e.ctrlKey &&
					!e.altKey &&
					!(e.target instanceof HTMLInputElement) &&
					!(e.target instanceof HTMLTextAreaElement) &&
					(e.key === "j" || e.key === "k")
				) {
					moveRow(e, e.key === "j" ? 1 : -1);
					return;
				}
				if (e.key !== "Escape") return;
				e.preventDefault();
				dismiss();
			};
			document.addEventListener("keydown", onKeyDown);
			return () => document.removeEventListener("keydown", onKeyDown);
		}, [dismiss]);

		const setRefs = useCallback(
			(node: HTMLDivElement | null) => {
				panelRef.current = node;
				if (typeof ref === "function") ref(node);
				else if (ref) ref.current = node;
			},
			[ref],
		);

		// Below lg the panel is a bottom sheet over a scrim, so the page behind
		// it must not scroll.
		useEffect(() => {
			const desktop = window.matchMedia("(min-width: 1024px)");
			const previous = document.body.style.overflow;
			const sync = () => {
				document.body.style.overflow = desktop.matches ? previous : "hidden";
			};
			sync();
			desktop.addEventListener("change", sync);
			return () => {
				desktop.removeEventListener("change", sync);
				document.body.style.overflow = previous;
			};
		}, []);

		const unreadCount = useMemo(() => {
			const list = notifications.data?.notifications ?? [];
			return Object.fromEntries(
				Filters.map((filter) => [
					filter,
					list.filter(
						(n) => unread.has(n.id) && matchNotificationFilter(filter, n.type),
					).length,
				]),
			) as Record<FilterType, number>;
		}, [notifications.data, unread]);

		const filteredNotifications = useMemo(
			() =>
				notifications.data?.notifications.filter(
					(notification) =>
						matchNotificationFilter(activeFilter, notification.type) &&
						(!unreadOnly || unread.has(notification.id)),
				),
			[notifications.data, activeFilter, unreadOnly, unread],
		);

		const groupedNotifications = useMemo(
			() =>
				filteredNotifications
					? groupNotificationsByTime(filteredNotifications)
					: [],
			[filteredNotifications],
		);

		const hidden = reduceMotion
			? { opacity: 0, display: "none" }
			: { opacity: 0, y: 4, scale: 0.98, display: "none" };

		return (
			<>
				<motion.div
					aria-hidden
					initial={{ opacity: 0 }}
					animate={{ opacity: 1 }}
					exit={{ opacity: 0 }}
					transition={{ duration: reduceMotion ? 0 : 0.15, ease: EASE }}
					onClick={(e) => {
						e.stopPropagation();
						onClose?.();
					}}
					className="fixed inset-0 z-[399] bg-black/40 lg:hidden"
				/>
				<motion.div
					ref={setRefs}
					role="dialog"
					aria-label="Notifications"
					tabIndex={-1}
					initial={hidden}
					animate={{ opacity: 1, y: 0, scale: 1, display: "flex" }}
					exit={hidden}
					transition={{ duration: reduceMotion ? 0.1 : 0.15, ease: EASE }}
					onClick={(e) => e.stopPropagation()}
					className={clsx(
						"flex overflow-hidden absolute right-0 top-11 flex-col rounded-xl border origin-top-right cursor-default outline-none w-[400px] max-h-[min(560px,calc(100dvh-88px))] bg-app-raised border-app-line shadow-app-pop",
						"max-lg:fixed max-lg:inset-x-0 max-lg:bottom-0 max-lg:top-auto max-lg:z-[400] max-lg:w-full max-lg:h-[85dvh] max-lg:max-h-[85dvh] max-lg:rounded-b-none max-lg:rounded-t-2xl max-lg:border-x-0 max-lg:border-b-0 max-lg:origin-bottom max-lg:pb-[env(safe-area-inset-bottom)]",
						className,
					)}
					{...rest}
				>
					<NotificationHeader
						unreadCount={unread.size}
						unreadOnly={unreadOnly}
						onUnreadOnlyChange={(next) => {
							if (listRef.current) listRef.current.scrollTop = 0;
							setUnreadOnly(next);
						}}
						onClose={onClose && dismiss}
						onMarkedRead={() => {
							setUnread(new Set());
							setUnreadOnly(false);
							applyAllRead();
						}}
					/>
					<FilterTabs
						loading={notifications.isPending}
						count={notifications.isError ? undefined : unreadCount}
						activeFilter={activeFilter}
						setActiveFilter={(filter) => {
							if (filter === activeFilter) return;
							if (listRef.current) listRef.current.scrollTop = 0;
							setActiveFilter(filter);
						}}
					/>
					<div
						ref={listRef}
						id={NOTIFICATIONS_PANEL_ID}
						role="tabpanel"
						aria-labelledby={notificationTabId(activeFilter)}
						className="flex isolate relative flex-col flex-1 py-1 min-h-0 custom-scroll [scrollbar-gutter:auto] overscroll-contain"
					>
						{notifications.isPending ? (
							<div className="min-h-[240px]">
								<NotificationsSkeleton />
							</div>
						) : notifications.isError ? (
							<div className="flex flex-col gap-2 justify-center items-center px-6 min-h-[240px] text-center">
								<p className="font-medium text-ui text-fg-1">
									Couldn't load notifications
								</p>
								<Button
									variant="gray"
									size="sm"
									onClick={() => notifications.refetch()}
									spinner={notifications.isFetching}
									disabled={notifications.isFetching}
								>
									Try again
								</Button>
							</div>
						) : filteredNotifications?.length === 0 ? (
							<div className="flex flex-col gap-1.5 justify-center items-center px-6 min-h-[240px] text-center">
								<Icon icon={BellOff} size={20} className="mb-1 text-fg-3" />
								<p className="font-medium text-ui text-fg-1">
									{unreadOnly
										? "No unread notifications"
										: EMPTY_COPY[activeFilter]}
								</p>
								{activeFilter === "all" && !unreadOnly && (
									<p className="text-caption text-fg-2 max-w-[240px]">
										Comments, replies and reactions on your Caps show up here.
									</p>
								)}
							</div>
						) : (
							groupedNotifications.map((group, groupIndex) => (
								<section
									key={group.label}
									aria-label={group.label}
									className={clsx(
										"flex flex-col shrink-0",
										groupIndex > 0 && "mt-1 pt-1 border-t border-app-line",
									)}
								>
									{groupedNotifications.length > 1 && (
										<p className="px-4 pt-2 pb-1 font-medium text-caption text-fg-3">
											{group.label}
										</p>
									)}
									{group.items.map((notification) => (
										<NotificationItem
											key={notification.id}
											notification={notification}
											isUnread={unread.has(notification.id)}
										/>
									))}
								</section>
							))
						)}
					</div>

					<NotificationFooter onClose={onClose} />
				</motion.div>
			</>
		);
	},
);

export default Notifications;
