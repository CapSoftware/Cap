"use client";

import type { userSelectProps } from "@cap/database/auth/session";
import { Button, LoadingSpinner, LogoBadge } from "@cap/ui";
import { AlertCircle } from "lucide-react";
import { useRouter } from "next/navigation";
import { signOut } from "next-auth/react";
import { useState } from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { EntrySurface } from "../../entry-surface";
import { EntryHeading, entryCardClass, entryPageClass } from "../../entry-ui";

type InviteAcceptProps = {
	inviteId: string;
	organizationName: string;
	inviterName: string;
	isValid: boolean;
	user: typeof userSelectProps | null;
};

type InviteError = "wrong-account" | "failed";

export function InviteAccept({
	inviteId,
	organizationName,
	inviterName,
	isValid,
	user,
}: InviteAcceptProps) {
	const router = useRouter();
	const [pending, setPending] = useState<"accept" | "decline" | null>(null);
	const [invalid, setInvalid] = useState(!isValid);
	const [error, setError] = useState<InviteError | null>(null);
	const loginHref = `/login?next=${encodeURIComponent(`/invite/${inviteId}`)}`;

	const switchAccount = () => signOut({ callbackUrl: loginHref });

	const respond = async (action: "accept" | "decline") => {
		if (pending) return;
		setPending(action);
		setError(null);
		try {
			const response = await fetch(`/api/invite/${action}`, {
				method: "POST",
				headers: { "Content-Type": "application/json" },
				body: JSON.stringify({ inviteId }),
			});

			if (response.ok) {
				if (action === "accept") {
					toast.success(`You joined ${organizationName}`);
					router.push("/dashboard");
				} else {
					toast.success("Invite declined");
					router.push("/");
				}
				return;
			}

			if (response.status === 404) setInvalid(true);
			else if (response.status === 403) setError("wrong-account");
			else setError("failed");
		} catch {
			setError("failed");
		}
		setPending(null);
	};

	return (
		<div data-app-surface="" className={entryPageClass}>
			<EntrySurface />
			<div className="flex justify-center my-auto w-full">
				<div className={`${entryCardClass} text-center`}>
					<LogoBadge className="mx-auto size-10" />
					{invalid ? (
						<>
							<EntryHeading title="This invite is no longer valid">
								Ask {inviterName} to send a new one.
							</EntryHeading>
							<div className="flex flex-col gap-2 mt-7">
								<Button href="/dashboard" variant="primary" size="lg">
									Go to Cap
								</Button>
							</div>
						</>
					) : (
						<>
							<EntryHeading
								title={
									<span className="break-words">Join {organizationName}</span>
								}
							>
								{inviterName} invited you to their Cap workspace.
							</EntryHeading>

							{error && (
								<p
									role="alert"
									className="flex gap-1.5 justify-center items-center mt-5 text-caption text-app-danger-text"
								>
									<Icon icon={AlertCircle} size={14} className="shrink-0" />
									{error === "wrong-account"
										? "This invite was sent to a different email."
										: "Something went wrong. Try again."}
								</p>
							)}

							<div className="flex flex-col gap-2 mt-7">
								{user ? (
									<>
										<Button
											variant="primary"
											size="lg"
											onClick={() => respond("accept")}
											disabled={pending !== null}
											spinner={pending === "accept"}
										>
											Accept invite
										</Button>
										<AppButton
											variant="ghost"
											size="lg"
											onClick={() => respond("decline")}
											disabled={pending !== null}
										>
											{pending === "decline" && (
												<LoadingSpinner
													size={14}
													thickness={2}
													color="currentColor"
													borderColor="color-mix(in srgb, currentColor 25%, transparent)"
												/>
											)}
											Decline
										</AppButton>
									</>
								) : (
									<Button href={loginHref} variant="primary" size="lg">
										Sign in to accept
									</Button>
								)}
							</div>

							{user && (
								<p className="mt-5 text-caption text-fg-2 break-words">
									Signed in as {user.email} ·{" "}
									<button
										type="button"
										onClick={switchAccount}
										className="rounded-sm text-fg-1 underline underline-offset-2 focus-ring"
									>
										Use another account
									</button>
								</p>
							)}
						</>
					)}
				</div>
			</div>
		</div>
	);
}
