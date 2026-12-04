"use client";

import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
} from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import { Users } from "lucide-react";
import { useRouter } from "next/navigation";
import { useEffect, useId, useState } from "react";
import { toast } from "sonner";
import {
	dismissTeamPathCard,
	startTeamWorkspace,
} from "@/actions/organization/team-path";
import { trackEvent } from "@/app/utils/analytics";
import { useInAppCheckout } from "@/components/pages/checkout/useInAppCheckout";
import { MAX_CHECKOUT_QUANTITY } from "@/lib/checkout-quantity";
import type { TeamPathOffer } from "@/lib/team-path";

const EMAIL_PATTERN = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;
const MAX_CARD_INVITES = 20;

function parseEmails(value: string) {
	return Array.from(
		new Set(
			value
				.split(/[\s,;]+/)
				.map((email) => email.trim().toLowerCase())
				.filter(Boolean),
		),
	);
}

export function TeamPathCard({ offer }: { offer: TeamPathOffer | null }) {
	const [hidden, setHidden] = useState(false);
	const [open, setOpen] = useState(false);
	const [held, setHeld] = useState(offer);

	useEffect(() => {
		if (offer) setHeld(offer);
	}, [offer]);

	const viewedPeople = offer?.people;
	useEffect(() => {
		if (viewedPeople)
			trackEvent("team_path_card_viewed", { people: viewedPeople });
	}, [viewedPeople]);

	if (!held) return null;

	const notNow = () => {
		setHidden(true);
		dismissTeamPathCard().catch(() => {});
	};

	const start = () => {
		trackEvent("team_path_opened", { people: held.people });
		setOpen(true);
	};

	return (
		<>
			{offer && !hidden && (
				<section
					aria-label="Shared workspace"
					className="flex flex-col gap-3 p-4 mb-6 rounded-xl border shadow-[0_1px_2px_rgba(0,0,0,0.04)] animate-in fade-in border-gray-3 bg-gray-1 sm:flex-row sm:items-center"
				>
					<div className="flex flex-1 gap-3 items-start min-w-0 sm:items-center">
						<span className="flex justify-center items-center rounded-lg size-9 shrink-0 bg-gray-3 text-gray-11">
							<Users className="size-4" aria-hidden />
						</span>
						<div className="flex flex-col min-w-0">
							<p className="text-sm font-medium leading-5 text-gray-12">
								{offer.people} other people at {offer.domain} have Cap accounts
							</p>
							<p className="text-[13px] leading-5 text-gray-10 text-pretty">
								Bring everyone into one shared workspace so your team's
								recordings live in one place.
							</p>
						</div>
					</div>
					<div className="flex gap-2 justify-end shrink-0">
						<Button type="button" size="sm" variant="gray" onClick={notNow}>
							Not now
						</Button>
						<Button type="button" size="sm" variant="dark" onClick={start}>
							Set up a workspace
						</Button>
					</div>
				</section>
			)}
			<TeamWorkspaceDialog
				offer={held}
				open={open}
				onOpenChange={setOpen}
				onFinished={() => setHidden(true)}
			/>
		</>
	);
}

