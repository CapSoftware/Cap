"use client";

import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import { Video } from "@cap/web-domain";
import { useQuery } from "@tanstack/react-query";
import clsx from "clsx";
import { useId, useState } from "react";
import {
	acceptRetentionDiscount,
	type CancelFlowOffer,
	type CancelFlowResult,
	type CancelResult,
	cancelSubscription,
	type DiscountQuote,
	getCancelOffer,
	getLossSummary,
	type PauseResult,
	pauseSubscription,
	sendCancelHelp,
} from "@/actions/billing/cancel-flow";
import {
	previewYearlySwitch,
	switchToYearly,
	type YearlySwitchResult,
} from "@/actions/billing/switch-to-yearly";
import type { SubscriptionDetails } from "@/actions/organization/get-subscription-details";
import { trackEvent } from "@/app/utils/analytics";
import { AppButton } from "@/components/app-ui/button";
import {
	CANCEL_COMMENT_MAX_LENGTH,
	type CancelReason,
	HELP_MESSAGE_MAX_LENGTH,
	type PauseMonths,
} from "@/lib/cancel-flow";
import { formatAmount } from "@/utils/currency";

const REASONS: { value: CancelReason; label: string }[] = [
	{ value: "unused", label: "I only needed it for a short project" },
	{ value: "too_expensive", label: "It's too expensive" },
	{ value: "broken", label: "Something didn't work" },
	{ value: "switching", label: "I'm switching to another tool" },
	{ value: "other", label: "Something else" },
];

type Step =
	| { name: "reason" }
	| { name: "offer"; offer: Extract<CancelFlowOffer, { ok: true }> }
	| { name: "before" }
	| { name: "done"; title: string; body: string };

const formatDate = (seconds: number) =>
	new Date(seconds * 1000).toLocaleDateString("en-US", {
		month: "long",
		day: "numeric",
		year: "numeric",
		timeZone: "UTC",
	});

const fieldClass =
	"w-full rounded-lg border border-app-line-strong bg-app-surface px-3 py-2 text-ui text-fg-1 outline-none transition-[border-color,box-shadow] duration-150 placeholder:text-fg-3 focus:border-app-accent focus:shadow-[0_0_0_3px_var(--app-accent-soft)]";

const blockClass = "py-4 first:pt-0 last:pb-0";

const optionClass = (selected: boolean) =>
	selected
		? "border-fg-1 bg-app-sunken"
		: "border-app-line bg-app-surface hover:bg-app-hover";

