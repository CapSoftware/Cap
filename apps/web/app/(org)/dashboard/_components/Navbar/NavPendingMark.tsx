"use client";

import { Loader2 } from "lucide-react";
import { useLinkStatus } from "next/link";
import type { CSSProperties, ReactNode } from "react";
import { Icon } from "@/components/app-ui/icon";

// Held back so quick navigations finish before anything changes.
const delayed: CSSProperties = {
	animationDelay: "120ms",
	animationFillMode: "both",
};

/**
 * Pending state for a sidebar link. Render it inside the <Link>, which needs
 * `relative isolate` so the tint sits under the row's text.
 */
export function NavPendingMark({
	trailing,
	spinner = true,
}: {
	trailing?: ReactNode;
	spinner?: boolean;
}) {
	const { pending } = useLinkStatus();

	return (
		<>
			{pending && (
				<span
					aria-hidden
					className="absolute inset-0 rounded-[inherit] pointer-events-none -z-[1] bg-app-press animate-fadeIn"
					style={delayed}
				/>
			)}
			{trailing != null && (
				<span
					className={
						pending && spinner
							? "flex items-center pl-2 ml-auto animate-fadeOut"
							: "flex items-center pl-2 ml-auto"
					}
					style={pending && spinner ? delayed : undefined}
				>
					{trailing}
				</span>
			)}
			{pending && spinner && (
				<span
					aria-hidden
					className="flex absolute right-2 top-1/2 -translate-y-1/2 animate-fadeIn"
					style={delayed}
				>
					<Icon
						icon={Loader2}
						size={12}
						className="text-fg-3 motion-safe:animate-spin"
					/>
				</span>
			)}
		</>
	);
}
