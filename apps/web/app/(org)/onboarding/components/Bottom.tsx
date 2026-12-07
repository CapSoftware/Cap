"use client";

import { LoadingSpinner } from "@cap/ui";
import { usePathname, useRouter } from "next/navigation";
import { signOut } from "next-auth/react";
import { startTransition } from "react";
import { toast } from "sonner";
import { resetUser } from "@/app/utils/analytics";
import { AppButton } from "@/components/app-ui/button";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { consumeOnboardingNextPath } from "../../onboarding-next";

export const Bottom = () => {
	const router = useRouter();
	const pathname = usePathname();

	const rpc = useRpcClient();

	const skipToDashboard = useEffectMutation({
		mutationFn: () =>
			rpc.UserCompleteOnboardingStep({
				step: "skipToDashboard",
				data: undefined,
			}),
		onSuccess: () => {
			startTransition(() => {
				router.push(consumeOnboardingNextPath("/dashboard/caps"));
				router.refresh();
			});
		},
		onError: () => {
			toast.error("An error occurred, please try again");
		},
	});

	return (
		<div className="flex justify-between items-center mt-10 w-full xl:px-10">
			<AppButton
				variant="ghost"
				className="hit"
				onClick={() => {
					resetUser();
					signOut();
				}}
			>
				Sign out
			</AppButton>
			{pathname !== "/onboarding/download" && (
				<AppButton
					variant="ghost"
					className="hit"
					disabled={skipToDashboard.isPending || skipToDashboard.isSuccess}
					onClick={() => skipToDashboard.mutate()}
				>
					{skipToDashboard.isPending && (
						<LoadingSpinner
							size={14}
							thickness={2}
							color="currentColor"
							borderColor="color-mix(in srgb, currentColor 25%, transparent)"
						/>
					)}
					{skipToDashboard.isPending ? "Skipping…" : "Skip to dashboard"}
				</AppButton>
			)}
		</div>
	);
};

export default Bottom;
