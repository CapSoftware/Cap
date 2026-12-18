"use client";

import { useSearchParams } from "next/navigation";
import { AppButton } from "@/components/app-ui/button";

export function PastDueBanner() {
	const declined = useSearchParams()?.get("card") === "declined";
	return (
		<div className="flex flex-wrap gap-3 justify-between items-center py-2.5 pr-2.5 pl-4 rounded-xl border border-app-line bg-app-sunken">
			<p className="text-body text-fg-1">
				{declined
					? "That card didn't go through either. Try another one to keep Cap Pro."
					: "Your last Cap Pro payment didn't go through."}
			</p>
			<AppButton asChild variant="primary">
				<a href="/api/billing/update-card?from=banner">Update card</a>
			</AppButton>
		</div>
	);
}
