"use client";

import { Switch } from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { toast } from "sonner";
import { updatePreferences } from "@/actions/notifications/update-preferences";
import { isSlackFirstViewPaused } from "@/lib/notification-preferences";
import { useDashboardContext } from "../../Contexts";
import {
	SettingsCard,
	SettingsRow,
	SettingsSection,
} from "../organization/_components/settings-ui";

type NotificationPreferences = {
	pauseComments: boolean;
	pauseReplies: boolean;
	pauseViews: boolean;
	pauseReactions: boolean;
	pauseAnonViews: boolean;
	pauseSlackFirstView?: boolean;
};

const DEFAULT_PREFERENCES: NotificationPreferences = {
	pauseComments: false,
	pauseReplies: false,
	pauseViews: false,
	pauseReactions: false,
	pauseAnonViews: false,
};

const NOTIFICATION_TYPES: {
	key: keyof NotificationPreferences;
	title: string;
	description: string;
}[] = [
	{
		key: "pauseComments",
		title: "Comments",
		description:
			"Email and in-app alert when someone comments on one of your Caps.",
	},
	{
		key: "pauseReplies",
		title: "Replies",
		description: "In-app alert when someone replies to a comment you left.",
	},
	{
		key: "pauseViews",
		title: "Views",
		description: "Alert when a signed-in viewer watches one of your Caps.",
	},
	{
		key: "pauseAnonViews",
		title: "Anonymous views",
		description: "Alert when an anonymous viewer watches one of your Caps.",
	},
	{
		key: "pauseSlackFirstView",
		title: "First view in Slack",
		description:
			"Slack message when one of your Caps gets its first view. Off while a view alert is paused, until you change it.",
	},
	{
		key: "pauseReactions",
		title: "Reactions",
		description: "In-app alert when someone reacts to one of your Caps.",
	},
];

export const NotificationsSettings = ({
	slackMessagesEnabled,
}: {
	slackMessagesEnabled: boolean;
}) => {
	const router = useRouter();
	const { userPreferences } = useDashboardContext();
	const [preferences, setPreferences] = useState<NotificationPreferences>(
		() => ({
			...DEFAULT_PREFERENCES,
			...(userPreferences?.notifications ?? {}),
		}),
	);

	const { mutate } = useMutation({
		mutationFn: (next: NotificationPreferences) =>
			updatePreferences({ notifications: next }),
		onSuccess: () => router.refresh(),
		onError: () => toast.error("Failed to update notification preferences"),
	});

	const isPaused = (key: keyof NotificationPreferences) =>
		key === "pauseSlackFirstView"
			? isSlackFirstViewPaused(preferences)
			: preferences[key] === true;

	const toggle = (key: keyof NotificationPreferences) => {
		const previous = preferences;
		const next = { ...preferences, [key]: !isPaused(key) };
		setPreferences(next);
		mutate(next, { onError: () => setPreferences(previous) });
	};

	const notificationTypes = slackMessagesEnabled
		? NOTIFICATION_TYPES
		: NOTIFICATION_TYPES.filter(({ key }) => key !== "pauseSlackFirstView");

	return (
		<div className="mx-auto w-full max-w-4xl">
			<SettingsSection title="Notify me about">
				<SettingsCard>
					{notificationTypes.map(({ key, title, description }) => (
						<SettingsRow
							key={key}
							title={title}
							description={description}
							control={
								<Switch
									checked={!isPaused(key)}
									onCheckedChange={() => toggle(key)}
									aria-label={`${title} notifications`}
								/>
							}
						/>
					))}
				</SettingsCard>
			</SettingsSection>
		</div>
	);
};
