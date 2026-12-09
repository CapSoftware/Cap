import { classNames } from "@cap/utils";
import type { Transition } from "framer-motion";
import { ArrowLeft } from "lucide-react";
import Link from "next/link";
import type { ReactNode } from "react";
import { Icon } from "@/components/app-ui/icon";

export const entryFade: Transition = {
	duration: 0.15,
	ease: [0.23, 1, 0.32, 1],
};

export const entryPageClass =
	"relative flex min-h-dvh w-full flex-col items-center bg-app-bg px-4 py-16";

export const entryCardClass =
	"relative w-full max-w-[400px] rounded-xl border border-app-line bg-app-surface p-7 shadow-app-xs";

export const entryLabelClass = "mb-1.5 block text-ui font-medium text-fg-1";

export const entryLinkClass =
	"rounded-sm font-medium text-app-accent-text underline-offset-2 hover:underline focus-ring";

export const entryBackClass =
	"absolute top-4 left-4 inline-flex h-8 items-center gap-1.5 rounded-lg px-2 text-ui text-fg-2 transition-colors duration-150 ease-snap hover:bg-app-hover hover:text-fg-1 focus-ring disabled:pointer-events-none disabled:opacity-50";

export function nextQuery(next: string | null | undefined) {
	return next ? `?next=${encodeURIComponent(next)}` : "";
}

export function EntryHomeLink() {
	return (
		<Link
			href="/"
			className="inline-flex absolute top-4 left-4 gap-1.5 items-center px-2 h-10 rounded-lg transition-colors duration-150 sm:top-6 sm:left-6 sm:h-8 text-ui text-fg-2 ease-snap hover:bg-app-hover hover:text-fg-1 focus-ring"
		>
			<Icon icon={ArrowLeft} />
			Home
		</Link>
	);
}

export function EntryHeading({
	title,
	children,
}: {
	title: ReactNode;
	children?: ReactNode;
}) {
	return (
		<div className="mt-6 text-center">
			<h1 className="font-medium text-title text-fg-1 text-balance">{title}</h1>
			{children && (
				<p className="mt-1 text-body text-fg-2 text-pretty">{children}</p>
			)}
		</div>
	);
}

export function EntryDivider() {
	return (
		<div className="flex gap-3 items-center my-5">
			<span className="flex-1 h-px bg-app-line" />
			<span className="text-caption text-fg-2">or</span>
			<span className="flex-1 h-px bg-app-line" />
		</div>
	);
}

export function EntryLegal({ className }: { className?: string }) {
	const legalLink =
		"rounded-sm text-fg-1 underline underline-offset-2 focus-ring";
	return (
		<p
			className={classNames(
				"text-center text-caption text-fg-2 text-pretty",
				className,
			)}
		>
			By continuing you agree to the{" "}
			<Link href="/terms" target="_blank" className={legalLink}>
				Terms
			</Link>{" "}
			and{" "}
			<Link href="/privacy" target="_blank" className={legalLink}>
				Privacy Policy
			</Link>
			.
		</p>
	);
}
