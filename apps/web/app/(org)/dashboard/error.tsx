"use client";

import * as Sentry from "@sentry/nextjs";
import { AlertTriangle } from "lucide-react";
import { useEffect } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";

// Sits under the dashboard layout, so the sidebar and top bar stay usable when
// a single page fails to render.
export default function DashboardError({
	error,
	reset,
}: {
	error: Error & { digest?: string };
	reset: () => void;
}) {
	useEffect(() => {
		Sentry.captureException(error);
	}, [error]);

	return (
		<div className="flex flex-1 justify-center px-4 pt-24 w-full">
			<div
				role="alert"
				className="flex flex-col items-center w-full max-w-sm text-center"
			>
				<Icon icon={AlertTriangle} size={20} className="text-fg-3" />
				<h1 className="mt-3 font-medium text-title-sm text-fg-1">
					This page didn't load
				</h1>
				<p className="mt-1 text-ui text-fg-2">
					Try again, or pick another page from the sidebar.
				</p>
				<AppButton
					variant="secondary"
					size="md"
					className="mt-5"
					onClick={reset}
				>
					Try again
				</AppButton>
			</div>
		</div>
	);
}
