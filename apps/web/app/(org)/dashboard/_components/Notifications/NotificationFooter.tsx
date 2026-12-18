import { Settings } from "lucide-react";
import Link from "next/link";
import { Icon } from "@/components/app-ui/icon";

export const NotificationFooter = ({ onClose }: { onClose?: () => void }) => {
	return (
		<div className="flex justify-end px-2 py-1.5 border-t shrink-0 bg-app-bg border-app-line">
			<Link
				href="/dashboard/settings/notifications"
				onClick={onClose}
				className="inline-flex gap-1.5 items-center px-2 h-8 rounded-md transition-colors duration-150 text-caption text-fg-2 hover:bg-app-hover hover:text-fg-1 focus-ring [@media(pointer:coarse)]:h-10"
			>
				<Icon icon={Settings} size={14} />
				Notification settings
			</Link>
		</div>
	);
};
