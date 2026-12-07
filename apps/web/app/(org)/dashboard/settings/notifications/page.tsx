import type { Metadata } from "next";
import { NotificationsSettings } from "./NotificationsSettings";

export const metadata: Metadata = {
	title: "Notification settings · Cap",
};

export default function NotificationsSettingsPage() {
	return <NotificationsSettings />;
}
