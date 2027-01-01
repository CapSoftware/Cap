import Link from "next/link";
import {
	Panel,
	Section,
	SectionHead,
	TONES,
} from "@/components/pages/HomeTwo/showcase/layout";
import { BODY_TEXT } from "@/components/pages/HomeTwo/theme";

const steps = [
	{
		name: "Choose a mode",
		text: "Sign in and pick Instant mode. It uploads while you record, so the share link is ready the moment you stop. Studio mode records to your computer and opens the editor instead.",
	},
	{
		name: "Pick what to record",
		text: "Choose Display, Window or Area. Pick your mic in the picker that reads No microphone, and turn on System audio to include the sound your computer plays.",
	},
	{
		name: "Record and share",
		text: "Click Start recording, then Stop recording when you are done. Viewers can leave timestamped comments, replies and emoji reactions on the link.",
	},
] as const;

export const RecordYourself = () => (
	<Section tone={TONES.agents} className="!pt-0">
		<SectionHead title="Record your own screen on Mac, Windows or Linux">
			Cap Desktop is a native screen recorder for macOS, Windows and Linux, for
			the times you want to record by hand. On Windows it runs on 64-bit Windows
			10 version 1903 or later, including Windows 11.
		</SectionHead>

		<Panel tone={TONES.agents} className="mt-14">
			<ol className="grid md:grid-cols-3">
				{steps.map((step) => (
					<li
						key={step.name}
						className="flex flex-col border-[#E3E8EE] p-6 max-md:border-t max-md:first:border-t-0 md:border-l md:first:border-l-0 lg:p-8"
					>
						<h3 className="text-[19px] font-normal leading-[1.15] tracking-[-0.02em] text-[#111111]">
							{step.name}
						</h3>
						<p
							className={`${BODY_TEXT} mt-2 text-[15px] leading-[1.5] text-[rgba(17,17,17,0.64)]`}
						>
							{step.text}
						</p>
					</li>
				))}
			</ol>
		</Panel>

		<p
			className={`${BODY_TEXT} mx-auto mt-10 max-w-[600px] text-balance text-center text-[17px] leading-[1.5] text-[rgba(17,17,17,0.64)] sm:text-[18px]`}
		>
			Cap Desktop is free for personal use. For work, commercial use is covered
			by a Desktop License or{" "}
			<Link
				href="/pricing#pro"
				className="underline decoration-[rgba(17,17,17,0.3)] underline-offset-[5px] transition-colors duration-200 hover:decoration-[#111111]"
			>
				Cap Pro
			</Link>
			, which is priced per user. If your team is moving from Loom, organization
			admins and owners can bulk import Loom videos for members from a CSV file.
		</p>
	</Section>
);
