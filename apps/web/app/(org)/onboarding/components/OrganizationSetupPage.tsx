"use client";

import { Button, Input } from "@cap/ui";
import { Effect } from "effect";
import { ImageIcon } from "lucide-react";
import Image from "next/image";
import { useRouter } from "next/navigation";
import {
	startTransition,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { Icon } from "@/components/app-ui/icon";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { entryLabelClass } from "../../entry-ui";
import { Base } from "./Base";

export function OrganizationSetupPage({
	firstName,
}: {
	firstName: string | null | undefined;
}) {
	const [organizationName, setOrganizationName] = useState(
		firstName ? `${firstName}'s organization` : "",
	);
	const [selectedFile, setSelectedFile] = useState<File | null>(null);
	const fileInputRef = useRef<HTMLInputElement>(null);
	const nameId = useId();
	const logoHintId = useId();
	const previewUrl = useMemo(
		() => (selectedFile ? URL.createObjectURL(selectedFile) : null),
		[selectedFile],
	);
	useEffect(
		() => () => {
			if (previewUrl) URL.revokeObjectURL(previewUrl);
		},
		[previewUrl],
	);
	const router = useRouter();
	const rpc = useRpcClient();

	const handleFileChange = () => {
		const file = fileInputRef.current?.files?.[0];
		if (file) {
			setSelectedFile(file);
		}
	};

	const orgSetupMutation = useEffectMutation({
		mutationFn: (data: { organizationName: string; icon?: File }) =>
			Effect.gen(function* () {
				let organizationIcon:
					| {
							data: Uint8Array;
							contentType: string;
							fileName: string;
					  }
					| undefined;

				if (data.icon) {
					const icon = data.icon;
					const arrayBuffer = yield* Effect.promise(() => icon.arrayBuffer());
					organizationIcon = {
						data: new Uint8Array(arrayBuffer),
						contentType: icon.type,
						fileName: icon.name,
					};
				}

				yield* rpc.UserCompleteOnboardingStep({
					step: "organizationSetup",
					data: {
						organizationName: data.organizationName,
						organizationIcon,
					},
				});
			}),
		onSuccess: () => {
			startTransition(() => {
				router.push("/onboarding/custom-domain");
				router.refresh();
			});
		},
		onError: (error) => {
			console.error(error);
			toast.error("An error occurred, please try again");
		},
	});

	const handleSubmit = async (e: React.FormEvent<HTMLFormElement>) => {
		e.preventDefault();
		orgSetupMutation.mutate({
			organizationName,
			icon: selectedFile || undefined,
		});
	};

	return (
		<Base
			title="Name your workspace"
			description="This is where your team's Caps live."
		>
			<form onSubmit={handleSubmit} className="flex flex-col gap-5">
				<div>
					<label htmlFor={nameId} className={entryLabelClass}>
						Organization name
					</label>
					<Input
						id={nameId}
						type="text"
						disabled={orgSetupMutation.isPending}
						value={organizationName}
						onChange={(e) => setOrganizationName(e.target.value)}
						name="organizationName"
						autoComplete="organization"
						className="h-10"
						required
					/>
				</div>
				<div className="flex gap-4 items-center p-4 rounded-lg border sm:gap-5 sm:p-5 border-app-line">
					<div className="flex overflow-hidden justify-center items-center rounded-full border border-dashed size-14 shrink-0 border-app-line-strong bg-app-sunken">
						{previewUrl ? (
							<Image
								src={previewUrl}
								alt="Selected logo"
								width={56}
								height={56}
								className="object-cover rounded-full size-14"
							/>
						) : (
							<Icon icon={ImageIcon} className="text-fg-3" />
						)}
					</div>
					<input
						type="file"
						className="hidden"
						accept="image/jpeg, image/jpg, image/png, image/svg+xml"
						ref={fileInputRef}
						onChange={handleFileChange}
						tabIndex={-1}
						aria-hidden
					/>
					<div className="flex flex-col gap-2 items-start min-w-0">
						<p className="font-medium text-ui text-fg-1">
							Logo
							<span className="font-normal text-fg-2"> optional</span>
						</p>
						<Button
							type="button"
							variant="gray"
							size="sm"
							className="whitespace-nowrap hit"
							disabled={orgSetupMutation.isPending}
							aria-describedby={logoHintId}
							onClick={() => fileInputRef.current?.click()}
						>
							{selectedFile ? "Change logo" : "Upload logo"}
						</Button>
						<p id={logoHintId} className="text-caption text-fg-2">
							Square, at least 120×120.
						</p>
					</div>
				</div>
				<Button
					type="submit"
					variant="primary"
					size="lg"
					className="w-full"
					spinner={orgSetupMutation.isPending}
					disabled={orgSetupMutation.isPending}
				>
					Create workspace
				</Button>
			</form>
		</Base>
	);
}
