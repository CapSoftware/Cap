import { useMutation } from "@tanstack/react-query";
import { CheckCheck } from "lucide-react";
import { toast } from "sonner";
import { markAsRead } from "@/actions/notifications/mark-as-read";
import { Icon } from "@/components/app-ui/icon";

export const NotificationHeader = ({
	unreadCount,
	onMarkedRead,
}: {
	unreadCount: number;
	onMarkedRead: () => void;
}) => {
	const mutation = useMutation({
		mutationFn: () => markAsRead(),
		onSuccess: onMarkedRead,
		onError: (error) => {
			console.error("Error marking notifications as read:", error);
			toast.error("Couldn't mark notifications as read");
		},
	});

	return (
		<div className="flex justify-between items-center px-4 pt-3 pb-1 shrink-0">
			<h2 className="font-medium text-title-sm text-fg-1">Notifications</h2>
			<button
				type="button"
				onClick={() => mutation.mutate()}
				disabled={mutation.isPending || unreadCount === 0}
				className="inline-flex gap-1.5 items-center px-2 -mr-2 h-8 font-medium rounded-md transition-colors duration-150 text-ui text-fg-2 ease-snap hover:bg-app-hover hover:text-fg-1 focus-ring [@media(pointer:coarse)]:h-10 disabled:opacity-50 disabled:pointer-events-none"
			>
				<Icon icon={CheckCheck} size={14} />
				Mark all read
			</button>
		</div>
	);
};
