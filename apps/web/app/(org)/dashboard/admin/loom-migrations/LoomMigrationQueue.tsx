"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { LoaderCircle } from "lucide-react";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import {
	createConciergeLoomFileUpload,
	finishConciergeLoomFileUpload,
	importFromLoomCsvForConcierge,
	type LoomCsvImportRow,
	type LoomCsvImportRowResult,
	resumeConciergeLoomFileUpload,
} from "@/actions/loom";
import {
	getLoomMigrationOperatorQueue,
	reconcileLoomMigrationInventory,
	updateLoomMigrationStatus,
} from "@/actions/loom-concierge";
import { AppButton } from "@/components/app-ui/button";
import { getClientErrorMessage } from "@/lib/client-error-message";
import type { OperatorLoomMigrationView } from "@/lib/loom-concierge";
import { parseConciergeLoomCsv } from "@/lib/loom-csv";
import {
	LOOM_MIGRATION_STATUS_LABELS,
	type LoomMigrationStatus,
	unwrapLoomMigrationResult,
} from "@/lib/loom-migration-state";
import { uploadWithTarget } from "@/utils/upload-target";

const BATCH_SIZE = 10;
const BATCH_DELAY_MS = 1500;

function delay(ms: number) {
	return new Promise<void>((resolve) => setTimeout(resolve, ms));
}

