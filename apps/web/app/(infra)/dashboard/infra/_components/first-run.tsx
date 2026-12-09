"use client";

import clsx from "clsx";
import Link from "next/link";
import { useState } from "react";
import { PRO_CREDIT_TRIAL_MESSAGE } from "@/lib/infra-pro-credit-eligibility";
import { infraAppPath } from "@/lib/infra-routes";
import type { InfraProCredit } from "../infra-data";
import { AgentSetup } from "./agent-setup";
import {
	AppNameForm,
	type CreatedApp,
	type Environment,
	KeysReveal,
	useCreateApp,
} from "./create-app";
import { FirstCredit, TEST_KEY_NOTE } from "./get-started";
import { Brand } from "./shell";
import { Step, StepNote, Steps } from "./steps";
import { Button, ButtonLink, Disclosure, EnvTag, FOCUS } from "./ui";

const QUIET_LINK = clsx(
	"rounded-[6px] px-2.5 py-1.5 text-[13.5px] text-[rgba(232,236,244,0.58)] transition-colors duration-200 hover:text-[#E8ECF4]",
	FOCUS,
);

const LEAD =
	"m-0 max-w-[340px] text-pretty text-[15.5px] leading-[1.6] text-[rgba(232,236,244,0.58)]";

export function FirstRun({
	organizations,
	proCredit,
}: {
	organizations: { id: string; name: string }[];
	proCredit: InfraProCredit;
}) {
	const [created, setCreated] = useState<
		(CreatedApp & { name: string; environment: Environment }) | null
	>(null);
	const create = useCreateApp((app, input) =>
		setCreated({ ...app, ...input, name: input.name.trim() }),
	);

	return (
		<div className="flex min-h-dvh flex-col">
			<header className="mx-auto flex h-14 w-full max-w-[1184px] items-center justify-between px-5 sm:px-8">
				<Brand />
				<nav aria-label="Cap Infra" className="flex items-center">
					<Link href="/docs/api/rest-api" className={QUIET_LINK}>
						Docs
					</Link>
					<Link href="/dashboard/caps" className={QUIET_LINK}>
						Back to Cap
					</Link>
				</nav>
			</header>
			<main className="mx-auto grid w-full max-w-[1184px] flex-1 content-start gap-x-20 gap-y-12 px-5 pb-24 pt-[9vh] sm:px-8 lg:grid-cols-[minmax(0,360px)_minmax(0,1fr)] lg:pt-[14vh]">
				<div>
					<h1 className="m-0 text-balance text-[clamp(30px,3.4vw,42px)] font-medium leading-[1.06] tracking-[-0.035em] text-[#E8ECF4]">
						Set up Cap Infra.
					</h1>
					<p className={clsx(LEAD, "mt-5")}>
						Name an app, drop in a video, and Cap stores it and plays it
						wherever you put it. Try it free with a test key, then go live on
						prepaid credits, with no plans or seats.
					</p>
					<p className={clsx(LEAD, "mt-4")}>
						Infra is separate from Cap. Your recordings, plan and team stay
						exactly as they are.
						{proCredit.status === "trial"
							? ` ${PRO_CREDIT_TRIAL_MESSAGE}`
							: proCredit.status !== "not_pro" &&
								" Your Cap Pro plan adds $5 of Infra credit every month."}
					</p>
				</div>
				<div className="min-w-0 max-w-[620px]">
					<Steps reached={created ? 3 : 0} total={3}>
						<Step title="Name your app" state={created ? "done" : "current"}>
							{created ? (
								<p className="m-0 flex flex-wrap items-center gap-x-3 gap-y-1 text-[14px] text-[rgba(232,236,244,0.72)]">
									{created.name}
									<EnvTag environment={created.environment} />
								</p>
							) : (
								<div className="flex flex-col gap-5">
									{organizations.length > 0 && (
										<div>
											<div className="flex flex-wrap gap-2">
												{organizations.map((organization) => (
													<Button
														key={organization.id}
														variant="ghost"
														disabled={create.isPending}
														onClick={() =>
															create.mutate({
																name: organization.name,
																environment: "development",
															})
														}
														className="max-w-full"
													>
														<span className="truncate">
															Use {organization.name}
														</span>
													</Button>
												))}
											</div>
											<p className="m-0 mt-3 text-[13px] leading-[1.5] text-[rgba(232,236,244,0.58)]">
												Starts an Infra app named after your Cap organization,
												or name a new one below.
											</p>
										</div>
									)}
									<AppNameForm
										submitLabel="Create app"
										pending={create.isPending}
										onSubmit={(input) => create.mutate(input)}
										autoFocus={organizations.length === 0}
									/>
								</div>
							)}
						</Step>
						<Step
							title="Make your first video"
							state={created ? "current" : "next"}
						>
							{created ? (
								<div className="flex flex-col items-start gap-5">
									{created.testSecretKey && (
										<div className="w-full">
											<KeysReveal
												secretKey={created.testSecretKey}
												label="Test key"
											/>
										</div>
									)}
									<StepNote>
										Drop a video into your new app, or give the test key to your
										agent. {TEST_KEY_NOTE}
									</StepNote>
									<ButtonLink href={infraAppPath(created.appId, "videos")}>
										Upload a video
									</ButtonLink>
								</div>
							) : (
								<StepNote>
									Your app comes with a free test key. {TEST_KEY_NOTE}
								</StepNote>
							)}
						</Step>
						<Step title="Go live" state={created ? "current" : "next"}>
							{!created ? (
								<StepNote>
									Live videos are billed from prepaid credit. Credits start at
									$5
									{proCredit.status === "not_pro" ||
									proCredit.status === "trial"
										? ", and Cap Pro includes $5 of Infra every month."
										: ", and your Cap Pro plan covers the first $5 each month."}
								</StepNote>
							) : (
								<FirstCredit
									appId={created.appId}
									balanceMicroCredits={0}
									proCredit={proCredit}
									refresh={false}
									showTestKey={false}
								/>
							)}
						</Step>
					</Steps>
					{created && (
						<div className="mt-10">
							<Disclosure
								summary="Using the API"
								note="Your live secret key and an agent prompt. Keys are shown here once."
								open
							>
								<div className="flex flex-col gap-8">
									<KeysReveal secretKey={created.secretKey} />
									<AgentSetup compact />
								</div>
							</Disclosure>
						</div>
					)}
				</div>
			</main>
		</div>
	);
}