export function CancelPlanDialog({
	open,
	onOpenChange,
	details,
	onChanged,
	onManageBilling,
	pauseReminders,
}: {
	pauseReminders: boolean;
	open: boolean;
	onOpenChange: (open: boolean) => void;
	details: SubscriptionDetails;
	onChanged: () => void;
	onManageBilling: () => void;
}) {
	const [step, setStep] = useState<Step>({ name: "reason" });
	const [reason, setReason] = useState<CancelReason | null>(null);
	const [otherText, setOtherText] = useState("");
	const [toolText, setToolText] = useState("");
	const [helpText, setHelpText] = useState("");
	const [helpSent, setHelpSent] = useState(false);
	const [pauseMonths, setPauseMonths] = useState<PauseMonths>(1);
	const [pending, setPending] = useState<string | null>(null);
	const [error, setError] = useState<string | null>(null);
	const [changed, setChanged] = useState(false);
	const ids = useId();
	const endsNow = details.status === "past_due" || details.status === "unpaid";

	const reset = () => {
		setStep({ name: "reason" });
		setReason(null);
		setOtherText("");
		setToolText("");
		setHelpText("");
		setHelpSent(false);
		setPauseMonths(1);
		setPending(null);
		setError(null);
		setChanged(false);
	};

	// The plan is refreshed once the dialog closes, so the confirmation stays
	// on screen instead of the card re-rendering underneath it.
	const close = (next: boolean) => {
		if (pending) return;
		onOpenChange(next);
		if (!next) {
			if (changed) onChanged();
			reset();
		}
	};

	const loss = useQuery({
		queryKey: ["cancel-flow-loss"],
		queryFn: () => getLossSummary(),
		enabled: open && step.name !== "reason",
		staleTime: 60 * 1000,
	});

	const offerShown = step.name === "offer" ? step.offer.offer : null;
	const yearly = useQuery({
		queryKey: ["cancel-flow-yearly"],
		queryFn: () => previewYearlySwitch(),
		enabled: Boolean(offerShown?.yearly),
		staleTime: 60 * 1000,
	});

	const offerNames = (offer: CancelFlowOffer) =>
		offer.ok
			? (["pause", "discount", "yearly", "help"] as const).filter(
					(name) => offer.offer[name],
				)
			: [];

	const run = async <T extends CancelFlowResult | CancelResult | PauseResult>(
		key: string,
		action: () => Promise<T>,
	): Promise<T | null> => {
		setPending(key);
		setError(null);
		const result = await action().catch(
			() =>
				({
					ok: false,
					message: "Something went wrong. Try again in a moment.",
				}) as T,
		);
		setPending(null);
		if (!result.ok) {
			setError(result.message);
			return null;
		}
		return result;
	};

	const chooseReason = async () => {
		if (!reason) return;
		trackEvent("cancel_flow_reason", { reason });
		setPending("reason");
		setError(null);
		const offer = await getCancelOffer(reason).catch(
			(): CancelFlowOffer => ({
				ok: false,
				message: "Couldn't load your plan.",
			}),
		);
		setPending(null);
		if (!offer.ok) {
			setError(offer.message);
			return;
		}
		const shown = offerNames(offer);
		const hasOfferScreen = shown.length > 0 || offer.offer.tool;
		for (const name of shown) {
			trackEvent("cancel_offer_shown", { offer: name, reason });
		}
		setStep(hasOfferScreen ? { name: "offer", offer } : { name: "before" });
	};

	const continueToCancel = () => {
		if (step.name === "offer" && reason) {
			for (const name of offerNames(step.offer)) {
				trackEvent("cancel_offer_declined", { offer: name, reason });
			}
		}
		setError(null);
		setStep({ name: "before" });
	};

	const finish = (title: string, body: string) => {
		setChanged(true);
		setStep({ name: "done", title, body });
	};

	const acceptDiscount = async (quote: DiscountQuote) => {
		const result = await run("discount", acceptRetentionDiscount);
		if (!result) return;
		trackEvent("cancel_offer_accepted", { offer: "discount", reason });
		finish(
			"You're staying on Cap Pro",
			quote.interval === "month"
				? `Your next ${quote.months} monthly payments are ${quote.percentOff}% off. Thanks for sticking with us.`
				: `Your next yearly renewal is ${quote.percentOff}% off. Thanks for sticking with us.`,
		);
	};

	const pause = async () => {
		const result = await run("pause", () => pauseSubscription(pauseMonths));
		if (!result || !("resumesAt" in result)) return;
		trackEvent("cancel_offer_accepted", {
			offer: "pause",
			reason,
			months: pauseMonths,
		});
		finish(
			"Cap Pro is paused",
			`You keep Cap Pro until ${formatDate(result.startsAt)}, then it pauses and you won't be charged. It comes back on ${formatDate(result.resumesAt)}${pauseReminders ? " and we'll email you three days before" : ""}. Your videos stay shareable the whole time.`,
		);
	};

	const switchYearly = async () => {
		const preview = yearly.data;
		if (!preview?.ok) return;
		setPending("yearly");
		setError(null);
		const result = await switchToYearly({
			quantity: preview.quantity,
			dueToday: preview.dueToday,
			prorationDate: preview.prorationDate,
		}).catch(
			(): YearlySwitchResult => ({
				ok: false,
				message: "Couldn't switch your plan to yearly.",
			}),
		);
		setPending(null);
		if (!result.ok) {
			setError(result.message);
			return;
		}
		trackEvent("cancel_offer_accepted", { offer: "yearly", reason });
		trackEvent("checkout_switched_to_yearly", { seats: preview.quantity });
		finish(
			"You're on yearly billing",
			`Your next renewal is ${formatDate(preview.renewsOn)}. Nothing else changes.`,
		);
	};

	const sendHelp = async () => {
		const result = await run("help", () =>
			sendCancelHelp({ message: helpText }),
		);
		if (!result) return;
		trackEvent("cancel_offer_accepted", { offer: "help", reason });
		setHelpSent(true);
	};

	const cancel = async () => {
		if (!reason) return;
		const comment =
			reason === "other"
				? otherText
				: reason === "switching"
					? toolText
					: reason === "broken"
						? helpText
						: "";
		const result = await run("cancel", () =>
			cancelSubscription({
				reason,
				comment: comment.slice(0, CANCEL_COMMENT_MAX_LENGTH),
			}),
		);
		if (!result?.ok) return;
		trackEvent("cancel_flow_cancelled", { reason });
		finish(
			"Your plan is canceled",
			result.endedNow
				? result.invoiceVoided
					? "Cap Pro has ended and you won't be charged for the payment that failed. Your account is now on the free plan."
					: "Cap Pro has ended and your account is now on the free plan."
				: `You keep Cap Pro until ${formatDate(details.currentPeriodEnd)}. If you change your mind before then, use Manage billing to resume.`,
		);
	};

	const portalLink = (
		<button
			type="button"
			onClick={() => {
				trackEvent("cancel_flow_portal", { reason });
				onManageBilling();
			}}
			className="rounded-sm underline transition-colors duration-150 text-caption underline-offset-2 text-fg-2 hover:text-fg-1 focus-ring"
		>
			Manage in Stripe instead
		</button>
	);

	const errorBlock = error ? (
		<p
			role="alert"
			className="px-3 py-2 rounded-lg border text-ui text-app-danger-text bg-app-danger-soft border-app-danger-line"
		>
			{error}
		</p>
	) : null;

	return (
		<Dialog open={open} onOpenChange={close}>
			<DialogContent className="max-w-lg max-h-[90dvh] overflow-y-auto">
				{step.name === "reason" && (
					<>
						<DialogHeader description="One quick question before you go.">
							<DialogTitle>Why are you canceling?</DialogTitle>
						</DialogHeader>
						<fieldset className="flex flex-col gap-0.5 p-5">
							<legend className="sr-only">Reason for canceling</legend>
							{REASONS.map((option) => (
								<label
									key={option.value}
									className="flex gap-3 items-center px-2.5 -mx-2.5 h-9 rounded-lg transition-colors duration-150 cursor-pointer text-ui text-fg-1 hover:bg-app-hover has-[:focus-visible]:outline has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-offset-2 has-[:focus-visible]:outline-app-accent [@media(pointer:coarse)]:h-10"
								>
									<input
										type="radio"
										name={`${ids}-reason`}
										value={option.value}
										checked={reason === option.value}
										onChange={() => setReason(option.value)}
										className="sr-only"
									/>
									<span
										aria-hidden
										className={clsx(
											"grid place-items-center rounded-full border transition-colors duration-150 size-4 shrink-0",
											reason === option.value
												? "border-app-accent bg-app-accent"
												: "border-app-line-strong bg-app-surface",
										)}
									>
										{reason === option.value && (
											<span className="bg-white rounded-full size-1.5" />
										)}
									</span>
									{option.label}
								</label>
							))}
							{reason === "other" && (
								<textarea
									aria-label="Tell us more"
									value={otherText}
									onChange={(event) => setOtherText(event.target.value)}
									maxLength={CANCEL_COMMENT_MAX_LENGTH}
									rows={3}
									placeholder="Tell us more (optional)"
									className={fieldClass}
								/>
							)}
							{errorBlock}
						</fieldset>
						<DialogFooter className="justify-between items-center">
							{portalLink}
							<div className="flex gap-2">
								<AppButton
									className="[@media(pointer:coarse)]:h-10"
									variant="secondary"
									onClick={() => close(false)}
								>
									Keep Cap Pro
								</AppButton>
								<Button
									size="sm"
									variant="dark"
									onClick={chooseReason}
									disabled={!reason || pending !== null}
									spinner={pending === "reason"}
								>
									Continue
								</Button>
							</div>
						</DialogFooter>
					</>
				)}

				{step.name === "offer" && (
					<>
						<DialogHeader>
							<DialogTitle>
								{step.offer.offer.help
									? "Sorry it didn't work"
									: step.offer.offer.pause
										? "Pause instead?"
										: step.offer.offer.tool
											? "Sorry to see you go"
											: "Before you decide"}
							</DialogTitle>
						</DialogHeader>
						<div className="flex flex-col gap-5 p-5">
							<div className="flex flex-col divide-y divide-app-line empty:hidden">
								{step.offer.offer.help && (
									<div className={blockClass}>
										{helpSent ? (
											<p className="text-body text-fg-1">
												Thanks. Our team will reach out to you soon.
											</p>
										) : (
											<>
												<p className="text-body text-fg-2">
													We fix issues fast and we'd love to work with you on
													this. We ship new features and bug fixes every day.
													Tell us what happened and our team will reach out to
													you soon.
												</p>
												<textarea
													aria-label="What happened"
													value={helpText}
													onChange={(event) => setHelpText(event.target.value)}
													maxLength={HELP_MESSAGE_MAX_LENGTH}
													rows={3}
													placeholder="What happened? (optional)"
													className={clsx(fieldClass, "mt-3")}
												/>
												<Button
													size="sm"
													variant="blue"
													className="mt-3 w-full"
													onClick={sendHelp}
													disabled={pending !== null}
													spinner={pending === "help"}
												>
													Send and keep my plan
												</Button>
											</>
										)}
									</div>
								)}

								{step.offer.offer.pause && (
									<div className={blockClass}>
										<p className="font-medium text-body text-fg-1">
											Pause Cap Pro instead
										</p>
										<p className="mt-1 text-body text-fg-2">
											Keep Pro until {formatDate(step.offer.periodEnd)}, then
											pause with no charge. Your videos and links keep working,
											and new recordings use the free plan until it comes back.
										</p>
										<fieldset className="grid grid-cols-3 gap-2 mt-3">
											<legend className="sr-only">Pause length</legend>
											{step.offer.pauseOptions.map((option) => (
												<label
													key={option.months}
													className={clsx(
														"flex relative flex-col items-start px-3 py-2 rounded-lg border transition-colors duration-150 cursor-pointer has-[:focus-visible]:outline has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-offset-2 has-[:focus-visible]:outline-app-accent",
														optionClass(pauseMonths === option.months),
													)}
												>
													<input
														type="radio"
														name={`${ids}-pause`}
														value={option.months}
														checked={pauseMonths === option.months}
														onChange={() => setPauseMonths(option.months)}
														className="sr-only"
													/>
													<span className="font-medium text-ui text-fg-1">
														{option.months}{" "}
														{option.months === 1 ? "month" : "months"}
													</span>
													<span className="text-caption text-fg-2">
														Back {formatDate(option.resumesAt)}
													</span>
												</label>
											))}
										</fieldset>
										<Button
											size="sm"
											variant="blue"
											className="mt-3 w-full"
											onClick={pause}
											disabled={pending !== null}
											spinner={pending === "pause"}
										>
											Pause for {pauseMonths}{" "}
											{pauseMonths === 1 ? "month" : "months"}
										</Button>
									</div>
								)}

								{step.offer.discount && (
									<div className={blockClass}>
										<p className="font-medium text-body text-fg-1">
											{step.offer.offer.pause
												? `Or stay for ${step.offer.discount.percentOff}% less`
												: `Stay for ${step.offer.discount.percentOff}% less`}
										</p>
										<p className="mt-1 text-body text-fg-2">
											{step.offer.discount.interval === "month"
												? `${step.offer.discount.percentOff}% off your next ${step.offer.discount.months} monthly payments.`
												: `${step.offer.discount.percentOff}% off your next yearly renewal.`}
											{step.offer.discount.nextAmount !== null &&
											step.offer.discount.regularAmount !== null
												? ` Your next payment would be ${formatAmount(step.offer.discount.nextAmount / 100, step.offer.discount.currency)} instead of ${formatAmount(step.offer.discount.regularAmount / 100, step.offer.discount.currency)}.`
												: null}
										</p>
										<Button
											size="sm"
											variant="blue"
											className="mt-3 w-full"
											onClick={() =>
												step.offer.discount &&
												acceptDiscount(step.offer.discount)
											}
											disabled={pending !== null}
											spinner={pending === "discount"}
										>
											Keep Cap Pro at {step.offer.discount.percentOff}% off
										</Button>
									</div>
								)}

								{step.offer.offer.yearly && (
									<YearlyBlock
										details={details}
										preview={yearly.data}
										loading={yearly.isLoading}
										pending={pending}
										onSwitch={switchYearly}
									/>
								)}
							</div>

							{step.offer.offer.tool && (
								<label className="flex flex-col gap-1.5 text-ui text-fg-2">
									Which tool are you moving to?
									<input
										value={toolText}
										onChange={(event) => setToolText(event.target.value)}
										maxLength={CANCEL_COMMENT_MAX_LENGTH}
										placeholder="Optional"
										className={fieldClass}
									/>
								</label>
							)}
							{errorBlock}
						</div>
						<DialogFooter className="justify-between items-center">
							{portalLink}
							<AppButton
								className="[@media(pointer:coarse)]:h-10"
								variant="secondary"
								onClick={continueToCancel}
								disabled={pending !== null}
							>
								Continue to cancel
							</AppButton>
						</DialogFooter>
					</>
				)}

				{step.name === "before" && (
					<>
						<DialogHeader>
							<DialogTitle>Before you go</DialogTitle>
						</DialogHeader>
						<div className="flex flex-col gap-3 p-5 text-body text-fg-2">
							<p>
								{endsNow
									? "Your last payment didn't go through, so canceling ends Cap Pro now and you won't be charged for it. Your account moves to the free plan."
									: `You keep Cap Pro until ${formatDate(details.currentPeriodEnd)}. After that your account moves to the free plan.`}
							</p>
							<ul className="flex flex-col gap-2 pl-5 list-disc">
								<li>
									You'll be limited to{" "}
									{Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH} shareable links a
									month, up to {Video.FREE_PLAN_MAX_RECORDING_SECONDS / 60}{" "}
									minutes each, and older videos over those limits will no
									longer be shareable.
								</li>
								{loss.data?.ok && loss.data.lockedVideos ? (
									<li className="text-fg-1">
										{loss.data.lockedVideos} of your videos would stop being
										shareable.
									</li>
								) : null}
								<li>
									New recordings won't get Cap AI titles, summaries or chapters.
								</li>
								<li>
									Nothing is deleted. Upgrading again makes your videos
									shareable right away.
								</li>
							</ul>
							{errorBlock}
						</div>
						<DialogFooter className="justify-between items-center">
							{portalLink}
							<div className="flex gap-2">
								<AppButton
									className="[@media(pointer:coarse)]:h-10"
									variant="secondary"
									onClick={() => close(false)}
									disabled={pending !== null}
								>
									Keep Cap Pro
								</AppButton>
								<Button
									size="sm"
									variant="destructive"
									onClick={cancel}
									disabled={pending !== null}
									spinner={pending === "cancel"}
								>
									Cancel Cap Pro
								</Button>
							</div>
						</DialogFooter>
					</>
				)}

				{step.name === "done" && (
					<>
						<DialogHeader description={step.body}>
							<DialogTitle>{step.title}</DialogTitle>
						</DialogHeader>
						<DialogFooter>
							<AppButton
								className="[@media(pointer:coarse)]:h-10"
								variant="primary"
								onClick={() => close(false)}
							>
								Done
							</AppButton>
						</DialogFooter>
					</>
				)}
			</DialogContent>
		</Dialog>
	);
}

