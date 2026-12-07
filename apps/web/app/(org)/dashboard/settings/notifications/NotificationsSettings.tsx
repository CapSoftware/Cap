"use client";

import { Switch } from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState } from "react";
import { toast } from "sonner";
import { updatePreferences } from "@/actions/notifications/update-preferences";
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
		description: "Email and in app when someone comments on your Caps.",
	},
	{
		key: "pauseReplies",
		title: "Replies",
		description: "In app when someone replies to your comment.",
	},
	{
		key: "pauseViews",
		title: "Views",
		description: "In app when someone signed in watches your Cap.",
	},
	{
		key: "pauseAnonViews",
		title: "Anonymous views",
		description: "In app when someone not signed in watches your Cap.",
	},
	{
		key: "pauseReactions",
		title: "Reactions",
		description: "In app when someone reacts to your Cap.",
	},
];

const SAVED_VISIBLE_MS = 1500;

export const NotificationsSettings = () => {
	const { userPreferences } = useDashboardContext();
	const idPrefix = useId();
	const [preferences, setPreferences] = useState<NotificationPreferences>(
		() => ({
			...DEFAULT_PREFERENCES,
			...(userPreferences?.notifications ?? {}),
		}),
	);
	// Saves run one at a time and each sends the latest state, so a slow
	// request can never land after a newer one and undo it.
	const latest = useRef(preferences);
	const [savedAt, setSavedAt] = useState(0);

	const flip = (key: keyof NotificationPreferences) => {
		const next = { ...latest.current, [key]: !latest.current[key] };
		latest.current = next;
		setPreferences(next);
	};

	const { mutate } = useMutation({
		scope: { id: "notification-preferences" },
		mutationFn: (_key: keyof NotificationPreferences) =>
			updatePreferences({ notifications: latest.current }),
		onSuccess: () => setSavedAt(Date.now()),
		onError: (_error, key) => {
			flip(key);
			toast.error("Couldn't update notification preferences");
		},
	});

	useEffect(() => {
		if (!savedAt) return;
		const timer = setTimeout(() => setSavedAt(0), SAVED_VISIBLE_MS);
		return () => clearTimeout(timer);
	}, [savedAt]);

	const toggle = (key: keyof NotificationPreferences) => {
		flip(key);
		mutate(key);
	};

	return (
		<div className="mx-auto w-full max-w-4xl">
			<SettingsSection
				title="Notify me about"
				action={
					<span className="text-caption text-fg-2" aria-live="polite">
						{savedAt ? "Saved" : ""}
					</span>
				}
			>
				<SettingsCard>
					{NOTIFICATION_TYPES.map(({ key, title, description }) => {
						const id = `${idPrefix}-${key}`;
						return (
							<SettingsRow
								key={key}
								title={
									<label htmlFor={id} className="cursor-pointer">
										{title}
									</label>
								}
								description={<span id={`${id}-desc`}>{description}</span>}
								control={
									<Switch
										id={id}
										className="hit"
										checked={!preferences[key]}
										onCheckedChange={() => toggle(key)}
										aria-describedby={`${id}-desc`}
									/>
								}
							/>
						);
					})}
				</SettingsCard>
			</SettingsSection>
		</div>
	);
};
