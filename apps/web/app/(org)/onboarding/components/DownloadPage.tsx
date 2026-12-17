"use client";

import { Button, LogoBadge } from "@cap/ui";
import { useDetectPlatform } from "hooks/useDetectPlatform";
import { Check, Clapperboard, Copy, Zap } from "lucide-react";
import { useRouter } from "next/navigation";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import {
	getDownloadButtonText,
	getDownloadUrl,
	getPlatformIcon,
} from "@/utils/platform";
import { consumeOnboardingNextPath } from "../../onboarding-next";

const DOWNLOAD_LINK = "https://cap.so/download";

const recordingModes = [
	{
		name: "Instant Mode",
		icon: Zap,
		description:
			"Hit record, stop, share link. Your video is live in seconds with automatically generated captions, a title, summary, chapters, and more. Perfect for quick feedback, bug reports, or when you just need to show something fast.",
	},
	{
		name: "Studio Mode",
		icon: Clapperboard,
		description:
			"Professional recordings with local editing, custom backgrounds, and export options. When you need pixel-perfect demos, tutorials, or presentations that represent your brand.",
	},
];

export function DownloadPage() {
	const { platform, isIntel } = useDetectPlatform();
	const loading = platform === null;
	const router = useRouter();
	const [copied, setCopied] = useState(false);
	const copiedTimer = useRef<number | null>(null);

	useEffect(
		() => () => {
			if (copiedTimer.current) window.clearTimeout(copiedTimer.current);
		},
		[],
	);

	const copyLink = async () => {
		try {
			await navigator.clipboard.writeText(DOWNLOAD_LINK);
		} catch {
			toast.error("Couldn't copy the link.");
			return;
		}
		setCopied(true);
		if (copiedTimer.current) window.clearTimeout(copiedTimer.current);
		copiedTimer.current = window.setTimeout(() => setCopied(false), 1500);
	};

	const goToDashboard = () =>
		router.push(consumeOnboardingNextPath("/dashboard/caps"));

	return (
		<div className="flex flex-col gap-10 items-center w-full lg:gap-12">
			<div className="flex flex-col gap-6 items-center text-center">
				<LogoBadge className="size-10" />
				<div>
					<h1 className="font-medium text-title-lg text-fg-1">Download Cap</h1>
					<p className="hidden mt-1 lg:block text-body-lg text-fg-2 text-pretty">
						Download the app or choose New Cap in your dashboard to record in
						the browser.
					</p>
					<p className="mt-1 max-w-[320px] lg:hidden text-body text-fg-2 text-pretty">
						Cap records on Mac and Windows. Open cap.so/download on your
						computer.
					</p>
				</div>
			</div>
			<div className="grid gap-4 w-full max-w-[880px] lg:grid-cols-2">
				{recordingModes.map((recordingMode) => (
					<div
						key={recordingMode.name}
						className="flex flex-col gap-2 p-6 rounded-xl border border-app-line bg-app-surface"
					>
						<Icon
							icon={recordingMode.icon}
							size={24}
							className="mb-2 text-fg-2"
						/>
						<h2 className="font-medium text-title-sm text-fg-1">
							{recordingMode.name}
						</h2>
						<p className="text-body text-fg-2 text-pretty">
							{recordingMode.description}
						</p>
					</div>
				))}
			</div>
			<div className="flex flex-col gap-2 w-full max-w-[320px] lg:hidden">
				<AppButton variant="ghost" size="lg" onClick={copyLink}>
					<Icon icon={copied ? Check : Copy} />
					{copied ? "Copied" : "Copy link"}
				</AppButton>
				<Button variant="primary" size="lg" onClick={goToDashboard}>
					Continue in browser
				</Button>
				<span className="sr-only" aria-live="polite">
					{copied ? "Link copied" : ""}
				</span>
			</div>
			<div className="hidden gap-2 justify-center lg:flex">
				<Button
					variant="primary"
					size="lg"
					href={getDownloadUrl(platform, isIntel)}
				>
					{!loading && getPlatformIcon(platform)}
					{getDownloadButtonText(platform, loading, isIntel)}
				</Button>
				<Button
					onClick={goToDashboard}
					className="min-w-[120px]"
					variant="gray"
					size="lg"
				>
					Continue in browser
				</Button>
			</div>
		</div>
	);
}