function YearlyBlock({
	details,
	preview,
	loading,
	pending,
	onSwitch,
}: {
	details: SubscriptionDetails;
	preview: Awaited<ReturnType<typeof previewYearlySwitch>> | undefined;
	loading: boolean;
	pending: string | null;
	onSwitch: () => void;
}) {
	const monthlyYear = details.pricePerSeat * 12 * details.currentQuantity;
	const yearlyTotal = preview?.ok ? preview.yearlyAmount / 100 : null;
	const saving =
		yearlyTotal !== null && monthlyYear - yearlyTotal >= 1
			? formatAmount(monthlyYear - yearlyTotal, details.currency)
			: null;
	const dueToday = preview?.ok
		? formatAmount(preview.dueToday / 100, preview.currency)
		: null;

	if (preview && !preview.ok) return null;

	return (
		<div className={blockClass}>
			<p className="font-medium text-body text-fg-1">
				{saving
					? `Or switch to yearly and save ${saving} a year`
					: "Or pay yearly"}
			</p>
			<p className="mt-1 text-body text-fg-2">
				Same plan, billed once a year. We charge the card on file today, less
				credit for the unused part of this month.
			</p>
			<Button
				size="sm"
				variant="blue"
				className="mt-3 w-full"
				onClick={onSwitch}
				disabled={loading || !preview?.ok || pending !== null}
				spinner={pending === "yearly"}
			>
				{dueToday ? `Switch to yearly for ${dueToday}` : "Switch to yearly"}
			</Button>
		</div>
	);
}
