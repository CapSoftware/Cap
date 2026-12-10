"use client";

import { Button } from "@cap/ui";
import { useSearchParams } from "next/navigation";

export function PastDueBanner() {
	const declined = useSearchParams()?.get("card") === "declined";
	return (
		<div className="flex flex-wrap gap-3 justify-between items-center px-4 py-2.5 rounded-xl border border-gray-3 bg-gray-2">
			<p className="text-sm text-gray-12">
				{declined
					? "That card didn't go through either. Try another one to keep Cap Pro."
					: "Your last Cap Pro payment didn't go through."}
			</p>
			<Button
				href="/api/billing/update-card?from=banner"
				size="xs"
				variant="dark"
				className="px-4"
			>
				Update card
			</Button>
		</div>
	);
}
