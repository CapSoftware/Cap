import {
	SettingsCard,
	SettingsSection,
} from "../organization/_components/settings-ui";

const ROWS = ["comments", "replies", "views", "anonViews", "reactions"];
const fill = "bg-app-sunken motion-safe:animate-pulse";
const bar = `rounded ${fill}`;

export default function Loading() {
	return (
		<output aria-busy="true" className="block mx-auto w-full max-w-4xl">
			<span className="sr-only">Loading notification settings</span>
			<SettingsSection title="Notify me about">
				<SettingsCard>
					{ROWS.map((row) => (
						<div
							key={row}
							aria-hidden="true"
							className="flex gap-4 justify-between items-center px-4 py-4 sm:px-5"
						>
							<div className="flex flex-col flex-1 gap-2 min-w-0">
								<div className={`h-4 w-24 ${bar}`} />
								<div className={`h-3.5 w-72 max-w-full ${bar}`} />
							</div>
							<div className={`h-5 w-[34px] shrink-0 rounded-full ${fill}`} />
						</div>
					))}
				</SettingsCard>
			</SettingsSection>
		</output>
	);
}
