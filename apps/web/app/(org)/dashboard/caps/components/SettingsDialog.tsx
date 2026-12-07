import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Switch,
} from "@cap/ui";
import type { SpaceRuleSource, ViewerSettingKey } from "@cap/web-backend";
import type { Video } from "@cap/web-domain";
import clsx from "clsx";
import { Settings } from "lucide-react";
import { useCallback, useEffect, useId, useState } from "react";
import { toast } from "sonner";
import { updateVideoSettings } from "@/actions/videos/settings";
import type { CurrentUser } from "@/app/Layout/AuthContext";
import { Icon } from "@/components/app-ui/icon";
import { DEFAULT_PLAYBACK_SPEED, PLAYBACK_SPEEDS } from "@/lib/playback-speed";
import { useDashboardContext } from "../../Contexts";
import type { OrganizationSettings } from "../../dashboard-data";
import { ProChip } from "../../settings/organization/_components/settings-ui";

interface SettingsDialogProps {
	isOpen: boolean;
	onClose: () => void;
	capId: Video.VideoId;
	settingsData?: OrganizationSettings;
	inheritedSpaceSettings?: Partial<Record<ViewerSettingKey, SpaceRuleSource[]>>;
	user?: CurrentUser | null;
	organizationSettings?: OrganizationSettings | null;
	onSaved?: () => void;
	isScreenshot?: boolean;
}

type SettingKey = ViewerSettingKey | "disableDownloads";

const options: {
	label: string;
	value: SettingKey;
	description: string;
	pro?: boolean;
}[] = [
	{
		label: "Comments",
		value: "disableComments",
		description: "Viewers can comment",
	},
	{
		label: "Summary",
		value: "disableSummary",
		description: "Made from the transcript",
		pro: true,
	},
	{
		label: "Captions",
		value: "disableCaptions",
		description: "Viewers can turn on captions",
	},
	{
		label: "Chapters",
		value: "disableChapters",
		description: "Made from the transcript",
		pro: true,
	},
	{
		label: "Reactions",
		value: "disableReactions",
		description: "Viewers can react",
	},
	{
		label: "Transcript",
		value: "disableTranscript",
		description: "Needed for summary and chapters",
		pro: true,
	},
	{
		label: "Downloads",
		value: "disableDownloads",
		description: "Viewers can download the video",
	},
];

const SCREENSHOT_SETTINGS: ReadonlySet<SettingKey> = new Set([
	"disableComments",
	"disableReactions",
	"disableDownloads",
]);

