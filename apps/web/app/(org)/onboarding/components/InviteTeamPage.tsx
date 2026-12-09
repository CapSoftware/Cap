"use client";

import { Button, Switch } from "@cap/ui";
import NumberFlow from "@number-flow/react";
import { useMutation } from "@tanstack/react-query";
import clsx from "clsx";
import { useCurrency } from "hooks/useCurrency";
import { Minus, Plus } from "lucide-react";
import { useRouter } from "next/navigation";
import { type MouseEvent, startTransition, useId, useState } from "react";
import { toast } from "sonner";
import { useStripeContext } from "@/app/Layout/StripeContext";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { homepageCopy } from "../../../../data/homepage-copy";
import { Base } from "./Base";

export function InviteTeamPage() {
	const billingCycleId = useId();
	const stripeCtx = useStripeContext();
	const { currency, symbol } = useCurrency();
	const [users, setUsers] = useState(1);
	const [isAnnually, setIsAnnually] = useState(true);
	const router = useRouter();
	const rpc = useRpcClient();

	const CAP_PRO_ANNUAL_PRICE_PER_USER = homepageCopy.pricing.pro.pricing.annual;
	const CAP_PRO_MONTHLY_PRICE_PER_USER =
		homepageCopy.pricing.pro.pricing.monthly;

	const currentTotalPrice =
		users *
		(isAnnually
			? CAP_PRO_ANNUAL_PRICE_PER_USER
			: CAP_PRO_MONTHLY_PRICE_PER_USER);
	const billingCycleText = `${users === 1 ? "per user" : `for ${users} users`}, billed ${isAnnually ? "annually" : "monthly"}`;

	const incrementUsers = () => setUsers((n) => n + 1);
	const decrementUsers = () => setUsers((n) => (n > 1 ? n - 1 : 1));

	const inviteTeamMutation = useEffectMutation({
		mutationFn: (_redirect: boolean) =>
			rpc.UserCompleteOnboardingStep({
				step: "inviteTeam",
				data: undefined,
			}),
		onSuccess: (_, redirect: boolean) => {
			startTransition(() => {
				if (redirect) {
					router.push("/onboarding/download");
					router.refresh();
				}
			});
		},
		onError: () => {
			toast.error("An error occurred, please try again");
		},
	});

	const handleSubmit = async (
		e: MouseEvent<HTMLButtonElement>,
		redirect = true,
	) => {
		e.preventDefault();
		await inviteTeamMutation.mutateAsync(redirect);
	};

	const planCheckout = async (e: MouseEvent<HTMLButtonElement>) => {
		e.preventDefault();
		try {
			const planId = stripeCtx.plans[isAnnually ? "yearly" : "monthly"];

			const response = await fetch(`/api/settings/billing/subscribe`, {
				method: "POST",
				headers: { "Content-Type": "application/json" },
				body: JSON.stringify({
					priceId: planId,
					quantity: users,
					isOnBoarding: true,
				}),
			});
			if (!response.ok) {
				toast.error("Unable to start checkout. Please try again.");
				return;
			}
			const data = await response.json();
			if (data.subscription === true) {
				toast.success("You are already on the Cap Pro plan");
				return;
			}

			await handleSubmit(e, false);

			if (data.url) {
				window.location.href = data.url;
			}
		} catch (error) {
			console.error("Plan checkout error:", error);
			toast.error("Something went wrong. Please try again.");
		}
	};

	const planCheckoutMutation = useMutation({
		mutationFn: (e: MouseEvent<HTMLButtonElement>) => planCheckout(e),
		onError: (error) => {
			console.error("Plan checkout error:", error);
			toast.error("Something went wrong. Please try again.");
		},
	});

	return (
		<Base
			title="Choose your plan"
			descriptionClassName="max-w-[320px]"
			description="Add Pro seats for your team, or keep going on the free plan."
		>
			<div className="text-center">
				<p>
					<span className="font-medium tabular-nums text-title-lg text-fg-1">
						{symbol}
						<NumberFlow suffix="/mo" value={currentTotalPrice} />
					</span>{" "}
					<span className="tabular-nums text-body text-fg-2">
						{billingCycleText}
					</span>
				</p>
				<p className="mt-1 text-body text-fg-2">
					or{" "}
					<NumberFlow
						value={
							(isAnnually
								? CAP_PRO_MONTHLY_PRICE_PER_USER
								: CAP_PRO_ANNUAL_PRICE_PER_USER) * users
						}
						className="tabular-nums text-fg-1"
						format={{
							notation: "compact",
							style: "currency",
							currency: currency.toUpperCase(),
						}}
						suffix="/mo"
					/>{" "}
					{users === 1 ? (
						"per user, "
					) : (
						<>
							for <NumberFlow value={users} className="tabular-nums" /> users,{" "}
						</>
					)}
					billed {isAnnually ? "monthly" : "annually"}
				</p>
			</div>

			<div className="flex flex-wrap gap-x-4 gap-y-3 justify-between items-center p-3 mt-5 rounded-lg border border-app-line">
				<div className="flex gap-2 items-center">
					<span className="text-ui text-fg-1">Seats</span>
					<div className="flex gap-1 items-center">
						<AppButton
							square
							size="md"
							className="hit"
							onClick={decrementUsers}
							disabled={users <= 1}
							aria-label="Remove seat"
						>
							<Icon icon={Minus} />
						</AppButton>
						<span className="w-8 font-medium text-center tabular-nums text-ui text-fg-1">
							<NumberFlow value={users} />
						</span>
						<AppButton
							square
							size="md"
							className="hit"
							onClick={incrementUsers}
							aria-label="Add seat"
						>
							<Icon icon={Plus} />
						</AppButton>
					</div>
				</div>
				<div className="flex gap-2 items-center">
					<span
						className={clsx("text-ui", !isAnnually ? "text-fg-1" : "text-fg-2")}
					>
						{homepageCopy.pricing.pro.labels.monthly}
					</span>
					<Switch
						checked={isAnnually}
						onCheckedChange={setIsAnnually}
						aria-label="Bill annually"
						id={billingCycleId}
						className="hit"
					/>
					<span
						className={clsx("text-ui", isAnnually ? "text-fg-1" : "text-fg-2")}
					>
						{homepageCopy.pricing.pro.labels.annually}
					</span>
				</div>
			</div>
			<div className="flex flex-col gap-2 mt-5">
				<Button
					className="w-full"
					variant="primary"
					size="lg"
					spinner={planCheckoutMutation.isPending}
					disabled={
						planCheckoutMutation.isPending || inviteTeamMutation.isPending
					}
					onClick={planCheckoutMutation.mutate}
				>
					Upgrade
				</Button>
				<AppButton
					variant="ghost"
					size="lg"
					className="w-full"
					onClick={handleSubmit}
					disabled={
						inviteTeamMutation.isPending || planCheckoutMutation.isPending
					}
				>
					{inviteTeamMutation.isPending ? "Skipping…" : "Not now"}
				</AppButton>
			</div>
		</Base>
	);
}