function TeamWorkspaceDialog({
	offer,
	open,
	onOpenChange,
	onFinished,
}: {
	offer: TeamPathOffer;
	open: boolean;
	onOpenChange: (open: boolean) => void;
	onFinished: () => void;
}) {
	const router = useRouter();
	const checkout = useInAppCheckout();
	const formId = useId();
	const nameId = useId();
	const emailsId = useId();
	const [workspaceName, setWorkspaceName] = useState(offer.workspaceName);
	const [emailInput, setEmailInput] = useState("");
	const [error, setError] = useState<string | null>(null);
	const [invited, setInvited] = useState<string[] | null>(null);

	const send = useMutation({
		mutationFn: (input: { workspaceName: string; emails: string[] }) =>
			startTeamWorkspace(input),
		onSuccess: (result) => {
			if (!result.ok) {
				setError(
					result.reason === "invalid"
						? "Check the workspace name and emails, then try again."
						: result.reason === "unavailable"
							? "This workspace can't be set up from here. Try Settings, Organization."
							: (result.message ?? "Invites couldn't be sent. Try again."),
				);
				return;
			}
			if (result.failed.length > 0) {
				toast.warning(`Couldn't email ${result.failed.join(", ")}`);
			}
			if (result.notEmailed.length > 0) {
				toast.warning(
					`Invites created but not emailed. Share the invite links with ${result.notEmailed.join(", ")}`,
				);
			}
			setInvited(result.invited);
		},
		onError: () => setError("Invites couldn't be sent. Try again."),
	});

	const close = (next: boolean) => {
		if (next || send.isPending) return;
		onOpenChange(false);
		if (invited) {
			onFinished();
			router.refresh();
		}
	};

	const submit = () => {
		const name = workspaceName.trim();
		const emails = parseEmails(emailInput);
		const invalid = emails.filter((email) => !EMAIL_PATTERN.test(email));
		if (!name) return setError("Give your workspace a name.");
		if (emails.length === 0) return setError("Add at least one email.");
		if (invalid.length > 0) return setError(`Check ${invalid.join(", ")}`);
		if (emails.length > MAX_CARD_INVITES)
			return setError(`Invite up to ${MAX_CARD_INVITES} people at a time.`);
		setError(null);
		send.mutate({ workspaceName: name, emails });
	};

	const seats = Math.min((invited?.length ?? 0) + 1, MAX_CHECKOUT_QUANTITY);

	const openCheckout = () => {
		trackEvent("team_path_checkout_opened", { seats });
		checkout?.open({ plan: "monthly", seats, source: "team_path" });
	};

	return (
		<Dialog open={open} onOpenChange={close}>
			<DialogContent className="p-0 w-full max-w-md rounded-xl border bg-gray-2 border-gray-4">
				{invited ? (
					<>
						<DialogHeader
							icon={<Users className="size-4" />}
							description={`${invited.length === 1 ? "Your teammate joins" : "Your teammates join"} ${workspaceName.trim()} when they accept the invite.`}
						>
							<DialogTitle>Invites sent</DialogTitle>
						</DialogHeader>
						<div className="p-5">
							<div className="flex flex-col gap-1 p-3 rounded-lg border border-gray-4 bg-gray-1">
								<p className="text-sm font-medium text-gray-12">
									Give your team Pro
								</p>
								<p className="text-xs text-gray-10">
									Add a Pro seat for you and each person you invited. You can
									assign seats any time in Settings, Organization.
								</p>
							</div>
						</div>
						<DialogFooter className="p-5 border-t border-gray-4">
							<Button
								type="button"
								size="sm"
								variant="gray"
								onClick={() => close(false)}
							>
								Done
							</Button>
							{checkout ? (
								<Button
									type="button"
									size="sm"
									variant="dark"
									spinner={checkout.pending}
									disabled={checkout.pending}
									onMouseEnter={checkout.warm}
									onFocus={checkout.warm}
									onClick={openCheckout}
								>
									Get {seats} Pro {seats === 1 ? "seat" : "seats"}
								</Button>
							) : (
								<Button href="/pricing" size="sm" variant="dark">
									See Pro plans
								</Button>
							)}
						</DialogFooter>
					</>
				) : (
					<>
						<DialogHeader
							icon={<Users className="size-4" />}
							description="Name the workspace and invite your teammates. Everything they record can live in one place."
						>
							<DialogTitle>Set up a team workspace</DialogTitle>
						</DialogHeader>
						<form
							id={formId}
							className="flex flex-col gap-4 p-5"
							onSubmit={(event) => {
								event.preventDefault();
								submit();
							}}
						>
							<div className="flex flex-col gap-1.5">
								<label
									htmlFor={nameId}
									className="text-sm font-medium text-gray-12"
								>
									Workspace name
								</label>
								<Input
									id={nameId}
									value={workspaceName}
									maxLength={100}
									onChange={(event) => setWorkspaceName(event.target.value)}
								/>
							</div>
							<div className="flex flex-col gap-1.5">
								<label
									htmlFor={emailsId}
									className="text-sm font-medium text-gray-12"
								>
									Teammates' emails
								</label>
								<Input
									id={emailsId}
									value={emailInput}
									placeholder={`name@${offer.domain}, another@${offer.domain}`}
									autoComplete="off"
									onChange={(event) => setEmailInput(event.target.value)}
								/>
								<p className="text-xs text-gray-10">
									Separate emails with commas. Each person gets an invite to
									accept.
								</p>
							</div>
							{error && (
								<p role="alert" className="text-xs text-red-500">
									{error}
								</p>
							)}
						</form>
						<DialogFooter className="p-5 border-t border-gray-4">
							<Button
								type="button"
								size="sm"
								variant="gray"
								disabled={send.isPending}
								onClick={() => close(false)}
							>
								Cancel
							</Button>
							<Button
								type="submit"
								form={formId}
								size="sm"
								variant="dark"
								spinner={send.isPending}
								disabled={send.isPending || emailInput.trim() === ""}
							>
								Send invites
							</Button>
						</DialogFooter>
					</>
				)}
			</DialogContent>
		</Dialog>
	);
}
