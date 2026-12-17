"use client";

import clsx from "clsx";
import { X } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { toast } from "sonner";
import { removeDeveloperDomain } from "@/actions/developers/remove-domain";
import { useEffectMutation } from "@/lib/EffectRuntime";
import { ConfirmDialog } from "./dialog";
import { runAction } from "./run-action";
import { FOCUS, MONO } from "./ui";

export function DomainRow({
	appId,
	domainId,
	domain,
	isLast,
}: {
	appId: string;
	domainId: string;
	domain: string;
	isLast: boolean;
}) {
	const router = useRouter();
	const [confirming, setConfirming] = useState(false);
	const removeMutation = useEffectMutation({
		mutationFn: () => runAction(() => removeDeveloperDomain(appId, domainId)),
		onSuccess: () => {
			setConfirming(false);
			toast.success(`${domain} removed`);
			router.refresh();
		},
		onError: () => {
			toast.error("Could not remove the site");
		},
	});

	return (
		<li className="flex items-center justify-between gap-4 border-b border-[rgba(222,230,246,0.07)] py-2.5">
			<code
				className={clsx(
					MONO,
					"truncate text-[13px] text-[rgba(232,236,244,0.86)]",
				)}
			>
				{domain}
			</code>
			<button
				type="button"
				onClick={() => {
					if (isLast) setConfirming(true);
					else removeMutation.mutate();
				}}
				disabled={removeMutation.isPending}
				aria-label={`Remove ${domain}`}
				className={clsx(
					"inline-flex size-8 shrink-0 items-center justify-center rounded-[8px] [@media(pointer:coarse)]:size-10 text-[rgba(232,236,244,0.4)] transition-colors duration-150 hover:bg-[rgba(242,161,153,0.1)] hover:text-[#F2A199] disabled:opacity-50",
					FOCUS,
				)}
			>
				<X size={14} />
			</button>
			{confirming && (
				<ConfirmDialog
					open
					title="Remove the last allowed site?"
					description={
						<>
							Removing <strong className="break-all">{domain}</strong> will let
							any site embed your player.
						</>
					}
					confirmLabel="Remove site"
					loading={removeMutation.isPending}
					onConfirm={() => removeMutation.mutate()}
					onCancel={() => {
						if (!removeMutation.isPending) setConfirming(false);
					}}
				/>
			)}
		</li>
	);
}
