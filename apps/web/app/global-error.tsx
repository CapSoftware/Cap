"use client";

import NextError from "next/error";
import { useEffect } from "react";
import { untilLoaded } from "@/lib/until-loaded";

const loadSentry = () => import("@/lib/sentry-browser");

export default function GlobalError({
	error,
}: {
	error: Error & { digest?: string };
}) {
	useEffect(() => {
		void untilLoaded(loadSentry).then(({ reportError }) => reportError(error));
	}, [error]);

	return (
		<html lang="en">
			<body>
				<NextError statusCode={0} />
			</body>
		</html>
	);
}
