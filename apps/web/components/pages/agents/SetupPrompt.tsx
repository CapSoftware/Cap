"use client";

import { classNames } from "@cap/utils/helpers";
import { ChevronDown } from "lucide-react";
import { useState } from "react";
import { trackEvent } from "@/app/utils/analytics";
import {
	Em,
	Panel,
	Section,
	SectionHead,
	TONES,
} from "@/components/pages/HomeTwo/showcase/layout";
import { BODY_TEXT, MONO } from "@/components/pages/HomeTwo/theme";
import { CAP_AGENT_PROMPT } from "@/data/agent-prompt";
import { ANCHORS, POINTER_PROMPT, setupSteps } from "./content";
import { CopyIconButton, CopyLabelButton, Snippet } from "./copy";

const STEP_NUMBER =
	"grid size-7 shrink-0 place-items-center rounded-full text-[13px] font-medium text-[var(--tone-ink)] shadow-[inset_0_0_0_1px_color-mix(in_srgb,var(--tone-accent)_25%,transparent)] [background:color-mix(in_srgb,var(--tone-accent)_12%,white)]";

export const SetupPrompt = () => {
	const [open, setOpen] = useState(false);

	return (
		<Section anchor={ANCHORS.setup} tone={TONES.agents}>
			<SectionHead title="Set up in one paste">
				Your agent installs the <Em>Cap CLI</Em>, connects itself and signs you
				in. Nothing to configure by hand.
			</SectionHead>

			<Panel tone={TONES.agents} className="mt-14">
				<ol className="grid md:grid-cols-3">
					{setupSteps.map((step, i) => (
						<li
							key={step.name}
							className="flex flex-col border-[#E3E8EE] p-6 max-md:border-t max-md:first:border-t-0 md:border-l md:first:border-l-0 lg:p-8"
						>
							<span className={STEP_NUMBER}>{i + 1}</span>
							<h3 className="mt-5 text-[19px] font-normal leading-[1.15] tracking-[-0.02em] text-[#111111]">
								{step.name}
							</h3>
							<p
								className={`${BODY_TEXT} mt-2 text-[15px] leading-[1.5] text-[rgba(17,17,17,0.64)]`}
							>
								{step.text}
							</p>
							{i === 0 ? (
								<CopyLabelButton
									text={CAP_AGENT_PROMPT}
									copiedLabel="Copied"
									onCopy={() =>
										trackEvent("agents_prompt_copied", {
											source_page: "agents_setup",
											cta_location: "prompt_card",
											variant: "full",
										})
									}
									className="mt-6 inline-flex h-10 items-center justify-center self-start rounded-full bg-[#111111] px-4 text-[14px] font-medium text-white transition-colors duration-200 hover:bg-[#2A2A2A] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111] focus-visible:ring-offset-2"
								>
									Copy prompt
								</CopyLabelButton>
							) : null}
						</li>
					))}
				</ol>

				<div className="flex flex-col gap-4 border-t border-[#E3E8EE] px-6 py-5 lg:flex-row lg:items-center lg:justify-between lg:px-8">
					<div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2 text-[14px] text-[rgba(17,17,17,0.64)]">
						<span>Or send your agent this</span>
						<span className="inline-flex min-w-0 max-w-full items-center gap-1 rounded-[14px] bg-[#F4F6F9] py-0.5 pl-3.5 pr-0.5 shadow-[inset_0_0_0_1px_rgba(17,17,17,0.05)]">
							<span
								className={classNames(
									MONO,
									"min-w-0 break-words py-1 text-[12.5px] leading-[1.5] text-[#111111]",
								)}
							>
								{POINTER_PROMPT}
							</span>
							<CopyIconButton
								text={POINTER_PROMPT}
								label="one line prompt"
								onCopy={() =>
									trackEvent("agents_prompt_copied", {
										source_page: "agents_setup",
										cta_location: "pointer",
										variant: "pointer",
									})
								}
								className="size-7 rounded-full"
							/>
						</span>
					</div>
					<button
						type="button"
						aria-expanded={open}
						onClick={() => setOpen((value) => !value)}
						className="inline-flex shrink-0 items-center gap-1.5 self-start rounded-full px-1 text-[14px] text-[rgba(17,17,17,0.64)] transition-colors duration-200 hover:text-[#111111] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111] lg:self-auto"
					>
						{open ? "Show less" : "Show the full prompt"}
						<ChevronDown
							className={classNames(
								"size-4 transition-transform duration-200",
								open ? "rotate-180" : "",
							)}
						/>
					</button>
				</div>

				<div className="relative px-6 pb-6 lg:px-8 lg:pb-8">
					<Snippet
						lines={[CAP_AGENT_PROMPT]}
						label="setup prompt"
						title="Cap setup prompt"
						prompt={false}
						onCopy={() =>
							trackEvent("agents_prompt_copied", {
								source_page: "agents_setup",
								cta_location: "prompt_viewer",
								variant: "full",
							})
						}
						preClassName={
							open
								? "max-h-[480px] overflow-y-auto"
								: "max-h-[132px] overflow-hidden"
						}
					/>
					{open ? null : (
						<div
							aria-hidden="true"
							className="pointer-events-none absolute inset-x-6 bottom-6 h-16 rounded-b-[16px] bg-gradient-to-t from-[#F4F6F9] to-transparent lg:inset-x-8 lg:bottom-8"
						/>
					)}
				</div>
			</Panel>
		</Section>
	);
};
