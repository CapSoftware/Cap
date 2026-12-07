"use client";

import { Button } from "@cap/ui";
import { useEffect } from "react";

export default function AnalyticsError({
	error,
	reset,
}: {
	error: Error & { digest?: string };
	reset: () => void;
}) {
	useEffect(() => {
		console.error(error);
	}, [error]);

	return (
		<section
			role="alert"
			className="flex flex-col gap-3 items-center px-6 py-16 mx-auto w-full text-center rounded-xl border max-w-[1280px] border-app-line bg-app-surface"
		>
			<p className="text-title-sm text-fg-1">Analytics hit a snag</p>
			<p className="text-body text-fg-2">
				Something went wrong showing this page.
			</p>
			<Button variant="gray" size="sm" type="button" onClick={() => reset()}>
				Reload
			</Button>
		</section>
	);
}