export const SettingsDialog = ({
	isOpen,
	onClose,
	capId,
	settingsData,
	inheritedSpaceSettings,
	user: propUser,
	organizationSettings: propOrganizationSettings,
	onSaved,
	isScreenshot = false,
}: SettingsDialogProps) => {
	const contextData = useDashboardContext();
	const user = propUser ?? contextData.user;
	const organizationSettings =
		propOrganizationSettings ?? contextData.organizationSettings;
	const [saveLoading, setSaveLoading] = useState(false);
	const idPrefix = useId();
	const buildSettings = useCallback(
		(data?: OrganizationSettings): OrganizationSettings => ({
			disableComments: data?.disableComments,
			disableSummary: data?.disableSummary,
			disableCaptions: data?.disableCaptions,
			disableChapters: data?.disableChapters,
			disableReactions: data?.disableReactions,
			disableTranscript: data?.disableTranscript,
			disableDownloads: data?.disableDownloads,
			defaultPlaybackSpeed: data?.defaultPlaybackSpeed,
		}),
		[],
	);

	const [settings, setSettings] = useState<OrganizationSettings>(
		buildSettings(settingsData),
	);

	useEffect(() => {
		if (isOpen) {
			setSettings(buildSettings(settingsData));
		}
	}, [buildSettings, isOpen, settingsData]);

	const saveHandler = async () => {
		if (!settings) return;
		setSaveLoading(true);
		try {
			const payload = Object.fromEntries(
				Object.entries(settings).filter(([, v]) => v !== undefined),
			) as Partial<OrganizationSettings>;
			await updateVideoSettings(capId, payload);
			toast.success("Settings saved");
			onClose();
			onSaved?.();
		} catch (error) {
			console.error("Error updating video settings:", error);
			toast.error("Couldn't save settings");
		} finally {
			setSaveLoading(false);
		}
	};

	const toggleSettingHandler = useCallback(
		(value: SettingKey) => {
			setSettings((prev) => {
				const key = value;
				const currentValue = prev?.[key];
				const orgValue = organizationSettings?.[key] ?? false;

				const newValue = currentValue === undefined ? !orgValue : !currentValue;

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
		},
		[organizationSettings],
	);

	const getInheritedSources = (key: SettingKey) =>
		key === "disableDownloads" ? undefined : inheritedSpaceSettings?.[key];

	// Downloads turned off for the organization stay off on every cap.
	const isLockedByOrganization = (key: SettingKey) =>
		key === "disableDownloads" &&
		organizationSettings?.disableDownloads === true;

	const getEffectiveValue = (key: SettingKey) => {
		const inheritedSources = getInheritedSources(key);
		if (inheritedSources && inheritedSources.length > 0) return true;
		if (isLockedByOrganization(key)) return true;
		const videoValue = settings?.[key];
		const orgValue = organizationSettings?.[key] ?? false;
		return videoValue !== undefined || videoValue === true
			? videoValue
			: orgValue;
	};

	const getInheritedLabel = (key: SettingKey) => {
		const sources = getInheritedSources(key);
		if (!sources || sources.length === 0) return null;
		if (sources.length === 1) return `Required by ${sources[0]?.name}`;
		return `Required by ${sources.length} spaces`;
	};

	// A note only when this Cap differs from the team, so an override is
	// visible without labelling every row.
	const getNote = (key: SettingKey) => {
		const inherited = getInheritedLabel(key);
		if (inherited) return inherited;
		if (isLockedByOrganization(key)) return "Turned off for your team";
		const videoValue = settings?.[key];
		const orgValue = organizationSettings?.[key] ?? false;
		if (videoValue === undefined || videoValue === orgValue) return null;
		return `Team default: ${orgValue ? "off" : "on"}`;
	};

	const handleSpeedChange = (speed: number) =>
		setSettings((prev) => ({ ...prev, defaultPlaybackSpeed: speed }));

	const videoSpeed = settings?.defaultPlaybackSpeed;
	const orgSpeed = organizationSettings?.defaultPlaybackSpeed;
	const selectedSpeed = videoSpeed ?? orgSpeed ?? DEFAULT_PLAYBACK_SPEED;
	const teamSpeed = orgSpeed ?? DEFAULT_PLAYBACK_SPEED;
	const speedDiffers = videoSpeed !== undefined && videoSpeed !== teamSpeed;
	const speedLabelId = `${idPrefix}-speed`;
	const shownOptions = isScreenshot
		? options.filter((option) => SCREENSHOT_SETTINGS.has(option.value))
		: options;

	return (
		<Dialog open={isOpen} onOpenChange={onClose}>
			<DialogContent className="flex overflow-hidden flex-col max-w-lg max-h-[calc(100dvh-32px)]">
				<DialogHeader
					className="shrink-0"
					description={
						isScreenshot
							? "What viewers can see and do on this screenshot"
							: "What viewers can see and do on this Cap"
					}
					icon={<Icon icon={Settings} size={16} />}
				>
					<DialogTitle>Settings</DialogTitle>
				</DialogHeader>
				<div className="overflow-y-auto flex-1 px-5 min-h-0 custom-scroll">
					<ul className="divide-y divide-app-line">
						{shownOptions.map((option) => {
							const key = option.value;
							const id = `${idPrefix}-${key}`;
							const effectiveValue = getEffectiveValue(key);
							const inheritedLabel = getInheritedLabel(key);
							const note = getNote(key);
							const disabled =
								Boolean(inheritedLabel) ||
								isLockedByOrganization(key) ||
								(option.pro && !user?.isPro) ||
								((key === "disableSummary" || key === "disableChapters") &&
									getEffectiveValue("disableTranscript"));
							return (
								<li key={key}>
									<label
										htmlFor={id}
										className={clsx(
											"flex gap-4 justify-between items-center py-3",
											disabled ? "cursor-default" : "cursor-pointer",
										)}
									>
										<span className="flex flex-col gap-0.5 min-w-0">
											<span className="flex flex-wrap gap-1.5 items-center">
												<span id={`${id}-label`} className="text-ui text-fg-1">
													{option.label}
												</span>
												{option.pro && !user?.isPro && <ProChip />}
											</span>
											<span
												id={`${id}-desc`}
												className="text-caption text-fg-2"
											>
												{isScreenshot && key === "disableDownloads"
													? "Viewers can download the image"
													: option.description}
												{note && (
													<>
														<span aria-hidden className="text-fg-3">
															{" · "}
														</span>
														{note}
													</>
												)}
											</span>
										</span>
										<Switch
											id={id}
											aria-labelledby={`${id}-label`}
											aria-describedby={`${id}-desc`}
											disabled={disabled}
											onCheckedChange={() => toggleSettingHandler(key)}
											checked={!effectiveValue}
										/>
									</label>
								</li>
							);
						})}
						{!isScreenshot && (
							<li className="flex flex-col gap-3 py-4">
								<span className="flex flex-col gap-0.5">
									<span id={speedLabelId} className="text-ui text-fg-1">
										Playback speed
									</span>
									<span className="text-caption text-fg-2">
										The speed this Cap starts at. Viewers can still change it.
										{speedDiffers && (
											<>
												<span aria-hidden className="text-fg-3">
													{" · "}
												</span>
												{`Team default: ${teamSpeed}×`}
											</>
										)}
									</span>
								</span>
								<fieldset
									aria-labelledby={speedLabelId}
									className="min-w-0 flex flex-wrap gap-1 items-center p-1 rounded-lg w-fit bg-gray-a3"
								>
									{PLAYBACK_SPEEDS.map((speed) => {
										const selected = selectedSpeed === speed;
										return (
											<button
												key={speed}
												type="button"
												onClick={() => handleSpeedChange(speed)}
												aria-pressed={selected}
												className={clsx(
													"px-2 h-8 font-medium rounded-md transition-colors duration-150 ease-snap min-w-11 text-ui tabular-nums focus-ring [@media(pointer:coarse)]:h-10",
													selected
														? "bg-app-surface text-fg-1 shadow-app-xs dark:bg-gray-a5"
														: "text-fg-2 hover:text-fg-1",
												)}
											>
												{speed}×
											</button>
										);
									})}
								</fieldset>
							</li>
						)}
					</ul>
				</div>
				<DialogFooter className="shrink-0">
					<Button
						variant="gray"
						size="sm"
						onClick={onClose}
						disabled={saveLoading}
					>
						Cancel
					</Button>
					<Button
						variant="primary"
						size="sm"
						onClick={saveHandler}
						spinner={saveLoading}
						disabled={saveLoading}
						aria-busy={saveLoading || undefined}
					>
						{saveLoading ? "Saving…" : "Save"}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
};
