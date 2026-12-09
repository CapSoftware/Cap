"use client";

import type { DeveloperKeyMode } from "@cap/database/types";
import { useMutation } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { toast } from "sonner";
import { regenerateDeveloperKeys } from "@/actions/developers/regenerate-keys";
import { refusalMessage, settled } from "@/lib/infra-action-result";
import { KeyRow } from "../../_components/copy";
import { KeysReveal } from "../../_components/create-app";
import { ConfirmDialog } from "../../_components/dialog";
import { TEST_KEY_NOTE } from "../../_components/get-started";
import { Button, PageHeader, Split } from "../../_components/ui";

const COPY: Record<
	DeveloperKeyMode,
	{
		title: string;
		empty: string;
		create: string;
		rotate: string;
		rotateNote: string;
		confirm: string;
		done: string;
	}
> = {
	live: {
		title: "Secret key",
		empty: "csk_",
		create: "Generate a secret key",
		rotate: "Generate a new secret key",
		rotateNote:
			"Revokes the current key immediately. Use this if you lost it or it leaked.",
		confirm:
			"The current key stops working right away. Anything still using it will fail until you switch to the new one.",
		done: "New secret key generated",
	},
	test: {
		title: "Test key",
		empty: "csk_test_",
		create: "Create a test key",
		rotate: "Generate a new test key",
		rotateNote:
			"Revokes the current test key immediately. Your live key keeps working.",
		confirm:
			"The current test key stops working right away. Your live key is not affected.",
		done: "New test key generated",
	},
};

function KeySection({
	appId,
	mode,
	prefix,
}: {
	appId: string;
	mode: DeveloperKeyMode;
	prefix: string | null;
}) {
	const router = useRouter();
	const copy = COPY[mode];
	const [newKey, setNewKey] = useState<string | null>(null);
	const [confirmOpen, setConfirmOpen] = useState(false);

	const regenerate = useMutation({
		mutationFn: () => settled(regenerateDeveloperKeys(appId, mode)),
		onSuccess: (result) => {
			setNewKey(result.secretKey);
			setConfirmOpen(false);
			toast.success(copy.done);
			router.refresh();
		},
		onError: (error) =>
			toast.error(
				refusalMessage(error, `Could not ${copy.create.toLowerCase()}`),
			),
	});

	const title = newKey ? `Your new ${copy.title.toLowerCase()}` : copy.title;

	return (
		<>
			{newKey ? (
				<Split title={title} description="Copy it now. It is only shown once.">
					<KeysReveal secretKey={newKey} label={copy.title} />
				</Split>
			) : prefix ? (
				<Split
					title={title}
					description={
						mode === "test"
							? TEST_KEY_NOTE
							: "Only the start is shown after it is created."
					}
				>
					<div className="border-t border-[rgba(222,230,246,0.07)]">
						<KeyRow
							label={mode === "test" ? "Current test key" : "Current key"}
							value={`${prefix}${"•".repeat(24)}`}
							copyable={false}
						/>
					</div>
				</Split>
			) : null}

			<Split
				title={prefix ? copy.rotate : copy.create}
				description={
					prefix
						? copy.rotateNote
						: mode === "test"
							? TEST_KEY_NOTE
							: "Creates a secret key for live traffic."
				}
			>
				<Button
					variant={prefix ? "ghost" : "primary"}
					loading={!prefix && regenerate.isPending}
					onClick={() => (prefix ? setConfirmOpen(true) : regenerate.mutate())}
				>
					{prefix ? copy.rotate : copy.create}
				</Button>
			</Split>

			<ConfirmDialog
				open={confirmOpen}
				title={copy.rotate}
				description={copy.confirm}
				confirmLabel="Generate new key"
				loading={regenerate.isPending}
				onConfirm={() => regenerate.mutate()}
				onCancel={() => {
					if (!regenerate.isPending) setConfirmOpen(false);
				}}
			/>
		</>
	);
}

export function ApiKeysClient({
	appId,
	secretKeyPrefix,
	testSecretKeyPrefix,
}: {
	appId: string;
	secretKeyPrefix: string | null;
	testSecretKeyPrefix: string | null;
}) {
	return (
		<>
			<PageHeader
				title="API keys"
				description="A secret key for live traffic and a free test key for trying the API. Both belong on your server, where they create uploads and read and delete videos. Browsers upload with a token your server issues, never with a key."
			/>

			<div>
				<KeySection appId={appId} mode="live" prefix={secretKeyPrefix} />
			</div>
			<div className="mt-8">
				<KeySection appId={appId} mode="test" prefix={testSecretKeyPrefix} />
			</div>
		</>
	);
}
