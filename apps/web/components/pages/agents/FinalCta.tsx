"use client";

import Link from "next/link";
import { trackEvent } from "@/app/utils/analytics";
import {
	BODY_TEXT,
	BTN_PRIMARY,
	BTN_SECONDARY,
	H_HERO,
} from "@/components/pages/HomeTwo/theme";
import { CAP_AGENT_PROMPT } from "@/data/agent-prompt";
import { CopyLabelButton } from "./copy";

export const FinalCta = () => (
	<section className="px-5 pb-28 pt-24 lg:pb-40 lg:pt-36">
		<div className="mx-auto flex max-w-[900px] flex-col items-center text-center">
			<h2 className={`${H_HERO} text-balance text-[clamp(44px,6.4vw,78px)]`}>
				Point your agent at Cap
			</h2>
			<p
				className={`${BODY_TEXT} mt-7 max-w-[560px] text-balance text-[17px] leading-[1.5] text-[rgba(17,17,17,0.64)] sm:text-[18px]`}
			>
				One paste and it can record, share and manage everything in Cap, on Mac,
				Windows and Linux.
			</p>
			<div className="mt-9 flex flex-col items-stretch gap-3 sm:flex-row sm:items-center">
				<CopyLabelButton
					text={CAP_AGENT_PROMPT}
					copiedLabel="Prompt copied"
					onCopy={() =>
						trackEvent("agents_prompt_copied", {
							source_page: "agents_final_cta",
							cta_location: "primary",
							variant: "full",
						})
					}
					className={BTN_PRIMARY}
				>
					Copy the setup prompt
				</CopyLabelButton>
				<Link href="/docs/agents" className={BTN_SECONDARY}>
					Read the agent docs
				</Link>
			</div>
		</div>
	</section>
);
