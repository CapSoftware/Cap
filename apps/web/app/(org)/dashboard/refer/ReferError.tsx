"use client";

import { useRouter } from "next/navigation";
import { useTransition } from "react";
import { AppButton } from "@/components/app-ui/button";

export default function ReferError() {
	const router = useRouter();
	const [isRetrying, startRetry] = useTransition();

	return (
		<div className="grid h-[calc(100dvh-200px)] min-h-[560px] place-items-center rounded-xl border border-app-line bg-app-surface">
			<div role="alert" className="flex flex-col gap-3 items-center">
				<p className="text-body text-fg-2">Referrals didn't load.</p>
				<AppButton
					variant="secondary"
					disabled={isRetrying}
					onClick={() => startRetry(() => router.refresh())}
				>
					{isRetrying ? "Trying again" : "Try again"}
				</AppButton>
			</div>
		</div>
	);
}
