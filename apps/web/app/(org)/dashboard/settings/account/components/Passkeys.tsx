"use client";

import {
	Button,
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import {
	browserSupportsWebAuthn,
	startRegistration,
} from "@simplewebauthn/browser";
import { useMutation } from "@tanstack/react-query";
import { Fingerprint, Trash2 } from "lucide-react";
import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import {
	completePasskeyRegistration,
	getPasskeyRegistrationOptions,
	type PasskeyListItem,
	removePasskey,
} from "@/actions/auth/passkeys";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";
import { isPasskeyCancellation } from "@/lib/passkey-errors";
import {
	SettingsCard,
	SettingsNotice,
	SettingsRow,
	SettingsSection,
	StatusChip,
} from "../../organization/_components/settings-ui";
import { VerifyIdentityDialog } from "./VerifyIdentityDialog";

const MAX_PASSKEYS = 10;

const formatDate = (iso: string) =>
	new Date(iso).toLocaleDateString("en-US", {
		year: "numeric",
		month: "short",
		day: "numeric",
	});

export const Passkeys = ({
	email,
	initialPasskeys,
	loadFailed = false,
}: {
	email: string;
	initialPasskeys: PasskeyListItem[];
	loadFailed?: boolean;
}) => {
	const router = useRouter();
	const [passkeys, setPasskeys] = useState(initialPasskeys);
	// A passkey added elsewhere (the dashboard prompt) arrives through
	// router.refresh() as a new prop, so take the server's list when it changes.
	const [syncedPasskeys, setSyncedPasskeys] = useState(initialPasskeys);
	if (syncedPasskeys !== initialPasskeys) {
		setSyncedPasskeys(initialPasskeys);
		setPasskeys(initialPasskeys);
	}
	const [supported, setSupported] = useState<boolean | null>(null);
	const [verifyOpen, setVerifyOpen] = useState(false);
	const [verifyPurpose, setVerifyPurpose] = useState<"add" | "remove">("add");
	const [pendingRemove, setPendingRemove] = useState<PasskeyListItem | null>(
		null,
	);
	const [grant, setGrant] = useState<string | null>(null);
	const [registering, setRegistering] = useState(false);
	const [readyOpen, setReadyOpen] = useState(false);
	const [removeTarget, setRemoveTarget] = useState<PasskeyListItem | null>(
		null,
	);

	useEffect(() => {
		setSupported(browserSupportsWebAuthn());
	}, []);

	const register = async (stepUpGrant: string) => {
		setRegistering(true);
		try {
			const options = await getPasskeyRegistrationOptions(stepUpGrant);
			if (options.status !== "ok") {
				if (options.status === "verify") {
					setGrant(null);
					setVerifyPurpose("add");
					setVerifyOpen(true);
				} else if (options.status === "rate_limited") {
					toast.error("Too many attempts. Try again in a minute.");
				} else {
					toast.error(`You can add up to ${MAX_PASSKEYS} passkeys.`);
				}
				return;
			}
			let response: Awaited<ReturnType<typeof startRegistration>>;
			try {
				response = await startRegistration({ optionsJSON: options.options });
			} catch (error) {
				if (
					error &&
					typeof error === "object" &&
					(error as { code?: unknown }).code ===
						"ERROR_AUTHENTICATOR_PREVIOUSLY_REGISTERED"
				) {
					toast.error("That passkey is already on your account.");
				} else if (!isPasskeyCancellation(error)) {
					toast.error("Your passkey couldn't be created. Try again.");
				}
				return;
			}
			const result = await completePasskeyRegistration(
				JSON.stringify(response),
			);
			if (result.status === "registered") {
				setPasskeys((current) => [...current, result.passkey]);
				setGrant(null);
				toast.success("Passkey added");
				router.refresh();
				return;
			}
			toast.error(
				result.status === "duplicate"
					? "That passkey is already on your account."
					: result.status === "limit"
						? `You can add up to ${MAX_PASSKEYS} passkeys.`
						: result.status === "rate_limited"
							? "Too many attempts. Try again in a minute."
							: "Your passkey couldn't be verified. Try again.",
			);
		} catch {
			toast.error("Your passkey couldn't be added. Try again.");
		} finally {
			setRegistering(false);
		}
	};

	const removeMutation = useMutation({
		mutationFn: async (input: { passkey: PasskeyListItem; grant: string }) => {
			const result = await removePasskey(input.passkey.id, input.grant);
			return result.status;
		},
		onSuccess: (status, input) => {
			if (status === "verify") {
				setGrant(null);
				setPendingRemove(input.passkey);
				setRemoveTarget(null);
				setVerifyPurpose("remove");
				setVerifyOpen(true);
				return;
			}
			setPasskeys((current) =>
				current.filter((passkey) => passkey.id !== input.passkey.id),
			);
			setRemoveTarget(null);
			setPendingRemove(null);
			if (status === "removed") toast.success("Passkey removed");
			router.refresh();
		},
		onError: () => {
			toast.error("Failed to remove passkey");
		},
	});

	const addPasskey = () => {
		if (grant) {
			register(grant);
			return;
		}
		setVerifyPurpose("add");
		setVerifyOpen(true);
	};

	const confirmRemove = (passkey: PasskeyListItem) => {
		if (grant) {
			removeMutation.mutate({ passkey, grant });
			return;
		}
		setPendingRemove(passkey);
		setRemoveTarget(null);
		setVerifyPurpose("remove");
		setVerifyOpen(true);
	};

	const atLimit = passkeys.length >= MAX_PASSKEYS;

	return (
		<SettingsSection
			title="Passkeys"
			action={
				passkeys.length >= 5 ? (
					<span className="tabular-nums text-caption text-fg-2">
						{passkeys.length} of {MAX_PASSKEYS}
					</span>
				) : null
			}
		>
			<SettingsCard>
				<SettingsRow
					title="Sign in with a passkey"
					description={
						atLimit
							? `You have ${MAX_PASSKEYS} passkeys, the most an account can hold. Remove one to add another.`
							: supported === false
								? "This browser doesn't support passkeys. Open Cap in a recent version of Safari, Chrome, Edge or Firefox to add one."
								: "Use Face ID, Touch ID, Windows Hello or your password manager to sign in, instead of waiting for an email code."
					}
					control={
						<Button
							type="button"
							variant="secondary"
							icon={
								registering ? undefined : <Icon icon={Fingerprint} size={14} />
							}
							disabled={!supported || registering || atLimit}
							spinner={registering}
							spinnerColor="currentColor"
							spinnerBorderColor="rgba(128,128,128,0.25)"
							onClick={addPasskey}
						>
							{registering ? "Creating…" : "Add passkey"}
						</Button>
					}
				/>
				{loadFailed && (
					<div className="px-4 py-3.5 sm:px-5">
						<SettingsNotice tone="danger" role="alert">
							Your passkeys could not be loaded. Refresh the page to try again.
						</SettingsNotice>
					</div>
				)}
				{passkeys.map((passkey) => (
					<div
						className="flex gap-3 justify-between items-center px-4 py-3 sm:px-5"
						key={passkey.id}
					>
						<div className="flex gap-3 items-center min-w-0">
							<div className="flex justify-center items-center rounded-lg size-8 shrink-0 bg-app-sunken text-fg-2">
								<Icon icon={Fingerprint} size={14} />
							</div>
							<div className="min-w-0">
								<div className="flex gap-2 items-center min-w-0">
									<p className="font-medium truncate text-body text-fg-1">
										{passkey.name}
									</p>
									{!passkey.confirmsIdentity && (
										<Tooltip content="Signs you in, but can't confirm changes like a new email.">
											<span className="inline-flex shrink-0">
												<StatusChip>Sign-in only</StatusChip>
												<span className="sr-only">
													. Signs you in, but can't confirm changes like a new
													email.
												</span>
											</span>
										</Tooltip>
									)}
								</div>
								<p className="tabular-nums text-caption text-fg-2">
									Added {formatDate(passkey.createdAt)} ·{" "}
									{passkey.lastUsedAt
										? `last used ${formatDate(passkey.lastUsedAt)}`
										: "never used"}
								</p>
							</div>
						</div>
						<Tooltip content="Remove">
							<AppButton
								variant="ghost"
								square
								className="hit text-fg-3 hover:bg-app-danger-soft hover:text-app-danger-text"
								aria-label={`Remove passkey ${passkey.name}`}
								onClick={() => setRemoveTarget(passkey)}
							>
								<Icon icon={Trash2} size={14} />
							</AppButton>
						</Tooltip>
					</div>
				))}
			</SettingsCard>

			<VerifyIdentityDialog
				open={verifyOpen}
				onOpenChange={setVerifyOpen}
				email={email}
				canUsePasskey={
					passkeys.some((passkey) => passkey.confirmsIdentity) &&
					supported === true
				}
				description={
					verifyPurpose === "remove"
						? "Removing a passkey changes how you can sign in, so we need to check it's you first."
						: "Adding a passkey lets it sign in to your account, so we need to check it's you first."
				}
				onVerified={(stepUpGrant) => {
					setGrant(stepUpGrant);
					setVerifyOpen(false);
					if (verifyPurpose === "remove") {
						if (pendingRemove) {
							removeMutation.mutate({
								passkey: pendingRemove,
								grant: stepUpGrant,
							});
						}
						return;
					}
					setReadyOpen(true);
				}}
			/>

			<Dialog open={readyOpen} onOpenChange={setReadyOpen}>
				<DialogContent>
					<DialogHeader
						icon={<Icon icon={Fingerprint} />}
						description="Your browser will ask you to use Face ID, Touch ID, Windows Hello or your password manager."
					>
						<DialogTitle>Create your passkey</DialogTitle>
					</DialogHeader>
					<DialogFooter>
						<Button
							type="button"
							variant="gray"
							onClick={() => setReadyOpen(false)}
						>
							Cancel
						</Button>
						<Button
							type="button"
							variant="primary"
							icon={<Icon icon={Fingerprint} size={14} />}
							onClick={() => {
								setReadyOpen(false);
								if (grant) register(grant);
							}}
						>
							Create passkey
						</Button>
					</DialogFooter>
				</DialogContent>
			</Dialog>

			<Dialog
				open={removeTarget !== null}
				onOpenChange={(open) => {
					if (!open) setRemoveTarget(null);
				}}
			>
				<DialogContent>
					<DialogHeader icon={<Icon icon={Trash2} />}>
						<DialogTitle>Remove this passkey?</DialogTitle>
						<DialogDescription className="p-0 text-ui text-fg-2">
							<span className="block font-medium truncate text-fg-1">
								{removeTarget?.name}
							</span>
							It will stop working for Cap sign-in. You can still sign in with
							your email, and you can also delete it from your device or
							password manager.
						</DialogDescription>
					</DialogHeader>
					<DialogFooter>
						<Button
							type="button"
							variant="gray"
							onClick={() => setRemoveTarget(null)}
						>
							Cancel
						</Button>
						<Button
							type="button"
							variant="destructive"
							disabled={removeMutation.isPending}
							spinner={removeMutation.isPending}
							spinnerColor="currentColor"
							spinnerBorderColor="rgba(128,128,128,0.25)"
							onClick={() => removeTarget && confirmRemove(removeTarget)}
						>
							{removeMutation.isPending ? "Removing…" : "Remove passkey"}
						</Button>
					</DialogFooter>
				</DialogContent>
			</Dialog>
		</SettingsSection>
	);
};
