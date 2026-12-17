import type { Notification as APINotification } from "@cap/web-api-contract";
import type { ImageUpload } from "@cap/web-domain";
import clsx from "clsx";
import { Eye, MessageCircle, Reply } from "lucide-react";
import Link from "next/link";
import { markAsRead } from "@/actions/notifications/mark-as-read";
import { AnimalAvatar } from "@/components/AnimalAvatar";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { formatFromNow } from "@/lib/date-format";
import { showNotificationReadError } from "./read-error";

// The API adds the Cap's title after contract parsing; null once the Cap is
// deleted.
export type NotificationWithVideo = APINotification & {
	videoName: string | null;
};

type NotificationItemProps = {
	notification: NotificationWithVideo;
	isUnread: boolean;
	className?: string;
};

type NotificationType = APINotification["type"];

const verbMap: Record<NotificationType, string> = {
	comment: "commented on",
	reply: "replied to your comment on",
	view: "viewed",
	reaction: "reacted to",
	anon_view: "viewed",
};

export const NotificationItem = ({
	notification,
	isUnread,
	className,
}: NotificationItemProps) => {
	const link = getLink(notification);

	const markAsReadHandler = async () => {
		if (!isUnread) return;
		try {
			await markAsRead(notification.id);
		} catch (error) {
			showNotificationReadError(error);
		}
	};

	const isAnonView = notification.type === "anon_view";
	const displayName =
		notification.type === "anon_view"
			? notification.anonName
			: notification.author.name;
	const location =
		notification.type === "anon_view" ? notification.location : null;
	const createdAt = new Date(notification.createdAt);

	return (
		<Link
			href={link}
			prefetch={false}
			onClick={markAsReadHandler}
			className={clsx(
				"flex shrink-0 gap-3 px-4 py-3 min-h-fit [@media(pointer:coarse)]:min-h-11 transition-colors duration-150 cursor-pointer hover:bg-app-hover focus-visible:outline-none focus-visible:bg-app-hover focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)]",
				isUnread &&
					"bg-[color-mix(in_oklab,var(--app-accent-soft)_18%,transparent)]",
				className,
			)}
		>
			{isUnread && <span className="sr-only">Unread. </span>}
			<div className="relative flex-shrink-0" aria-hidden>
				{isAnonView ? (
					<AnimalAvatar
						name={displayName}
						className="relative flex-shrink-0 size-8"
					/>
				) : (
					<SignedImageUrl
						image={notification.author.avatar as ImageUpload.ImageUrl | null}
						name={displayName}
						className="relative flex-shrink-0 size-8"
						letterClass="text-caption"
					/>
				)}
				{isUnread && (
					<div className="absolute -top-0.5 -right-0.5 rounded-full size-2 bg-app-accent ring-2 ring-app-raised" />
				)}
			</div>

			<div className="flex flex-col flex-1 gap-0.5 justify-center min-w-0">
				<p className="min-w-0 break-words text-ui text-fg-2 line-clamp-2">
					<span className="inline-block max-w-[180px] truncate align-bottom font-medium text-fg-1">
						{displayName}
					</span>{" "}
					{verbMap[notification.type]}{" "}
					<span className="text-fg-1">
						{notification.videoName || "your Cap"}
					</span>
					{notification.type === "reaction" && (
						<span className="sr-only">, {notification.comment.content}</span>
					)}
				</p>

				{(notification.type === "comment" || notification.type === "reply") && (
					<p className="mt-1 pl-2 border-l-2 border-app-line text-ui text-fg-2 line-clamp-2 break-words [overflow-wrap:anywhere]">
						{notification.comment.content}
					</p>
				)}
				<p className="truncate text-caption text-fg-2">
					{location && <>{location} · </>}
					<time
						dateTime={createdAt.toISOString()}
						title={createdAt.toLocaleString()}
					>
						{formatFromNow(createdAt)}
					</time>
				</p>
			</div>

			<div
				className="flex flex-shrink-0 items-start pt-0.5 text-fg-3"
				aria-hidden
			>
				{notification.type === "comment" && (
					<Icon icon={MessageCircle} size={14} />
				)}
				{notification.type === "reply" && <Icon icon={Reply} size={14} />}
				{(notification.type === "view" ||
					notification.type === "anon_view") && <Icon icon={Eye} size={14} />}
				{notification.type === "reaction" && (
					<span className="text-[16px] leading-none font-emoji">
						{notification.comment.content}
					</span>
				)}
			</div>
		</Link>
	);
};

function getLink(notification: APINotification) {
	switch (notification.type) {
		case "reply":
			return `/s/${notification.videoId}/?reply=${notification.comment.id}`;
		case "comment":
		case "reaction":
			return `/s/${notification.videoId}/?comment=${notification.comment.id}`;
		case "view":
		case "anon_view":
			return `/s/${notification.videoId}`;
	}

	return `/s/${(notification as APINotification).videoId}`;
}
