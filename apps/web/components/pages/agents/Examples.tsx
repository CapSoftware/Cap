"use client";

import { classNames } from "@cap/utils/helpers";
import {
	ChartNoAxesColumn,
	Import,
	MessageSquare,
	ScrollText,
	Search,
	Video,
} from "lucide-react";
import Link from "next/link";
import type { ReactNode } from "react";
import { trackEvent } from "@/app/utils/analytics";
import {
	DetailIcon,
	Em,
	Section,
	SectionHead,
	TONES,
} from "@/components/pages/HomeTwo/showcase/layout";
import { MONO } from "@/components/pages/HomeTwo/theme";
import { ANCHORS, type ExampleKey, examples } from "./content";
import { CopyLabelButton } from "./copy";
import { Tokens } from "./tokens";

const ICONS: Record<ExampleKey, ReactNode> = {
	record: <Video />,
	summarize: <ScrollText />,
	search: <Search />,
	comment: <MessageSquare />,
	analytics: <ChartNoAxesColumn />,
	import: <Import />,
};

export const Examples = () => (
	<Section anchor={ANCHORS.examples} tone={TONES.agents} className="!pt-0">
		<SectionHead title="Then just ask">
			Everything Cap does works from your agent:{" "}
			<Em>
				recording, sharing, transcripts, comments, folders, members and
				analytics
			</Em>
			. It asks before anything changes. Team workspaces come with every plan,
			and{" "}
			<Link
				href="/pricing#pro"
				className="underline decoration-[rgba(17,17,17,0.3)] underline-offset-[5px] transition-colors duration-200 hover:decoration-[#111111]"
			>
				Cap Pro
			</Link>{" "}
			is priced per user, with seats assigned to members of your organization.
		</SectionHead>

		<ul className="mt-14 grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
			{examples.map((example) => (
				<li
					key={example.key}
					className="flex flex-col rounded-[22px] bg-white p-6 shadow-[0_0_0_1px_rgba(17,17,17,0.06),0_1px_2px_rgba(17,17,17,0.03)]"
				>
					<div className="flex items-center gap-3">
						<DetailIcon className="">{ICONS[example.key]}</DetailIcon>
						<h3 className="text-[16px] font-medium tracking-[-0.01em] text-[#111111]">
							{example.title}
						</h3>
					</div>
					<p className="mt-5 flex-1 text-[17px] leading-[1.45] tracking-[-0.015em] text-[#111111]">
						“{example.prompt}”
					</p>
					<code
						className={classNames(
							MONO,
							"mt-5 block break-words rounded-[10px] bg-[#F4F6F9] px-3 py-2 text-[12px] leading-[1.55] text-[rgba(17,17,17,0.6)]",
						)}
					>
						<Tokens text={example.command} />
					</code>
					<CopyLabelButton
						text={example.prompt}
						copiedLabel="Copied"
						onCopy={() =>
							trackEvent("agents_prompt_copied", {
								source_page: "agents_examples",
								cta_location: "example",
								variant: example.key,
							})
						}
						className="mt-4 inline-flex h-9 items-center justify-center self-start rounded-full px-3 text-[13.5px] font-medium text-[rgba(17,17,17,0.7)] shadow-[inset_0_0_0_1px_rgba(17,17,17,0.1)] transition-colors duration-200 hover:bg-[#111111] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111] focus-visible:ring-offset-2"
					>
						Copy prompt
					</CopyLabelButton>
				</li>
			))}
		</ul>
	</Section>
);
