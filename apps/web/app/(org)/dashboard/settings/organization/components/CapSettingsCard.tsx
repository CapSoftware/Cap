"use client";

import {
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectSeparator,
	SelectTrigger,
	SelectValue,
	Switch,
} from "@cap/ui";
import {
	AI_GENERATION_LANGUAGE_AUTO,
	AI_GENERATION_LANGUAGES,
	type AiGenerationLanguage,
	getAiGenerationLanguageName,
	isAiGenerationLanguage,
	type Organisation,
} from "@cap/web-domain";
import { useDebounce } from "@uidotdev/usehooks";
import clsx from "clsx";
import { Globe } from "lucide-react";
import { Fragment, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { updateOrganizationSettings } from "@/actions/organization/settings";
import { Icon } from "@/components/app-ui/icon";
import { DEFAULT_PLAYBACK_SPEED, PLAYBACK_SPEEDS } from "@/lib/playback-speed";
import { useDashboardContext } from "../../../Contexts";
import type { OrganizationSettings } from "../../../dashboard-data";
import {
	ProChip,
	SettingsCard,
	SettingsRow,
	SettingsSection,
} from "../_components/settings-ui";

const defaultSettings: OrganizationSettings = {
	disableComments: false,
	disableSummary: false,
	disableCaptions: false,
	disableChapters: false,
	disableReactions: false,
	disableTranscript: false,
	disableDownloads: false,
	hideShareableLinkCapLogo: false,
	shareableLinkUseOrganizationIcon: false,
	aiGenerationLanguage: AI_GENERATION_LANGUAGE_AUTO,
	defaultPlaybackSpeed: DEFAULT_PLAYBACK_SPEED,
};

type BooleanOrganizationSettingKey = Exclude<
	keyof OrganizationSettings,
	"aiGenerationLanguage"
>;

const options: Array<{
	label: string;
	value: BooleanOrganizationSettingKey;
	description: string;
	pro?: boolean;
}> = [
	{
		label: "Enable comments",
		value: "disableComments",
		description: "Viewers can comment.",
	},
	{
		label: "Enable summary",
		value: "disableSummary",
		description: "Shows an AI summary. Needs the transcript.",
		pro: true,
	},
	{
		label: "Enable captions",
		value: "disableCaptions",
		description: "Viewers can turn on captions.",
	},
	{
		label: "Enable chapters",
		value: "disableChapters",
		description: "Shows AI chapters. Needs the transcript.",
		pro: true,
	},
	{
		label: "Enable reactions",
		value: "disableReactions",
		description: "Viewers can react.",
	},
	{
		label: "Enable transcript",
		value: "disableTranscript",
		description: "Turning it off also turns off chapters and the summary.",
		pro: true,
	},
	{
		label: "Show Cap logo",
		value: "hideShareableLinkCapLogo",
		description: "Shows Cap branding at the top of share pages.",
		pro: true,
	},
	{
		label: "Enable downloads",
		value: "disableDownloads",
		description: "Viewers can download the video.",
	},
];

const languageOptions = Object.entries(AI_GENERATION_LANGUAGES) as [
	AiGenerationLanguage,
	string,
][];

const mergeSettings = (
	settings?: OrganizationSettings | null,
): OrganizationSettings => ({
	...defaultSettings,
	...(settings ?? {}),
	aiGenerationLanguage: isAiGenerationLanguage(settings?.aiGenerationLanguage)
		? settings.aiGenerationLanguage
		: AI_GENERATION_LANGUAGE_AUTO,
});

const CapSettingsCard = () => {
	const { activeOrganization } = useDashboardContext();
	const organizationId = activeOrganization?.organization.id;
	if (!organizationId) return null;
	return (
		<OrganizationCapSettings
			key={organizationId}
			organizationId={organizationId}
		/>
	);
};

const OrganizationCapSettings = ({
	organizationId,
}: {
	organizationId: Organisation.OrganisationId;
}) => {
	const { user, organizationSettings } = useDashboardContext();
	const initialSettings = mergeSettings(organizationSettings);
	const [settings, setSettings] =
		useState<OrganizationSettings>(initialSettings);

	const lastSavedSettings = useRef<OrganizationSettings>(initialSettings);

	const debouncedUpdateSettings = useDebounce(settings, 1000);
	const selectedLanguage =
		settings.aiGenerationLanguage ?? AI_GENERATION_LANGUAGE_AUTO;

	useEffect(() => {
		const next = mergeSettings(organizationSettings);
		setSettings(next);
		lastSavedSettings.current = next;
	}, [organizationSettings]);

	useEffect(() => {
		if (
			debouncedUpdateSettings &&
			debouncedUpdateSettings !== lastSavedSettings.current
		) {
			const handleUpdate = async () => {
				const changedKeys: Array<keyof OrganizationSettings> = [];
				for (const key of Object.keys(debouncedUpdateSettings) as Array<
					keyof OrganizationSettings
				>) {
					if (
						debouncedUpdateSettings[key] !== lastSavedSettings.current?.[key]
					) {
						changedKeys.push(key);
					}
				}

				if (changedKeys.length === 0) {
					return;
				}

				try {
					await updateOrganizationSettings(
						debouncedUpdateSettings,
						organizationId,
					);

					changedKeys.forEach((changedKey) => {
						if (changedKey === "aiGenerationLanguage") {
							const language =
								debouncedUpdateSettings.aiGenerationLanguage ??
								AI_GENERATION_LANGUAGE_AUTO;
							toast.success(
								`AI language set to ${getAiGenerationLanguageName(language)}`,
							);
							return;
						}

						if (changedKey === "defaultPlaybackSpeed") {
							toast.success(
								`Default playback speed set to ${
									debouncedUpdateSettings.defaultPlaybackSpeed ??
									DEFAULT_PLAYBACK_SPEED
								}×`,
							);
							return;
						}

						const option = options.find((opt) => opt.value === changedKey);
						if (changedKey === "hideShareableLinkCapLogo") {
							toast.success(
								debouncedUpdateSettings[changedKey]
									? "Cap logo hidden"
									: "Cap logo shown",
							);
						} else {
							const isDisabled = Boolean(debouncedUpdateSettings[changedKey]);
							const action = isDisabled ? "disabled" : "enabled";
							const label = option?.label.split(" ")[1] || changedKey;
							toast.success(
								`${label.charAt(0).toUpperCase()}${label.slice(1)} ${action}`,
							);
						}
					});

					lastSavedSettings.current = debouncedUpdateSettings;
				} catch (error) {
					console.error("Error updating organization settings:", error);
					toast.error("Failed to update settings");
					setSettings(mergeSettings(organizationSettings));
				}
			};

			handleUpdate();
		}
	}, [debouncedUpdateSettings, organizationSettings, organizationId]);

	const handleToggle = (key: BooleanOrganizationSettingKey) => {
		setSettings((prev) => {
			const newValue = !prev?.[key];

			if (key === "disableTranscript" && newValue === true) {
				return {
					...prev,
					[key]: newValue,
					disableSummary: true,
					disableChapters: true,
				};
			}

			return {
				...prev,
				[key]: newValue,
			};
		});
	};

	const handleSpeedChange = (speed: number) => {
		setSettings((prev) => ({
			...prev,
			defaultPlaybackSpeed: speed,
		}));
	};

	const selectedSpeed = settings.defaultPlaybackSpeed ?? DEFAULT_PLAYBACK_SPEED;

	const handleLanguageChange = (language: string) => {
		if (!isAiGenerationLanguage(language)) {
			return;
		}

		setSettings((prev) => ({
			...prev,
			aiGenerationLanguage: language,
		}));
	};

	return (
		<div className="flex flex-col gap-10">
			<SettingsSection title="Defaults for new caps">
				<SettingsCard>
					{options.map((option) => (
						<SettingsRow
							key={option.value}
							title={option.label}
							meta={option.pro && !user.isPro ? <ProChip /> : null}
							description={option.description}
							control={
								<Switch
									aria-label={option.label}
									disabled={
										(option.pro && !user.isPro) ||
										((option.value === "disableSummary" ||
											option.value === "disableChapters") &&
											settings?.disableTranscript)
									}
									onCheckedChange={() => {
										handleToggle(option.value);
									}}
									checked={!settings?.[option.value]}
								/>
							}
						/>
					))}
				</SettingsCard>
			</SettingsSection>

			<SettingsSection title="Playback and AI">
				<SettingsCard>
					<SettingsRow
						title="Default playback speed"
						description="The speed caps start playing at on share pages. Viewers can still change it."
						control={
							<fieldset
								aria-label="Default playback speed"
								className="min-w-0 flex flex-wrap gap-0.5 items-center p-0.5 rounded-lg bg-app-sunken"
							>
								{PLAYBACK_SPEEDS.map((speed) => (
									<button
										key={speed}
										type="button"
										onClick={() => handleSpeedChange(speed)}
										aria-pressed={selectedSpeed === speed}
										className={clsx(
											"px-2 h-8 font-medium tabular-nums rounded-md transition-colors duration-150 ease-snap min-w-10 text-ui focus-ring",
											selectedSpeed === speed
												? "bg-app-surface text-fg-1 shadow-app-xs"
												: "text-fg-2 hover:text-fg-1",
										)}
									>
										{speed}×
									</button>
								))}
							</fieldset>
						}
					/>
					<SettingsRow
						title="AI generation language"
						meta={user.isPro ? null : <ProChip />}
						description="The language for transcripts, titles, summaries and chapters."
						control={
							<SelectRoot
								value={selectedLanguage}
								onValueChange={handleLanguageChange}
								disabled={!user.isPro}
							>
								<SelectTrigger
									aria-label="AI generation language"
									className="w-full sm:w-60"
								>
									<span className="flex gap-1.5 items-center min-w-0">
										<Icon icon={Globe} className="size-3.5 text-fg-3" />
										<span className="truncate">
											<SelectValue />
										</span>
									</span>
								</SelectTrigger>
								<SelectContent>
									{languageOptions.map(([code, name], index) => (
										<Fragment key={code}>
											{index === 1 && <SelectSeparator />}
											<SelectItem value={code}>{name}</SelectItem>
										</Fragment>
									))}
								</SelectContent>
							</SelectRoot>
						}
					/>
				</SettingsCard>
			</SettingsSection>
		</div>
	);
};

export default CapSettingsCard;
