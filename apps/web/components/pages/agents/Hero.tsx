"use client";

import { ArrowDown } from "lucide-react";
import { trackEvent } from "@/app/utils/analytics";
import { HeroSky } from "@/components/pages/HomeTwo/HeroSky";
import { TONES } from "@/components/pages/HomeTwo/showcase/layout";
import { Stage } from "@/components/pages/HomeTwo/showcase/stage";
import {
	BODY_TEXT,
	BTN_PRIMARY,
	BTN_SECONDARY,
	H_HERO,
} from "@/components/pages/HomeTwo/theme";
import { CAP_AGENT_PROMPT } from "@/data/agent-prompt";
import { ANCHORS } from "./content";
import { CopyLabelButton } from "./copy";

export const Hero = () => (
	<section className="relative px-5 pb-10 pt-12 sm:pt-14 lg:pb-14 lg:pt-[56px]">
		<HeroSky className="rounded-[24px] rounded-b-[28px]" />
		<div className="relative mx-auto flex max-w-[860px] flex-col items-center text-center">
			<h1 className={`${H_HERO} text-balance text-[clamp(42px,6.2vw,80px)]`}>
				Give your agent a screen recorder
			</h1>
			<p
				className={`${BODY_TEXT} mt-7 max-w-[600px] text-balance text-[16.5px] leading-[1.5] text-[rgba(17,17,17,0.78)] sm:text-[19px]`}
			>
				Claude Code, Codex, Cursor and OpenCode can record your screen, share
				the link, read transcripts and run your whole Cap library. Set it up
				with one prompt.
			</p>
			<div className="mt-9 flex flex-col items-stretch gap-3 sm:flex-row sm:items-center">
				<CopyLabelButton
					text={CAP_AGENT_PROMPT}
					copiedLabel="Prompt copied"
					onCopy={() =>
						trackEvent("agents_prompt_copied", {
							source_page: "agents_hero",
							cta_location: "primary",
							variant: "full",
						})
					}
					className={BTN_PRIMARY}
				>
					Copy the setup prompt
				</CopyLabelButton>
				<a
					href={`#${ANCHORS.setup}`}
					className={`${BTN_SECONDARY} group gap-2`}
				>
					How it works
					<ArrowDown className="size-4 text-[rgba(17,17,17,0.5)] transition-transform duration-200 group-hover:translate-y-[2px]" />
				</a>
			</div>
			<span
				data-header-sentinel
				aria-hidden="true"
				className="pointer-events-none absolute bottom-0 left-0 size-px"
			/>
		</div>
		<div className="relative mx-auto mt-14 max-w-[1120px] lg:mt-16">
			<Stage
				name="agents"
				canvas={{ w: 1040, h: 450 }}
				tone={TONES.agents}
				caption={false}
			/>
		</div>
	</section>
);
