"use client";

import {
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
} from "@cap/ui";
import type { Organisation } from "@cap/web-domain";
import { faPeopleCarryBox } from "@fortawesome/free-solid-svg-icons/faPeopleCarryBox";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { LoaderCircle } from "lucide-react";
import { useId, useState } from "react";
import { toast } from "sonner";
import {
	answerLoomMigrationQuestion,
	confirmLoomMigrationInvite,
	getLoomMigrationDashboard,
	requestLoomMigration,
} from "@/actions/loom-concierge";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import { getClientErrorMessage } from "@/lib/client-error-message";
import type { LoomMigrationView } from "@/lib/loom-concierge";
import { unwrapLoomMigrationResult } from "@/lib/loom-migration-state";

const textareaClassName =
	"flex px-3 py-2.5 w-full min-h-20 text-[16px] md:text-ui text-fg-1 bg-app-surface rounded-lg border border-app-line-strong transition-[border-color,box-shadow] duration-150 ease-snap outline-none resize-y placeholder:text-fg-3 hover:border-gray-a8 focus:border-app-accent focus:shadow-[0_0_0_3px_var(--app-accent-soft)]";

function statusCopy(request: LoomMigrationView) {
	if (request.status === "completed") {
		const finished = request.completedAt
			? new Date(request.completedAt).toLocaleDateString()
			: null;
		return {
			title: "Loom migration complete",
			body: `${request.importedVideoCount} ${request.importedVideoCount === 1 ? "video" : "videos"} moved${finished ? ` on ${finished}` : ""}.`,
		};
	}
	if (request.status === "needs_information") {
		return {
			title: "We need a little more information",
			body: "Reply below so we can keep moving your videos.",
		};
	}
	if (request.status === "in_progress") {
		return {
			title: "Moving your Loom videos",
			body: "We'll email you when everything has been checked.",
		};
	}
	if (!request.invitedAt) {
		return {
			title: "Loom migration requested",
			body: "Next, invite hello@cap.so to your Loom workspace with download permission.",
		};
	}
	return {
		title: "Loom migration requested",
		body: "We'll review your workspace and email you with next steps.",
	};
}

