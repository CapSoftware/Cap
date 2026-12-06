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

type NotificationItemProps = {
	notification: APINotification;
	className?: string;
};

type NotificationType = APINotification["type"];

const descriptionMap: Record<NotificationType, string> = {
	comment: `commented on your video`,
	reply: `replied to your comment`,
	view: `viewed your video`,
	reaction: `reacted to your video`,
	anon_view: `viewed your video`,
};

export const NotificationItem = ({
	notification,
	className,
}: NotificationItemProps) => {
	const link = getLink(notification);

	const markAsReadHandler = async () => {
		try {
			await markAsRead(notification.id);
		} catch (error) {
			console.error("Error marking notification as read:", error);
		}
	};

	const isAnonView = notification.type === "anon_view";
	const displayName =
		notification.type === "anon_view"
			? notification.anonName
			: notification.author.name;

	return (
		<Link
			href={link}
			onClick={markAsReadHandler}
			className={clsx(
				"flex gap-3 px-4 py-3 min-h-fit transition-colors duration-150 cursor-pointer hover:bg-app-hover focus-visible:outline-none focus-visible:bg-app-hover",
				className,
			)}
		>
			<div className="relative flex-shrink-0">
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
				{notification.readAt === null && (
					<div className="absolute -top-0.5 -right-0.5 size-2.5 rounded-full bg-app-accent ring-2 ring-app-raised" />
				)}
			</div>

			<div className="flex flex-col flex-1 gap-0.5 justify-center min-w-0">
				<p className="min-w-0 truncate text-ui text-fg-2">
					<span className="font-medium text-fg-1">{displayName}</span>{" "}
					{descriptionMap[notification.type]}
				</p>

				{isAnonView && notification.location && (
					<p className="text-caption text-fg-2">{notification.location}</p>
				)}
				{(notification.type === "comment" || notification.type === "reply") && (
					<p className="my-1 pl-2.5 border-l-2 border-app-line-strong text-body text-fg-1 line-clamp-2">
						{notification.comment.content}
					</p>
				)}
				<p className="text-caption text-fg-3">
					{formatFromNow(new Date(notification.createdAt))}
				</p>
			</div>

			<div className="flex flex-shrink-0 items-start pt-0.5 text-fg-3">
				{notification.type === "comment" && (
					<Icon icon={MessageCircle} size={14} />
				)}
				{notification.type === "reply" && <Icon icon={Reply} size={14} />}
				{(notification.type === "view" ||
					notification.type === "anon_view") && <Icon icon={Eye} size={14} />}
				{notification.type === "reaction" && (
					<span className="text-lg leading-none font-emoji">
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
