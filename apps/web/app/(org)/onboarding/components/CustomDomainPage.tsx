"use client";

import { Button } from "@cap/ui";
import { useRouter } from "next/navigation";
import { startTransition, useState } from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";
import { UpgradeModal } from "@/components/UpgradeModal";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { Base } from "./Base";

export function CustomDomainPage() {
	const router = useRouter();
	const rpc = useRpcClient();
	const [showUpgradeModal, setShowUpgradeModal] = useState(false);

	const customDomainMutation = useEffectMutation({
		mutationFn: (_redirect: boolean) =>
			rpc.UserCompleteOnboardingStep({
				step: "customDomain",
				data: undefined,
			}),
		onSuccess: (_, redirect) => {
			startTransition(() => {
				if (redirect) {
					router.push("/onboarding/invite-team");
					router.refresh();
				}
			});
		},
		onError: () => {
			toast.error("An error occurred, please try again");
		},
	});

	const handleSubmit = async (redirect = true) =>
		await customDomainMutation.mutateAsync(redirect);

	return (
		<Base
			title="Custom domain"
			description="Share links on your own domain, like cap.yourdomain.com. Included with Pro."
			descriptionClassName="max-w-[320px]"
		>
			<div className="flex flex-col gap-2">
				<Button
					onClick={() => setShowUpgradeModal(true)}
					className="w-full"
					size="lg"
					disabled={customDomainMutation.isPending}
					variant="primary"
				>
					Upgrade to Pro
				</Button>
				<AppButton
					variant="ghost"
					size="lg"
					className="w-full"
					disabled={customDomainMutation.isPending}
					onClick={() => handleSubmit()}
				>
					{customDomainMutation.isPending ? "Skipping…" : "Not now"}
				</AppButton>
			</div>
			<UpgradeModal
				onCheckout={async () => {
					await handleSubmit();
				}}
				onboarding={true}
				open={showUpgradeModal}
				onOpenChange={setShowUpgradeModal}
			/>
		</Base>
	);
}