function QueueItem({ request }: { request: OperatorLoomMigrationView }) {
	const queryClient = useQueryClient();
	const [nextStatus, setNextStatus] = useState<LoomMigrationStatus>(
		request.status,
	);
	const [message, setMessage] = useState(request.capMessage ?? "");
	const [expectedVideoCount, setExpectedVideoCount] = useState(
		request.expectedVideoCount?.toString() ?? "",
	);
	const [importedVideoCount, setImportedVideoCount] = useState(
		request.importedVideoCount.toString(),
	);
	const [verified, setVerified] = useState(false);
	const [deletedRecordingsVerified, setDeletedRecordingsVerified] =
		useState(false);
	const [csvRows, setCsvRows] = useState<LoomCsvImportRow[]>([]);
	const [processedRows, setProcessedRows] = useState(0);
	const [startedRows, setStartedRows] = useState(0);
	const [failedRows, setFailedRows] = useState<LoomCsvImportRowResult[]>([]);
	const [fileLoomUrl, setFileLoomUrl] = useState("");
	const [fileOwnerEmail, setFileOwnerEmail] = useState("");
	const [fileSpaceName, setFileSpaceName] = useState("");
	const [fileTitle, setFileTitle] = useState("");
	const [file, setFile] = useState<File | null>(null);
	const [uploadPercent, setUploadPercent] = useState(0);
	const [previousProcessingStopped, setPreviousProcessingStopped] =
		useState(false);

	useEffect(() => {
		setNextStatus(request.status);
		setMessage(request.capMessage ?? "");
		setExpectedVideoCount(request.expectedVideoCount?.toString() ?? "");
		setImportedVideoCount(request.importedVideoCount.toString());
		setVerified(false);
		setDeletedRecordingsVerified(false);
	}, [
		request.status,
		request.capMessage,
		request.expectedVideoCount,
		request.importedVideoCount,
	]);

	const refresh = () =>
		queryClient.invalidateQueries({ queryKey: ["loom-migration-queue"] });
	const statusMutation = useMutation({
		mutationFn: async () =>
			unwrapLoomMigrationResult(
				await updateLoomMigrationStatus({
					requestId: request.id,
					nextStatus,
					message,
					verified,
					expectedVideoCount:
						expectedVideoCount.trim() === ""
							? null
							: Number(expectedVideoCount),
					importedVideoCount: Number(importedVideoCount),
				}),
			),
		onSuccess: async () => {
			await refresh();
			toast.success("Migration status updated.");
		},
		onError: (error) =>
			toast.error(
				getClientErrorMessage(error, "Could not update the migration status."),
			),
	});
	const reconcileMutation = useMutation({
		mutationFn: async () =>
			unwrapLoomMigrationResult(
				await reconcileLoomMigrationInventory({
					requestId: request.id,
					verified: deletedRecordingsVerified,
				}),
			),
		onSuccess: async ({ removedCount, hasMore }) => {
			setVerified(false);
			setDeletedRecordingsVerified(false);
			await refresh();
			toast.success(
				`Removed ${removedCount} deleted recording entries. ${hasMore ? "More entries remain; reconcile again." : "Check source counts before completing the migration."}`,
			);
		},
		onError: (error) =>
			toast.error(
				getClientErrorMessage(error, "Could not reconcile the recording list."),
			),
	});
	const importMutation = useMutation({
		mutationFn: async () => {
			if (csvRows.length === 0) throw new Error("Choose a Loom CSV first.");
			setProcessedRows(0);
			setStartedRows(0);
			setFailedRows([]);
			let started = 0;
			const failures: LoomCsvImportRowResult[] = [];
			for (let index = 0; index < csvRows.length; index += BATCH_SIZE) {
				const batch = csvRows.slice(index, index + BATCH_SIZE);
				const result = unwrapLoomMigrationResult(
					await importFromLoomCsvForConcierge({
						requestId: request.id,
						rows: batch,
					}),
				);
				started += result.importedCount;
				failures.push(
					...result.results.filter((row) => !row.success || row.error),
				);
				setProcessedRows(index + batch.length);
				setStartedRows(started);
				setFailedRows([...failures]);
				if (index + BATCH_SIZE < csvRows.length) await delay(BATCH_DELAY_MS);
			}
			return { started, failures };
		},
		onSuccess: async (result) => {
			await refresh();
			toast.success(
				`${result.started} imports started. ${result.failures.length} rows need review. Wait for processing and reconcile the library before completion.`,
			);
		},
		onError: async (error) => {
			await refresh();
			toast.error(
				`${getClientErrorMessage(error, "Could not start all imports.")} Check the rows already started before retrying.`,
			);
		},
	});
	const fileMutation = useMutation({
		mutationFn: async () => {
			if (!file || !fileLoomUrl.trim() || !fileOwnerEmail.trim()) {
				throw new Error("Choose an MP4 file, Loom URL, and destination owner.");
			}
			if (!file.name.toLowerCase().endsWith(".mp4")) {
				throw new Error("Choose an MP4 downloaded from Loom.");
			}
			if (file.size === 0) throw new Error("The MP4 file is empty.");
			const prepared = unwrapLoomMigrationResult(
				await createConciergeLoomFileUpload({
					requestId: request.id,
					loomUrl: fileLoomUrl,
					userEmail: fileOwnerEmail,
					spaceName: fileSpaceName,
					videoTitle: fileTitle.trim() || file.name.replace(/\.mp4$/i, ""),
				}),
			);
			setUploadPercent(0);
			await uploadWithTarget({
				target: prepared.uploadTarget,
				body: file,
				fileName: file.name,
				onProgress: ({ loaded, total }) => {
					if (total > 0) setUploadPercent(Math.round((loaded / total) * 100));
				},
			});
			return unwrapLoomMigrationResult(
				await finishConciergeLoomFileUpload({
					requestId: request.id,
					videoId: prepared.videoId,
				}),
			);
		},
		onSuccess: async (result) => {
			await refresh();
			setFile(null);
			setUploadPercent(0);
			toast.success(
				result.status === "started"
					? "Loom file uploaded. Processing has started."
					: "Loom file uploaded. Processing was already underway.",
			);
		},
		onError: async (error) => {
			await refresh();
			toast.error(
				`${getClientErrorMessage(error, "Could not confirm the Loom upload.")} The same Loom URL can be retried after checking its upload.`,
			);
		},
	});
	const resumeFileMutation = useMutation({
		mutationFn: async () =>
			unwrapLoomMigrationResult(
				await resumeConciergeLoomFileUpload({
					requestId: request.id,
					loomUrl: fileLoomUrl,
					userEmail: fileOwnerEmail,
					confirmedPreviousProcessingStopped: previousProcessingStopped,
				}),
			),
		onSuccess: async (result) => {
			await refresh();
			setPreviousProcessingStopped(false);
			toast.success(
				result.status === "started"
					? "Uploaded Loom file processing has started."
					: "Uploaded Loom file processing was already underway.",
			);
		},
		onError: async (error) => {
			await refresh();
			toast.error(
				getClientErrorMessage(
					error,
					"Could not resume processing the Loom file.",
				),
			);
		},
	});
	const filePending = fileMutation.isPending || resumeFileMutation.isPending;

	return (
		<div className="rounded-xl border border-app-line bg-app-surface p-5">
			<div className="flex flex-wrap items-start justify-between gap-3">
				<div>
					<h2 className="text-title-sm font-medium text-fg-1">
						{request.organizationName}
					</h2>
					<p className="mt-1 text-caption text-fg-2">
						{request.requestedByEmail} · {request.organizationId} · Requested{" "}
						{new Date(request.createdAt).toLocaleDateString()}
					</p>
				</div>
				<span className="shrink-0 rounded-full bg-app-sunken px-2 py-0.5 text-micro font-medium text-fg-2">
					{LOOM_MIGRATION_STATUS_LABELS[request.status]}
				</span>
			</div>
			<div className="mt-4 grid gap-2 text-ui text-fg-2 sm:grid-cols-2">
				<p>Loom workspace: {request.workspaceName || "Not provided"}</p>
				<p>
					Loom invite:{" "}
					{request.invitedAt ? "Marked as sent" : "Waiting for customer"}
				</p>
				<p>Videos queued: {request.queuedVideoCount}</p>
				<p>Verified videos: {request.importedVideoCount}</p>
				<p>Imports starting: {request.activeImportCount}</p>
			</div>
			{request.customerNote && (
				<div className="mt-4 rounded-lg bg-app-sunken p-3 text-ui text-fg-2">
					Customer note: {request.customerNote}
				</div>
			)}
			{request.customerReply && (
				<div className="mt-3 rounded-lg bg-app-accent-soft p-3 text-ui text-fg-2">
					Latest customer answer: {request.customerReply}
				</div>
			)}

			<div className="mt-5 border-t border-app-line pt-5">
				<h3 className="text-ui font-medium text-fg-1">
					Import a mapped Loom CSV
				</h3>
				<p className="mt-1 text-caption text-fg-2">
					Use loom_video_url,user_email,space_name. The destination is this Cap
					organization; imports run in batches of 10. Started jobs still need
					terminal processing checks.
				</p>
				<label
					className="mt-3 block text-ui text-fg-2"
					htmlFor={`loom-csv-${request.id}`}
				>
					Loom CSV
				</label>
				<input
					accept=".csv,text/csv"
					className="mt-2 block w-full text-ui text-fg-2"
					disabled={importMutation.isPending || filePending}
					id={`loom-csv-${request.id}`}
					onChange={async (event) => {
						const file = event.target.files?.[0];
						if (!file) return;
						try {
							setCsvRows(parseConciergeLoomCsv(await file.text()));
							setProcessedRows(0);
							setStartedRows(0);
							setFailedRows([]);
						} catch (error) {
							setCsvRows([]);
							toast.error(
								getClientErrorMessage(error, "Could not read the CSV."),
							);
						}
					}}
					type="file"
				/>
				{csvRows.length > 0 && (
					<p className="mt-2 text-caption text-fg-2">
						{csvRows.length} rows ready. Review the source inventory and owner
						mapping before import.
					</p>
				)}
				<AppButton
					className="mt-3"
					disabled={
						importMutation.isPending || filePending || csvRows.length === 0
					}
					onClick={() => importMutation.mutate()}
					variant="dark"
				>
					{importMutation.isPending
						? `Importing ${processedRows}/${csvRows.length}`
						: "Start import"}
				</AppButton>
				{processedRows > 0 && (
					<p className="mt-2 text-caption text-fg-2">
						{startedRows} jobs started;{" "}
						{failedRows.filter((row) => !row.success).length} rows failed to
						start; {failedRows.filter((row) => row.success).length} started rows
						need space mapping.
					</p>
				)}
				{failedRows.length > 0 && (
					<ul className="mt-3 max-h-48 list-inside list-disc overflow-y-auto text-caption text-app-danger-text">
						{failedRows.map((row) => (
							<li key={row.rowNumber}>
								Row {row.rowNumber}
								{row.success && row.spaceName ? ` (${row.spaceName})` : ""}:{" "}
								{row.error || "Could not start import."}
							</li>
						))}
					</ul>
				)}
			</div>

			<form
				className="mt-5 grid gap-3 border-t border-app-line pt-5"
				onSubmit={(event) => {
					event.preventDefault();
					fileMutation.mutate();
				}}
			>
				<h3 className="text-ui font-medium text-fg-1">
					Upload a restricted Loom video
				</h3>
				<p className="text-caption text-fg-2">
					Use this when the CSV import cannot download a video. Download an MP4
					from Loom with an account that has permission, then map it to its Loom
					link and Cap owner. Restricted Library videos may need explicit
					access.
				</p>
				<div className="grid gap-3 sm:grid-cols-2">
					<label
						className="text-ui text-fg-2"
						htmlFor={`loom-file-url-${request.id}`}
					>
						Loom video URL
						<input
							className="mt-1 w-full rounded-lg border border-app-line-strong bg-app-surface px-3 py-2 text-ui text-fg-1 focus-ring"
							id={`loom-file-url-${request.id}`}
							onChange={(event) => {
								setFileLoomUrl(event.target.value);
								setPreviousProcessingStopped(false);
							}}
							placeholder="https://www.loom.com/share/..."
							type="url"
							value={fileLoomUrl}
						/>
					</label>
					<label
						className="text-ui text-fg-2"
						htmlFor={`loom-file-owner-${request.id}`}
					>
						Cap owner email
						<input
							className="mt-1 w-full rounded-lg border border-app-line-strong bg-app-surface px-3 py-2 text-ui text-fg-1 focus-ring"
							id={`loom-file-owner-${request.id}`}
							onChange={(event) => {
								setFileOwnerEmail(event.target.value);
								setPreviousProcessingStopped(false);
							}}
							type="email"
							value={fileOwnerEmail}
						/>
					</label>
					<label
						className="text-ui text-fg-2"
						htmlFor={`loom-file-space-${request.id}`}
					>
						Cap space (optional)
						<input
							className="mt-1 w-full rounded-lg border border-app-line-strong bg-app-surface px-3 py-2 text-ui text-fg-1 focus-ring"
							id={`loom-file-space-${request.id}`}
							onChange={(event) => setFileSpaceName(event.target.value)}
							value={fileSpaceName}
						/>
					</label>
					<label
						className="text-ui text-fg-2"
						htmlFor={`loom-file-title-${request.id}`}
					>
						Video title (defaults to file name)
						<input
							className="mt-1 w-full rounded-lg border border-app-line-strong bg-app-surface px-3 py-2 text-ui text-fg-1 focus-ring"
							id={`loom-file-title-${request.id}`}
							onChange={(event) => setFileTitle(event.target.value)}
							value={fileTitle}
						/>
					</label>
				</div>
				<label
					className="text-ui text-fg-2"
					htmlFor={`loom-file-mp4-${request.id}`}
				>
					Downloaded Loom MP4
					<input
						accept=".mp4,video/mp4"
						className="mt-1 block w-full text-ui text-fg-2"
						id={`loom-file-mp4-${request.id}`}
						onChange={(event) => setFile(event.target.files?.[0] ?? null)}
						type="file"
					/>
				</label>
				<AppButton
					disabled={filePending || importMutation.isPending || !file}
					type="submit"
					variant="dark"
				>
					{fileMutation.isPending
						? `Uploading ${uploadPercent}%`
						: "Upload and process"}
				</AppButton>
				<label className="flex items-start gap-2 text-caption text-fg-2">
					<input
						checked={previousProcessingStopped}
						disabled={filePending}
						onChange={(event) =>
							setPreviousProcessingStopped(event.target.checked)
						}
						type="checkbox"
					/>
					I verified the complete MP4 is uploaded and the previous processing
					has stopped.
				</label>
				<AppButton
					disabled={
						filePending ||
						importMutation.isPending ||
						!previousProcessingStopped ||
						!fileLoomUrl.trim() ||
						!fileOwnerEmail.trim()
					}
					onClick={() => resumeFileMutation.mutate()}
					type="button"
					variant="secondary"
				>
					{resumeFileMutation.isPending
						? "Starting processing..."
						: "Process uploaded file"}
				</AppButton>
				<p className="text-caption text-fg-2">
					Process an existing recording after its MP4 has finished uploading to
					Cap storage. Review its Loom URL and owner first.
				</p>
			</form>

			<form
				className="mt-5 grid gap-4 border-t border-app-line pt-5"
				onSubmit={(event) => {
					event.preventDefault();
					statusMutation.mutate();
				}}
			>
				<h3 className="text-ui font-medium text-fg-1">
					Update customer status
				</h3>
				<div className="grid gap-4 sm:grid-cols-3">
					<div>
						<label
							className="block text-ui text-fg-2"
							htmlFor={`loom-status-${request.id}`}
						>
							Status
						</label>
						<select
							className="mt-2 w-full rounded-lg border border-app-line-strong bg-app-surface px-3 py-2 text-ui text-fg-1 focus-ring"
							id={`loom-status-${request.id}`}
							onChange={(event) => {
								const status = event.target.value as LoomMigrationStatus;
								setNextStatus(status);
								setMessage(
									status === request.status ? (request.capMessage ?? "") : "",
								);
							}}
							value={nextStatus}
						>
							<option value="pending">Pending</option>
							<option value="in_progress">In progress</option>
							<option value="needs_information">Information needed</option>
							<option value="completed">Migration complete</option>
						</select>
					</div>
					<div>
						<label
							className="block text-ui text-fg-2"
							htmlFor={`loom-expected-${request.id}`}
						>
							Expected videos
						</label>
						<input
							className="mt-2 w-full rounded-lg border border-app-line-strong bg-app-surface px-3 py-2 text-ui text-fg-1 focus-ring"
							id={`loom-expected-${request.id}`}
							min={0}
							onChange={(event) => setExpectedVideoCount(event.target.value)}
							type="number"
							value={expectedVideoCount}
						/>
					</div>
					<div>
						<label
							className="block text-ui text-fg-2"
							htmlFor={`loom-imported-${request.id}`}
						>
							Verified imported videos
						</label>
						<input
							className="mt-2 w-full rounded-lg border border-app-line-strong bg-app-surface px-3 py-2 text-ui text-fg-1 focus-ring"
							id={`loom-imported-${request.id}`}
							min={0}
							onChange={(event) => setImportedVideoCount(event.target.value)}
							type="number"
							value={importedVideoCount}
						/>
					</div>
				</div>
				<div>
					<label
						className="block text-ui text-fg-2"
						htmlFor={`loom-message-${request.id}`}
					>
						Message to customer{" "}
						{nextStatus === "needs_information" ? "(required)" : "(optional)"}
					</label>
					<textarea
						className="mt-2 min-h-24 w-full rounded-lg border border-app-line-strong bg-app-surface p-3 text-ui text-fg-1 focus-ring"
						id={`loom-message-${request.id}`}
						maxLength={2000}
						onChange={(event) => setMessage(event.target.value)}
						value={message}
					/>
				</div>
				{nextStatus === "completed" && (
					<label className="flex items-start gap-2 text-ui text-fg-2">
						<input
							checked={verified}
							className="mt-1"
							onChange={(event) => setVerified(event.target.checked)}
							type="checkbox"
						/>
						I checked terminal import results, the source and destination
						counts, and a playback and ownership sample.
					</label>
				)}
				<AppButton
					disabled={
						statusMutation.isPending ||
						reconcileMutation.isPending ||
						importMutation.isPending ||
						filePending ||
						(nextStatus === "completed" && request.activeImportCount > 0)
					}
					type="submit"
					variant="dark"
				>
					Save status
				</AppButton>
			</form>
			<div className="mt-4 space-y-3 border-t border-app-line pt-4">
				<p className="text-ui text-fg-2">
					Remove inventory entries for recordings that no longer exist. Existing
					recordings and source mappings are kept. This does not complete the
					migration.
				</p>
				<label className="flex items-start gap-2 text-ui text-fg-2">
					<input
						checked={deletedRecordingsVerified}
						className="mt-1"
						type="checkbox"
						onChange={(event) =>
							setDeletedRecordingsVerified(event.target.checked)
						}
					/>
					I reconciled deleted recordings against the agreed source list and
					re-imported any missing sources.
				</label>
				<AppButton
					type="button"
					variant="secondary"
					disabled={
						!deletedRecordingsVerified ||
						reconcileMutation.isPending ||
						statusMutation.isPending ||
						importMutation.isPending ||
						filePending ||
						request.activeImportCount > 0
					}
					onClick={() => reconcileMutation.mutate()}
				>
					Reconcile deleted recordings
				</AppButton>
			</div>
		</div>
	);
}

