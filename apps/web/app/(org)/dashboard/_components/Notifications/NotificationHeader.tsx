import { useMutation } from "@tanstack/react-query";
import clsx from "clsx";
import { CheckCheck, X } from "lucide-react";
import { markAsRead } from "@/actions/notifications/mark-as-read";
import { Icon } from "@/components/app-ui/icon";
import { showNotificationReadError } from "./read-error";

export const NotificationHeader = ({
	unreadCount,
	unreadOnly,
	onUnreadOnlyChange,
	onMarkedRead,
	onClose,
}: {
	unreadCount: number;
	unreadOnly: boolean;
	onUnreadOnlyChange: (next: boolean) => void;
	onMarkedRead: () => void;
	onClose?: () => void;
}) => {
	const mutation = useMutation({
		mutationFn: () => markAsRead(),
		onSuccess: onMarkedRead,
		onError: showNotificationReadError,
	});

	return (
		<div className="flex items-center gap-1 pl-4 pr-1 pt-2 shrink-0 lg:pr-2 lg:pt-3">
			<h2 className="mr-auto font-medium text-title-sm text-fg-1">
				Notifications
			</h2>
			<button
				type="button"
				aria-pressed={unreadOnly}
				onClick={() => onUnreadOnlyChange(!unreadOnly)}
				className={clsx(
					"inline-flex gap-1.5 items-center px-2 h-8 font-medium rounded-md transition-colors duration-150 text-ui ease-snap focus-ring [@media(pointer:coarse)]:h-11",
					unreadOnly
						? "bg-app-accent-soft text-app-accent-text"
						: "text-fg-2 hover:bg-app-hover hover:text-fg-1",
				)}
			>
				Unread
				{unreadCount > 0 && (
					<span className="tabular-nums text-micro opacity-80">
						{unreadCount > 99 ? "99+" : unreadCount}
					</span>
				)}
			</button>
			<button
				type="button"
				onClick={() => mutation.mutate()}
				disabled={mutation.isPending || unreadCount === 0}
				className="inline-flex gap-1.5 items-center px-2 h-8 font-medium rounded-md transition-colors duration-150 text-ui text-fg-2 ease-snap hover:bg-app-hover hover:text-fg-1 focus-ring [@media(pointer:coarse)]:h-11 disabled:opacity-50 disabled:pointer-events-none"
			>
				<Icon icon={CheckCheck} size={14} />
				Mark all read
			</button>
			{onClose && (
				<button
					type="button"
					aria-label="Close notifications"
					className="inline-flex items-center justify-center rounded-full shrink-0 size-11 text-fg-2 hover:text-fg-1 hover:bg-app-hover focus-ring lg:hidden"
					onClick={onClose}
				>
					<Icon icon={X} size={16} />
				</button>
			)}
		</div>
	);
};
