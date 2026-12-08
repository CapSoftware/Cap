import { serverEnv } from "@cap/env";
import type { Metadata } from "next";
import { NotificationsSettings } from "./NotificationsSettings";

export const metadata: Metadata = {
	title: "Notification Settings — Cap",
};

export default function NotificationsSettingsPage() {
	return (
		<NotificationsSettings
			slackMessagesEnabled={serverEnv().SLACK_MESSAGES_ENABLED}
		/>
	);
}
