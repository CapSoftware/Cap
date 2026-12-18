import { toast } from "sonner";

export function showNotificationReadError(error: unknown) {
	console.error("Error marking notifications as read", error);
	toast.error("Couldn't mark notifications as read", {
		id: "notification-read-error",
	});
}