export function LoomMigrationQueue() {
	const queueQuery = useQuery({
		queryKey: ["loom-migration-queue"],
		queryFn: getLoomMigrationOperatorQueue,
		refetchInterval: 20_000,
	});
	return (
		<div className="flex w-full max-w-5xl flex-col gap-5">
			<div>
				<p className="text-ui text-fg-2">
					Process Cap Pro concierge requests, reconcile every import, and update
					customers here.
				</p>
			</div>
			{queueQuery.isPending && (
				<p className="flex items-center gap-2 text-ui text-fg-2">
					<LoaderCircle className="size-4 animate-spin" /> Loading requests…
				</p>
			)}
			{queueQuery.isError && (
				<div className="rounded-lg border border-app-danger-line bg-app-danger-soft p-4 text-ui text-app-danger-text">
					{getClientErrorMessage(
						queueQuery.error,
						"Could not load the migration queue.",
					)}
					<button
						className="ml-2 underline"
						onClick={() => queueQuery.refetch()}
						type="button"
					>
						Try again
					</button>
				</div>
			)}
			{queueQuery.data?.length === 0 && (
				<p className="rounded-xl border border-app-line bg-app-surface p-5 text-ui text-fg-2">
					No active Loom migration requests.
				</p>
			)}
			{queueQuery.data?.map((request) => (
				<QueueItem key={request.id} request={request} />
			))}
		</div>
	);
}
