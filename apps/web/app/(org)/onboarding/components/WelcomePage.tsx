"use client";

import { Button, Input } from "@cap/ui";
import { useRouter } from "next/navigation";
import { startTransition, useId, useState } from "react";
import { toast } from "sonner";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { entryLabelClass } from "../../entry-ui";
import { Base } from "./Base";

export function WelcomePage() {
	const [firstName, setFirstName] = useState("");
	const [lastName, setLastName] = useState("");
	const firstNameId = useId();
	const lastNameId = useId();
	const router = useRouter();
	const rpc = useRpcClient();

	const welcomeMutation = useEffectMutation({
		mutationFn: (data: { firstName: string; lastName?: string }) =>
			rpc.UserCompleteOnboardingStep({
				step: "welcome",
				data,
			}),
		onSuccess: () => {
			startTransition(() => {
				router.push("/onboarding/organization-setup");
				router.refresh();
			});
		},
		onError: () => {
			toast.error("An error occurred, please try again");
		},
	});

	const handleSubmit = async (e: React.FormEvent<HTMLFormElement>) => {
		e.preventDefault();
		welcomeMutation.mutate({ firstName, lastName });
	};

	return (
		<Base
			title="Welcome to Cap"
			description="Let's get you set up."
			hideBackButton
		>
			<form className="flex flex-col gap-5" onSubmit={handleSubmit}>
				<div className="flex flex-col gap-3">
					<div>
						<label htmlFor={firstNameId} className={entryLabelClass}>
							First name
						</label>
						<Input
							id={firstNameId}
							value={firstName}
							disabled={welcomeMutation.isPending}
							onChange={(e) => setFirstName(e.target.value)}
							type="text"
							name="firstName"
							autoComplete="given-name"
							autoFocus
							className="h-10"
							required
						/>
					</div>
					<div>
						<label htmlFor={lastNameId} className={entryLabelClass}>
							Last name
							<span className="font-normal text-fg-2"> optional</span>
						</label>
						<Input
							id={lastNameId}
							value={lastName}
							disabled={welcomeMutation.isPending}
							onChange={(e) => setLastName(e.target.value)}
							type="text"
							name="lastName"
							autoComplete="family-name"
							className="h-10"
						/>
					</div>
				</div>
				<Button
					spinner={welcomeMutation.isPending}
					disabled={!firstName || welcomeMutation.isPending}
					type="submit"
					variant="primary"
					size="lg"
					className="w-full"
				>
					Continue
				</Button>
			</form>
		</Base>
	);
}
