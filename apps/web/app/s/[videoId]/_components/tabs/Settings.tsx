"use client";

import { Switch } from "@cap/ui";
import { useState } from "react";

interface SettingOption {
	id: string;
	label: string;
	description?: string;
	enabled: boolean;
}

export const Settings = () => {
	const [settings, setSettings] = useState<SettingOption[]>([
		{
			id: "allow_comments",
			label: "Allow comments",
			description: "Define what viewers can see and do.",
			enabled: true,
		},
		{
			id: "allow_anonymous_comments",
			label: "Allow anonymous comments",
			enabled: false,
		},
		{
			id: "enable_transcript",
			label: "Enable transcript",
			enabled: true,
		},
		{
			id: "enable_download",
			label: "Enable download",
			enabled: true,
		},
	]);

	const toggleSetting = (id: string) => {
		setSettings((prev) =>
			prev.map((setting) =>
				setting.id === id ? { ...setting, enabled: !setting.enabled } : setting,
			),
		);
	};

	return (
		<div className="flex flex-col h-full">
			<div className="p-4 border-b border-app-line">
				<h3 className="text-title-sm font-medium text-fg-1">Settings</h3>
			</div>
			<div className="overflow-y-auto flex-1">
				<div className="p-4 space-y-6">
					{settings.map((setting) => (
						<div key={setting.id} className="flex justify-between items-center">
							<div className="flex-1">
								<div className="flex justify-between items-center">
									<div>
										<h4 className="text-ui font-medium text-fg-1">
											{setting.label}
										</h4>
										{setting.description && (
											<p className="text-caption text-fg-2">
												{setting.description}
											</p>
										)}
									</div>
									<Switch
										checked={setting.enabled}
										onCheckedChange={() => toggleSetting(setting.id)}
									/>
								</div>
							</div>
						</div>
					))}
				</div>
			</div>
		</div>
	);
};
