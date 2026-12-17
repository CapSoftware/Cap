"use client";

import { RefreshCw } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState, useTransition } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";

interface ReferClientProps {
	token: string;
}

export default function ReferClient({ token }: ReferClientProps) {
	const router = useRouter();
	const [refreshing, startRefresh] = useTransition();
	const [attempt, setAttempt] = useState(0);

	return (
		<div className="flex flex-col gap-2">
			<iframe
				key={attempt}
				title="Cap referral program"
				src={`https://app.dub.co/embed/referrals?token=${encodeURIComponent(token)}`}
				allow="clipboard-write"
				className="h-[calc(100dvh-200px)] min-h-[360px] w-full rounded-xl border border-app-line bg-app-surface"
			/>
			<AppButton
				variant="ghost"
				size="sm"
				className="self-end"
				disabled={refreshing}
				onClick={() =>
					startRefresh(() => {
						setAttempt((current) => current + 1);
						router.refresh();
					})
				}
			>
				<Icon icon={RefreshCw} size={14} />
				{refreshing ? "Reloading…" : "Reload referrals"}
			</AppButton>
		</div>
	);
}