export function LoomConciergeRow({
	organizationId,
}: {
	organizationId: Organisation.OrganisationId;
}) {
	const queryClient = useQueryClient();
	const [dialogOpen, setDialogOpen] = useState(false);
	const [workspaceName, setWorkspaceName] = useState("");
	const [note, setNote] = useState("");
	const [answer, setAnswer] = useState("");
	const workspaceNameId = useId();
	const noteId = useId();
	const answerId = useId();

	const queryKey = ["loom-concierge", organizationId];
	const migrationQuery = useQuery({
		queryKey,
		queryFn: () => getLoomMigrationDashboard(organizationId),
		refetchInterval: 60_000,
	});
	const refresh = () => queryClient.invalidateQueries({ queryKey });

	const requestMutation = useMutation({
		mutationFn: async () =>
			unwrapLoomMigrationResult(
				await requestLoomMigration({ organizationId, workspaceName, note }),
			),
		onSuccess: async () => {
			await refresh();
			setDialogOpen(false);
			setWorkspaceName("");
			setNote("");
			toast.success("Migration requested");
		},
		onError: (error) =>
			toast.error(
				getClientErrorMessage(error, "Could not request a Loom migration."),
			),
	});
	const inviteMutation = useMutation({
		mutationFn: async (requestId: string) =>
			unwrapLoomMigrationResult(await confirmLoomMigrationInvite(requestId)),
		onSuccess: async () => {
			await refresh();
			toast.success("Thanks, we'll take it from here");
		},
		onError: (error) =>
			toast.error(
				getClientErrorMessage(error, "Could not confirm your Loom invite."),
			),
	});
	const answerMutation = useMutation({
		mutationFn: async (input: { requestId: string; answer: string }) =>
			unwrapLoomMigrationResult(await answerLoomMigrationQuestion(input)),
		onSuccess: async () => {
			setAnswer("");
			await refresh();
			toast.success("Reply sent");
		},
		onError: (error) =>
			toast.error(getClientErrorMessage(error, "Could not send your reply.")),
	});

	if (!migrationQuery.data?.isPro) return null;

	const requests = migrationQuery.data.requests;
	const request =
		requests.find((item) => item.status !== "completed") ?? requests[0];
	const copy = request
		? statusCopy(request)
		: {
				title: "Moving a whole Loom workspace?",
				body: "We'll move it for you, keeping owners and spaces. Included with Cap Pro.",
			};

	return (
		<>
			<div className="flex flex-col gap-4 p-5 rounded-xl border bg-app-surface border-app-line">
				<div className="flex flex-col gap-4 justify-between sm:flex-row sm:items-center">
					<div className="flex gap-4 items-start sm:items-center">
						<div className="flex flex-shrink-0 justify-center items-center rounded-lg size-10 bg-app-sunken text-fg-2">
							<FontAwesomeIcon className="size-4" icon={faPeopleCarryBox} />
						</div>
						<div className="flex flex-col gap-1.5">
							<p className="font-medium text-ui text-fg-1">{copy.title}</p>
							<p className="text-caption text-fg-2">{copy.body}</p>
						</div>
					</div>
					{(!request || request.status === "completed") && (
						<AppButton
							type="button"
							variant="secondary"
							className="self-start sm:self-auto [@media(pointer:coarse)]:h-10"
							onClick={() => setDialogOpen(true)}
						>
							{request ? "Request another" : "Request migration"}
						</AppButton>
					)}
					{request?.status === "pending" && !request.invitedAt && (
						<AppButton
							type="button"
							variant="secondary"
							className="self-start sm:self-auto [@media(pointer:coarse)]:h-10"
							disabled={inviteMutation.isPending}
							onClick={() => inviteMutation.mutate(request.id)}
						>
							{inviteMutation.isPending && (
								<Icon
									icon={LoaderCircle}
									size={16}
									className="motion-safe:animate-spin"
								/>
							)}
							I've sent the invite
						</AppButton>
					)}
				</div>

				{request?.status === "needs_information" && (
					<form
						className="flex flex-col gap-3 sm:pl-14"
						onSubmit={(event) => {
							event.preventDefault();
							answerMutation.mutate({ requestId: request.id, answer });
						}}
					>
						{request.capMessage && (
							<p className="whitespace-pre-wrap text-body text-fg-1">
								{request.capMessage}
							</p>
						)}
						<label htmlFor={answerId} className="sr-only">
							Your reply
						</label>
						<textarea
							id={answerId}
							className={textareaClassName}
							maxLength={2000}
							placeholder="Your reply"
							value={answer}
							onChange={(event) => setAnswer(event.target.value)}
						/>
						<AppButton
							type="submit"
							variant="dark"
							className="self-end [@media(pointer:coarse)]:h-10"
							disabled={answerMutation.isPending || !answer.trim()}
						>
							{answerMutation.isPending && (
								<Icon
									icon={LoaderCircle}
									size={16}
									className="motion-safe:animate-spin"
								/>
							)}
							Send reply
						</AppButton>
					</form>
				)}
			</div>

			<Dialog open={dialogOpen} onOpenChange={setDialogOpen}>
				<DialogContent>
					<DialogHeader description="We'll move your Loom videos into this organization.">
						<DialogTitle>Request Loom migration</DialogTitle>
					</DialogHeader>
					<form
						onSubmit={(event) => {
							event.preventDefault();
							requestMutation.mutate();
						}}
					>
						<div className="flex flex-col gap-5 p-5">
							<div className="flex flex-col gap-1.5">
								<label
									htmlFor={workspaceNameId}
									className="font-medium text-ui text-fg-1"
								>
									Loom workspace name
								</label>
								<Input
									id={workspaceNameId}
									maxLength={255}
									placeholder="Optional"
									value={workspaceName}
									onChange={(event) => setWorkspaceName(event.target.value)}
								/>
								<p className="text-caption text-fg-2">
									Next you'll invite hello@cap.so to it with download
									permission.
								</p>
							</div>
							<div className="flex flex-col gap-1.5">
								<label
									htmlFor={noteId}
									className="font-medium text-ui text-fg-1"
								>
									Notes
								</label>
								<textarea
									id={noteId}
									className={textareaClassName}
									maxLength={2000}
									placeholder="Roughly how many videos, which spaces matter most"
									value={note}
									onChange={(event) => setNote(event.target.value)}
								/>
							</div>
						</div>
						<DialogFooter>
							<AppButton
								type="button"
								variant="secondary"
								className="[@media(pointer:coarse)]:h-10"
								onClick={() => setDialogOpen(false)}
							>
								Cancel
							</AppButton>
							<AppButton
								type="submit"
								variant="primary"
								className="[@media(pointer:coarse)]:h-10"
								disabled={requestMutation.isPending}
							>
								{requestMutation.isPending && (
									<Icon
										icon={LoaderCircle}
										size={16}
										className="motion-safe:animate-spin"
									/>
								)}
								Request migration
							</AppButton>
						</DialogFooter>
					</form>
				</DialogContent>
			</Dialog>
		</>
	);
}
