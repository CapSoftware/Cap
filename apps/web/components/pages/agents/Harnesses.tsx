"use client";

import { classNames } from "@cap/utils/helpers";
import { useDetectPlatform } from "hooks/useDetectPlatform";
import { useState } from "react";
import { trackEvent } from "@/app/utils/analytics";
import {
	Panel,
	Section,
	SectionHead,
	TONES,
} from "@/components/pages/HomeTwo/showcase/layout";
import { BODY_TEXT, MONO } from "@/components/pages/HomeTwo/theme";
import {
	ANCHORS,
	type HarnessKey,
	harnesses,
	INSTALLERS,
	VERIFY_LINES,
} from "./content";
import { Snippet } from "./copy";
import { WithCode } from "./tokens";

type Os = keyof typeof INSTALLERS;

const OS_LABELS: Record<Os, string> = {
	unix: "macOS, Linux",
	windows: "Windows",
};

const tab = (active: boolean) =>
	classNames(
		"h-9 shrink-0 cursor-pointer rounded-full px-4 text-[14px] tracking-[-0.01em] transition-colors duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111]",
		active
			? "font-medium text-[var(--tone-ink)] shadow-[inset_0_0_0_1px_color-mix(in_srgb,var(--tone-accent)_25%,transparent)] [background:color-mix(in_srgb,var(--tone-accent)_12%,white)]"
			: "text-[rgba(17,17,17,0.64)] hover:text-[#111111]",
	);

const osToggle = (active: boolean) =>
	classNames(
		"rounded-full px-2.5 py-1 text-[12.5px] transition-colors duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111]",
		active
			? "bg-white text-[#111111] shadow-[0_0_0_1px_rgba(17,17,17,0.08)]"
			: "text-[rgba(17,17,17,0.55)] hover:text-[#111111]",
	);

export const Harnesses = () => {
	const { platform } = useDetectPlatform();
	const [osChoice, setOsChoice] = useState<Os | null>(null);
	const os: Os = osChoice ?? (platform === "windows" ? "windows" : "unix");
	const [key, setKey] = useState<HarnessKey>("claude");
	const active = harnesses.find((item) => item.key === key) ?? harnesses[0];
	if (!active) return null;

	return (
		<Section anchor={ANCHORS.harnesses} tone={TONES.agents} className="!pt-0">
			<SectionHead title="Prefer to set it up yourself?">
				The prompt does all of this for you. Here is exactly what runs and what
				it changes, for each agent.
			</SectionHead>

			<Panel className="mt-14">
				<div className="overflow-x-auto border-b border-[#E3E8EE] px-4 py-3 [scrollbar-width:none] lg:px-6">
					<div className="flex gap-1">
						{harnesses.map((item) => (
							<button
								key={item.key}
								type="button"
								aria-pressed={item.key === key}
								onClick={() => setKey(item.key)}
								className={tab(item.key === key)}
							>
								{item.label}
							</button>
						))}
					</div>
				</div>

				<div
					key={active.key}
					className="ht-fade-in grid gap-8 p-6 lg:grid-cols-[minmax(0,1fr)_280px] lg:gap-10 lg:p-8"
				>
					<div className="flex min-w-0 flex-col gap-4">
						<Snippet
							lines={[INSTALLERS[os]]}
							label="CLI installer"
							title="Install the CLI"
							actions={
								<div className="inline-flex shrink-0 gap-0.5 rounded-full bg-[rgba(17,17,17,0.04)] p-0.5">
									{(Object.keys(OS_LABELS) as Os[]).map((item) => (
										<button
											key={item}
											type="button"
											aria-pressed={os === item}
											onClick={() => setOsChoice(item)}
											className={osToggle(os === item)}
										>
											{OS_LABELS[item]}
										</button>
									))}
								</div>
							}
							onCopy={() =>
								trackEvent("agents_snippet_copied", {
									source_page: "agents_harnesses",
									snippet: "installer",
									os,
								})
							}
						/>
						{active.command ? (
							<Snippet
								lines={[active.command]}
								label={`${active.label} install command`}
								title={`Then, in a new terminal, connect ${active.label}`}
								onCopy={() =>
									trackEvent("agents_snippet_copied", {
										source_page: "agents_harnesses",
										snippet: "install",
										harness: active.key,
									})
								}
							/>
						) : null}
						{active.config ? (
							<Snippet
								lines={active.config.lines}
								label={`${active.label} MCP config`}
								title={`Then add this to ${active.config.file}`}
								prompt={false}
								onCopy={() =>
									trackEvent("agents_snippet_copied", {
										source_page: "agents_harnesses",
										snippet: "config",
										harness: active.key,
									})
								}
							/>
						) : null}
						<p
							className={`${BODY_TEXT} text-[15px] leading-[1.5] text-[rgba(17,17,17,0.64)]`}
						>
							<WithCode text={active.after} />
						</p>
					</div>

					<div className="flex flex-col gap-7 border-[#E3E8EE] max-lg:border-t max-lg:pt-7 lg:border-l lg:pl-10">
						<div>
							<h3 className="text-[14px] font-medium text-[#111111]">
								What it changes
							</h3>
							<dl className="mt-3 flex flex-col gap-3">
								{active.changes.map((item) => (
									<div key={item.label}>
										<dt className="text-[13px] text-[rgba(17,17,17,0.55)]">
											{item.label}
										</dt>
										<dd
											className={classNames(
												MONO,
												"mt-0.5 break-words text-[12.5px] leading-[1.5] text-[#111111]",
											)}
										>
											{item.value}
										</dd>
									</div>
								))}
							</dl>
						</div>
						<div>
							<h3 className="text-[14px] font-medium text-[#111111]">
								Check it worked
							</h3>
							<ul className="mt-3 flex flex-col gap-1.5">
								{VERIFY_LINES.map((line) => (
									<li
										key={line}
										className={classNames(
											MONO,
											"break-words text-[12.5px] leading-[1.5] text-[#111111]",
										)}
									>
										{line}
									</li>
								))}
							</ul>
							<p
								className={`${BODY_TEXT} mt-3 text-[14px] leading-[1.5] text-[rgba(17,17,17,0.55)]`}
							>
								Read only. Nothing is changed.
							</p>
						</div>
					</div>
				</div>
			</Panel>
		</Section>
	);
};
