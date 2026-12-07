"use client";

import { buildEnv } from "@cap/env";
import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
	Select,
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectTrigger,
	SelectValue,
	Table,
	TableBody,
	TableCell,
	TableHead,
	TableHeader,
	TableRow,
} from "@cap/ui";
import { Folder } from "@cap/web-domain";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { motion } from "framer-motion";
import {
	CircleCheck,
	Download,
	FileSpreadsheet,
	Link as LinkIcon,
	type LucideIcon,
	TriangleAlert,
	Upload,
} from "lucide-react";
import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import {
	type ChangeEvent,
	type DragEvent,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import {
	getLoomImportFolders,
	importFromLoom,
	importFromLoomCsv,
	type LoomCsvImportResult,
	type LoomCsvImportRowResult,
} from "@/actions/loom";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { Icon } from "@/components/app-ui/icon";
import { UpgradeModal } from "@/components/UpgradeModal";
import {
	formatLoomCsvCell,
	isLoomCsvResultsFile,
	LOOM_CSV_RESULTS_HEADERS,
	MAX_LOOM_CSV_IMPORT_ROWS,
	parseLoomCsvRecords,
	readLoomCsvCell,
} from "@/lib/loom-csv";
import {
	type LoomImportDestination,
	loomImportDestinationHref,
	loomImportPageHref,
} from "@/lib/loom-import-destination";
import { buildMoveFolderDestinationRows } from "@/lib/move-items";
import {
	canManageOrganizationSettings,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import { LoomAgentPromptRow } from "./LoomAgentPromptRow";
import { LoomConciergeRow } from "./LoomConciergeRow";
import { LoomImportStatus } from "./LoomImportStatus";

type Mode = "single" | "csv";

type CsvData = {
	fileName: string;
	headers: string[];
	rows: string[][];
};

type Mapping = {
	loomUrl?: string;
	userEmail?: string;
	spaceName?: string;
};

type MappedRow = {
	rowNumber: number;
	loomUrl: string;
	userEmail: string;
	spaceName: string;
};

const LOOM_CSV_TEMPLATE =
	"loom_video_url,user_email,space_name\nhttps://www.loom.com/share/0123456789abcdef,user@example.com,Sales\n";

const ROOT_FOLDER_VALUE = "__cap_root_folder__";

const OPTIONAL_COLUMN_VALUE = "__cap_skip_column__";
const MAX_SPACE_NAME_LENGTH = 255;
const LOOM_CSV_BATCH_SIZE = 10;
const LOOM_CSV_BATCH_DELAY_MS = 1500;
const LOOM_CSV_RETRY_DELAY_MS = 30000;
const LOOM_CSV_MAX_RETRY_DELAY_MS = 240000;
const LOOM_CSV_MAX_RETRIES = 4;
const LOOM_CSV_BULK_PRIORITY_ROWS = 500;
const LOOM_CONCIERGE_ANCHOR = "loom-concierge";
const LOOM_CSV_NOT_ATTEMPTED_MESSAGE = "Not attempted.";
const LOOM_CSV_LIMIT_MESSAGE = `CSV imports are limited to ${MAX_LOOM_CSV_IMPORT_ROWS.toLocaleString("en-US")} videos at a time. ${
	buildEnv.NEXT_PUBLIC_IS_CAP
		? "Request a concierge migration for larger libraries."
		: "Split the file into smaller batches."
}`;
const LOOM_CSV_PERMISSION_MESSAGE =
	"Only organization admins and owners can import Loom videos from a CSV.";

function delay(ms: number) {
	return new Promise<void>((resolve) => setTimeout(resolve, ms));
}

function chunkRows<T>(rows: T[], size: number) {
	const chunks: T[][] = [];
	for (let index = 0; index < rows.length; index += size) {
		chunks.push(rows.slice(index, index + size));
	}
	return chunks;
}

function buildCsvImportResult(
	results: LoomCsvImportRowResult[],
	error?: string,
): LoomCsvImportResult {
	const importedCount = results.filter((row) => row.success).length;
	const failedCount = results.length - importedCount;

	return {
		success: importedCount > 0,
		importedCount,
		failedCount,
		results,
		error:
			error ??
			(importedCount > 0 ? undefined : "No Loom videos were imported."),
	};
}

function buildRowFailure(
	row: MappedRow,
	error: string,
): LoomCsvImportRowResult {
	return {
		rowNumber: row.rowNumber,
		userEmail: row.userEmail,
		spaceName: row.spaceName || undefined,
		success: false,
		error,
	};
}

function withNotAttemptedRows(
	rows: MappedRow[],
	results: LoomCsvImportRowResult[],
): LoomCsvImportRowResult[] {
	const attempted = new Set(results.map((row) => row.rowNumber));
	const missing = rows.filter((row) => !attempted.has(row.rowNumber));
	if (missing.length === 0) return results;

	return [
		...results,
		...missing.map((row) =>
			buildRowFailure(row, LOOM_CSV_NOT_ATTEMPTED_MESSAGE),
		),
	].sort((a, b) => a.rowNumber - b.rowNumber);
}

function retryableBatchRows(
	batch: MappedRow[],
	results: LoomCsvImportRowResult[],
) {
	const retryable = new Set(
		results
			.filter(
				(row) =>
					!row.success && row.errorCode === "loom_temporarily_unavailable",
			)
			.map((row) => row.rowNumber),
	);
	return batch.filter((row) => retryable.has(row.rowNumber));
}

function importErrorMessage(error: unknown) {
	return error instanceof Error && error.message
		? error.message
		: "The import request failed for this batch.";
}

function buildResultsCsv(
	results: LoomCsvImportRowResult[],
	sourceRows: MappedRow[],
) {
	const rowsByNumber = new Map(sourceRows.map((row) => [row.rowNumber, row]));
	const lines = [
		LOOM_CSV_RESULTS_HEADERS,
		...results.map((row) => [
			String(row.rowNumber),
			rowsByNumber.get(row.rowNumber)?.loomUrl ?? "",
			row.userEmail,
			row.spaceName ?? "",
			row.success
				? "started"
				: row.error === LOOM_CSV_NOT_ATTEMPTED_MESSAGE
					? "not_attempted"
					: "failed",
			row.error ?? "",
		]),
	];
	return `${lines.map((line) => line.map(formatLoomCsvCell).join(",")).join("\n")}\n`;
}

function parseCsv(text: string, fileName: string): CsvData {
	const records = parseLoomCsvRecords(text);
	const headers = records[0]?.map((header) => header.trim()) ?? [];
	const dataRows = records
		.slice(1)
		.filter((row) => row.some((cell) => cell.trim().length > 0));
	const rows = isLoomCsvResultsFile(headers)
		? dataRows.map((row) => row.map(readLoomCsvCell))
		: dataRows;

	if (headers.length === 0) {
		throw new Error("No CSV headers found.");
	}

	return { fileName, headers, rows };
}

function normalizeHeader(value: string) {
	return value.toLowerCase().replace(/[^a-z0-9]/g, "");
}

function guessColumn(headers: string[], candidates: string[]) {
	const normalizedHeaders = headers.map(normalizeHeader);
	const directMatch = normalizedHeaders.findIndex((header) =>
		candidates.includes(header),
	);
	if (directMatch !== -1) return String(directMatch);

	const partialMatch = normalizedHeaders.findIndex((header) =>
		candidates.some((candidate) => header.includes(candidate)),
	);
	return partialMatch === -1 ? undefined : String(partialMatch);
}

function isLoomUrl(value: string) {
	try {
		return /(^|\.)loom\.com$/.test(new URL(value.trim()).hostname);
	} catch {
		return false;
	}
}

function isEmail(value: string) {
	return /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(value);
}

function isValidSpaceName(value: string) {
	return value.length <= MAX_SPACE_NAME_LENGTH;
}

function pluralize(count: number, singular: string, plural: string) {
	return count === 1 ? singular : plural;
}

const LoomMark = ({ size = 18 }: { size?: number }) => (
	<svg
		xmlns="http://www.w3.org/2000/svg"
		width={size}
		height={size}
		viewBox="0 0 16 16"
		fill="none"
		role="img"
		aria-label="Loom"
	>
		<path
			fill="#625DF5"
			d="M15 7.222h-4.094l3.546-2.047-.779-1.35-3.545 2.048 2.046-3.546-1.349-.779L8.78 5.093V1H7.22v4.094L5.174 1.548l-1.348.779 2.046 3.545-3.545-2.046-.779 1.348 3.546 2.047H1v1.557h4.093l-3.545 2.047.779 1.35 3.545-2.047-2.047 3.545 1.35.779 2.046-3.546V15h1.557v-4.094l2.047 3.546 1.349-.779-2.047-3.546 3.545 2.047.779-1.349-3.545-2.046h4.093L15 7.222zm-7 2.896a2.126 2.126 0 110-4.252 2.126 2.126 0 010 4.252z"
		/>
	</svg>
);

export const ImportLoomPage = ({
	initialDestination = {},
}: {
	initialDestination?: LoomImportDestination;
}) => {
	const { user, activeOrganization, spacesData } = useDashboardContext();
	const router = useRouter();
	const queryClient = useQueryClient();
	const searchParams = useSearchParams();
	const prefilledLoomUrl = searchParams?.get("url")?.trim() ?? "";
	const prefilledMode: Mode =
		searchParams?.get("mode") === "csv" ? "csv" : "single";

	const currentMember = activeOrganization?.members.find(
		(member) => member.userId === user?.id,
	);
	const currentRole = getEffectiveOrganizationRole({
		userId: user?.id,
		ownerId: activeOrganization?.organization.ownerId,
		memberRole: currentMember?.role,
	});
	const canUseCsvImport = canManageOrganizationSettings(currentRole);

	const [mode, setMode] = useState<Mode>(prefilledMode);
	const activeMode = canUseCsvImport ? mode : "single";
	const [upgradeModalOpen, setUpgradeModalOpen] = useState(!user?.isPro);

	const [selectedFolderId, setSelectedFolderId] = useState(
		initialDestination.folderId ?? ROOT_FOLDER_VALUE,
	);
	const destinationInputId = useId();
	const loomUrlInputId = useId();
	const loomUrlHintId = useId();
	const loomUrlErrorId = useId();
	const orgId = activeOrganization?.organization.id;
	const spaceId = initialDestination.spaceId;
	const foldersQuery = useQuery({
		queryKey: ["loom-import-folders", user.id, orgId, spaceId],
		queryFn: () =>
			orgId ? getLoomImportFolders({ orgId, spaceId }) : Promise.resolve([]),
		enabled: Boolean(orgId) && activeMode === "single",
	});
	const folderRows = useMemo(
		() => buildMoveFolderDestinationRows(foldersQuery.data ?? []),
		[foldersQuery.data],
	);
	const destination: LoomImportDestination = {
		folderId:
			selectedFolderId === ROOT_FOLDER_VALUE
				? undefined
				: Folder.FolderId.make(selectedFolderId),
		spaceId,
	};
	const rootLabel = !spaceId
		? "My Caps"
		: spaceId === orgId
			? (activeOrganization?.organization.name ?? "Organization")
			: (spacesData?.find((space) => space.id === spaceId)?.name ?? "Space");
	const selectedFolder = folderRows.find(
		(folder) => folder.id === selectedFolderId,
	);
	const destinationAvailable =
		foldersQuery.isSuccess &&
		(selectedFolderId === ROOT_FOLDER_VALUE || Boolean(selectedFolder));
	const destinationLabel = selectedFolder
		? `${rootLabel} / ${selectedFolder.path}`
		: rootLabel;
	const importPageHref = loomImportPageHref(destination);

	const [loomUrl, setLoomUrl] = useState(prefilledLoomUrl);
	const [isImporting, setIsImporting] = useState(false);

	const inputRef = useRef<HTMLInputElement>(null);
	const [csvData, setCsvData] = useState<CsvData | null>(null);
	const [mapping, setMapping] = useState<Mapping>({});
	const [isDragOver, setIsDragOver] = useState(false);
	const [confirmOpen, setConfirmOpen] = useState(false);
	const [isCsvImporting, setIsCsvImporting] = useState(false);
	const [csvImportProgress, setCsvImportProgress] = useState(0);
	const [result, setResult] = useState<LoomCsvImportResult | null>(null);
	const importRowsRef = useRef<MappedRow[]>([]);

	const selectedColumnValues = [
		mapping.loomUrl,
		mapping.userEmail,
		mapping.spaceName,
	].filter((value) => value !== undefined);
	const selectedColumnsConflict =
		new Set(selectedColumnValues).size !== selectedColumnValues.length;

	const mappedRows = useMemo<MappedRow[]>(() => {
		if (
			!csvData ||
			mapping.loomUrl === undefined ||
			mapping.userEmail === undefined
		) {
			return [];
		}

		const loomIndex = Number(mapping.loomUrl);
		const emailIndex = Number(mapping.userEmail);
		const spaceIndex =
			mapping.spaceName === undefined ? undefined : Number(mapping.spaceName);

		return csvData.rows
			.map((row, index) => ({
				rowNumber: index + 2,
				loomUrl: (row[loomIndex] ?? "").trim(),
				userEmail: (row[emailIndex] ?? "").trim().toLowerCase(),
				spaceName:
					spaceIndex === undefined ? "" : (row[spaceIndex] ?? "").trim(),
			}))
			.filter((row) => row.loomUrl || row.userEmail || row.spaceName);
	}, [csvData, mapping.loomUrl, mapping.spaceName, mapping.userEmail]);

	const readyRows = useMemo(
		() =>
			mappedRows.filter(
				(row) =>
					isLoomUrl(row.loomUrl) &&
					isEmail(row.userEmail) &&
					isValidSpaceName(row.spaceName),
			),
		[mappedRows],
	);

	const invalidRows = mappedRows.length - readyRows.length;
	const previewRows = mappedRows.slice(0, 5);
	const csvLimitExceeded = readyRows.length > MAX_LOOM_CSV_IMPORT_ROWS;
	const canImport =
		canUseCsvImport &&
		!!activeOrganization &&
		!selectedColumnsConflict &&
		readyRows.length > 0 &&
		!csvLimitExceeded &&
		!isCsvImporting;

	const columnOptions =
		csvData?.headers.map((header, index) => ({
			value: String(index),
			label: header || `Column ${index + 1}`,
		})) ?? [];

	const isValidLoomUrl = isLoomUrl(loomUrl);
	const showLoomUrlError = loomUrl.trim() !== "" && !isValidLoomUrl;

	const handleSingleImport = async () => {
		if (!user || !activeOrganization) return;

		if (!user.isPro) {
			setUpgradeModalOpen(true);
			return;
		}

		if (!loomUrl.trim() || !destinationAvailable || isImporting) return;

		setIsImporting(true);

		try {
			const importResult = await importFromLoom({
				loomUrl: loomUrl.trim(),
				orgId: activeOrganization.organization.id,
				...destination,
			});

			if (!importResult?.success) {
				toast.error(importResult?.error || "Failed to import video.");
				setIsImporting(false);
				return;
			}

			toast.success(`Loom import started in ${destinationLabel}.`);
			router.push(loomImportDestinationHref(destination));
			router.refresh();
		} catch {
			toast.error("An unexpected error occurred. Please try again.");
		} finally {
			setIsImporting(false);
		}
	};

	const handleTemplateDownload = () => {
		const blob = new Blob([LOOM_CSV_TEMPLATE], {
			type: "text/csv;charset=utf-8",
		});
		const url = URL.createObjectURL(blob);
		const link = document.createElement("a");
		link.href = url;
		link.download = "cap-loom-import-template.csv";
		link.click();
		URL.revokeObjectURL(url);
	};

	const loadCsvFile = async (file: File) => {
		if (!user) return;

		if (!canUseCsvImport) {
			toast.error(LOOM_CSV_PERMISSION_MESSAGE);
			return;
		}

		if (!user.isPro) {
			setUpgradeModalOpen(true);
			return;
		}

		if (!file.name.toLowerCase().endsWith(".csv") && file.type !== "text/csv") {
			toast.error("Please upload a CSV file.");
			return;
		}

		try {
			const parsed = parseCsv(await file.text(), file.name);
			if (parsed.rows.length > MAX_LOOM_CSV_IMPORT_ROWS) {
				toast.error(LOOM_CSV_LIMIT_MESSAGE);
			}

			const loomUrlGuess = guessColumn(parsed.headers, [
				"loomvideourl",
				"loomurl",
				"loomlink",
				"videourl",
				"url",
			]);
			const userEmailGuess = guessColumn(parsed.headers, [
				"useremail",
				"memberemail",
				"owneremail",
				"email",
			]);
			const spaceNameGuess = guessColumn(parsed.headers, [
				"spacename",
				"space",
				"workspace",
				"workspacename",
			]);

			setCsvData(parsed);
			setMapping({
				loomUrl: loomUrlGuess,
				userEmail: userEmailGuess,
				spaceName: spaceNameGuess,
			});
			setResult(null);
			setCsvImportProgress(0);
		} catch (error) {
			toast.error(
				error instanceof Error ? error.message : "Could not parse CSV.",
			);
		}
	};

	const handleFileChange = async (event: ChangeEvent<HTMLInputElement>) => {
		const file = event.target.files?.[0];
		if (!file) return;
		await loadCsvFile(file);
		if (inputRef.current) inputRef.current.value = "";
	};

	const handleDrop = async (event: DragEvent<HTMLDivElement>) => {
		event.preventDefault();
		setIsDragOver(false);
		const file = event.dataTransfer.files[0];
		if (!file) return;
		await loadCsvFile(file);
	};

	const handleCsvImport = async () => {
		if (csvLimitExceeded) {
			toast.error(LOOM_CSV_LIMIT_MESSAGE);
			return;
		}

		if (!activeOrganization || !canImport) return;

		const orgId = activeOrganization.organization.id;
		const importRows = readyRows;
		const bulk = importRows.length > LOOM_CSV_BULK_PRIORITY_ROWS;
		importRowsRef.current = importRows;
		let combinedResults: LoomCsvImportRowResult[] = [];

		setIsCsvImporting(true);
		setResult(null);
		setCsvImportProgress(0);

		try {
			const batches = chunkRows(importRows, LOOM_CSV_BATCH_SIZE);
			let blockedError: string | undefined;

			for (const [batchIndex, batch] of batches.entries()) {
				let batchResults: LoomCsvImportRowResult[];
				let retryRows: MappedRow[] = [];

				try {
					const importResult = await importFromLoomCsv({
						orgId,
						rows: batch,
						bulk,
					});

					if (importResult.results.length === 0 && importResult.error) {
						blockedError = importResult.error;
						const message = importResult.error;
						combinedResults = [
							...combinedResults,
							...batch.map((row) => buildRowFailure(row, message)),
						];
						setCsvImportProgress(combinedResults.length);
						break;
					}

					batchResults = importResult.results;
					retryRows = retryableBatchRows(batch, batchResults);
				} catch (error) {
					const message = importErrorMessage(error);
					batchResults = batch.map((row) => buildRowFailure(row, message));
				}

				for (
					let attempt = 0;
					retryRows.length > 0 && attempt < LOOM_CSV_MAX_RETRIES;
					attempt += 1
				) {
					await delay(
						Math.min(
							LOOM_CSV_RETRY_DELAY_MS * 2 ** attempt,
							LOOM_CSV_MAX_RETRY_DELAY_MS,
						),
					);

					try {
						const retryResult = await importFromLoomCsv({
							orgId,
							rows: retryRows,
							bulk,
						});

						if (retryResult.results.length === 0) break;
						const retriedByRowNumber = new Map(
							retryResult.results.map((row) => [row.rowNumber, row]),
						);
						batchResults = batchResults.map(
							(row) => retriedByRowNumber.get(row.rowNumber) ?? row,
						);
						retryRows = retryableBatchRows(retryRows, retryResult.results);
					} catch {
						// Keep the previous attempt's failures for this batch.
						break;
					}
				}

				combinedResults = [...combinedResults, ...batchResults];
				setCsvImportProgress(combinedResults.length);
				setResult(buildCsvImportResult(combinedResults));

				if (batchIndex < batches.length - 1) {
					await delay(LOOM_CSV_BATCH_DELAY_MS);
				}
			}

			const finalResult = buildCsvImportResult(
				withNotAttemptedRows(importRows, combinedResults),
				blockedError,
			);
			setResult(finalResult);

			if (finalResult.importedCount > 0) {
				toast.success(
					`${finalResult.importedCount} ${pluralize(
						finalResult.importedCount,
						"Loom import",
						"Loom imports",
					)} started.`,
				);
				router.refresh();
				void queryClient.invalidateQueries({
					queryKey: ["loom-import-overview"],
				});
			} else {
				toast.error(finalResult.error || "No Loom videos were imported.");
			}

			setConfirmOpen(false);
		} catch {
			setResult(
				buildCsvImportResult(withNotAttemptedRows(importRows, combinedResults)),
			);
			toast.error("An unexpected error occurred. Please try again.");
		} finally {
			setIsCsvImporting(false);
		}
	};

	const handleResultsDownload = () => {
		if (!result) return;

		const blob = new Blob(
			[buildResultsCsv(result.results, importRowsRef.current)],
			{ type: "text/csv;charset=utf-8" },
		);
		const url = URL.createObjectURL(blob);
		const link = document.createElement("a");
		link.href = url;
		link.download = "cap-loom-import-results.csv";
		link.click();
		URL.revokeObjectURL(url);
	};

	return (
		<div className="flex flex-col w-full h-full">
			<div className="mb-8">
				<div className="flex gap-4 items-center">
					<div className="flex flex-shrink-0 justify-center items-center rounded-full size-12 bg-gray-3">
						<LoomMark size={20} />
					</div>
					<div>
						<p className="max-w-xl text-sm text-gray-10">
							{canUseCsvImport
								? "Bring a single Loom video into Cap, or bulk import recordings for organization members and new users from a CSV."
								: "Paste a Loom share link to bring it into Cap."}
						</p>
					</div>
				</div>
			</div>

			<div className="flex flex-col gap-6 w-full max-w-4xl">
				{canUseCsvImport && (
					<div
						role="tablist"
						aria-label="Loom import mode"
						className="flex gap-1 p-1 rounded-full border w-fit border-gray-3 bg-gray-2"
					>
						<ModeTab
							active={activeMode === "single"}
							icon={LinkIcon}
							label="Single video"
							onClick={() => setMode("single")}
						/>
						<ModeTab
							active={activeMode === "csv"}
							icon={FileSpreadsheet}
							label="Bulk import"
							onClick={() => setMode("csv")}
						/>
					</div>
				)}

				{activeMode === "single" ? (
					<div className="flex overflow-hidden flex-col rounded-xl border bg-gray-1 border-gray-3">
						<div className="flex flex-col gap-1 px-6 py-5 border-b border-gray-3">
							<label
								htmlFor={loomUrlInputId}
								className="text-ui font-medium text-fg-1"
							>
								Loom video URL
							</label>
							<p id={loomUrlHintId} className="text-caption text-fg-2">
								Paste any Loom share link. The video downloads and processes in
								the background.
							</p>
						</div>

						<div className="flex flex-col gap-4 p-6">
							<div className="flex flex-col gap-1.5">
								<Input
									id={loomUrlInputId}
									type="url"
									inputMode="url"
									autoComplete="off"
									value={loomUrl}
									onChange={(event) => setLoomUrl(event.target.value)}
									aria-invalid={showLoomUrlError || undefined}
									aria-describedby={
										showLoomUrlError
											? `${loomUrlHintId} ${loomUrlErrorId}`
											: loomUrlHintId
									}
									placeholder="https://www.loom.com/share/…"
									onKeyDown={(event) => {
										if (
											event.key === "Enter" &&
											isValidLoomUrl &&
											!isImporting &&
											destinationAvailable
										) {
											handleSingleImport();
										}
									}}
								/>
								{showLoomUrlError && (
									<p
										id={loomUrlErrorId}
										className="text-caption text-app-danger-text"
									>
										Paste a loom.com share link
									</p>
								)}
							</div>

							<div className="flex flex-col gap-2">
								<label
									htmlFor={destinationInputId}
									className="text-sm font-medium text-gray-12"
								>
									Import to
								</label>
								<SelectRoot
									value={foldersQuery.isPending ? "" : selectedFolderId}
									onValueChange={setSelectedFolderId}
									disabled={
										foldersQuery.isPending ||
										foldersQuery.isError ||
										isImporting
									}
								>
									<SelectTrigger
										id={destinationInputId}
										className="w-full min-w-0 [&_span]:truncate"
									>
										<SelectValue
											placeholder={
												foldersQuery.isPending
													? "Loading folders…"
													: "Choose a destination"
											}
										/>
									</SelectTrigger>
									<SelectContent>
										<SelectItem value={ROOT_FOLDER_VALUE}>
											{rootLabel}
										</SelectItem>
										{folderRows.map((folder) => (
											<SelectItem key={folder.id} value={folder.id}>
												{rootLabel} / {folder.path}
											</SelectItem>
										))}
									</SelectContent>
								</SelectRoot>
								{foldersQuery.isError ? (
									<div
										role="alert"
										className="flex flex-wrap gap-2 items-center text-sm text-app-danger-text"
									>
										<p>
											We couldn't load this destination. Check your access or
											try again.
										</p>
										<Button
											type="button"
											size="sm"
											variant="gray"
											onClick={() => foldersQuery.refetch()}
											disabled={foldersQuery.isFetching}
										>
											Retry
										</Button>
										{spaceId && (
											<Link href="/dashboard/import/loom" className="underline">
												Import to My Caps instead
											</Link>
										)}
									</div>
								) : foldersQuery.isSuccess && !destinationAvailable ? (
									<p role="alert" className="text-sm text-app-danger-text">
										This folder is no longer available. Choose another
										destination.
									</p>
								) : spaceId ? (
									<p className="text-xs text-gray-10">
										This video will be shared with {rootLabel}.
									</p>
								) : null}
							</div>

							<div className="flex flex-col-reverse gap-3 justify-end sm:flex-row">
								<Button
									type="button"
									size="md"
									variant="gray"
									onClick={() => router.push(importPageHref)}
								>
									Cancel
								</Button>
								<Button
									type="button"
									onClick={handleSingleImport}
									size="md"
									spinner={isImporting}
									variant="primary"
									disabled={
										!isValidLoomUrl || isImporting || !destinationAvailable
									}
								>
									{isImporting ? "Importing…" : "Import Loom"}
								</Button>
							</div>
						</div>
					</div>
				) : (
					<div className="flex flex-col gap-6">
						{!csvData && (
							<>
								<div className="flex flex-col gap-4 justify-between p-5 rounded-xl border sm:flex-row sm:items-center bg-gray-2 border-gray-3">
									<div className="flex gap-4 items-start sm:items-center">
										<div className="flex flex-shrink-0 justify-center items-center rounded-lg size-10 bg-gray-3 text-gray-11">
											<Icon icon={FileSpreadsheet} size={16} />
										</div>
										<div className="flex flex-col gap-1.5">
											<p className="text-sm font-medium text-gray-12">
												First time? Start with our template
											</p>
											<p className="text-xs text-gray-10">
												Two columns required:{" "}
												<code className="px-1.5 py-0.5 rounded bg-gray-3 text-gray-12 text-[11px] font-mono">
													loom_video_url
												</code>{" "}
												and{" "}
												<code className="px-1.5 py-0.5 rounded bg-gray-3 text-gray-12 text-[11px] font-mono">
													user_email
												</code>
												. Add{" "}
												<code className="px-1.5 py-0.5 rounded bg-gray-3 text-gray-12 text-[11px] font-mono">
													space_name
												</code>{" "}
												to place videos in spaces. Emails that are not members
												yet will be added without an email invite.
											</p>
										</div>
									</div>
									<Button
										type="button"
										variant="white"
										size="sm"
										onClick={handleTemplateDownload}
										className="flex-shrink-0"
									>
										<Icon icon={Download} size={14} />
										Download template
									</Button>
								</div>

								<section
									aria-label="CSV upload"
									onDragOver={(event) => {
										event.preventDefault();
										setIsDragOver(true);
									}}
									onDragLeave={() => setIsDragOver(false)}
									onDrop={handleDrop}
									className={clsx(
										"relative flex flex-col items-center justify-center w-full rounded-xl border-2 border-dashed transition-all duration-200 py-14 px-8",
										isDragOver
											? "border-app-accent bg-app-accent-soft"
											: "border-gray-4 bg-gray-1 hover:border-gray-6 hover:bg-gray-2",
									)}
								>
									<div className="flex flex-col gap-4 items-center">
										<div className="flex justify-center items-center rounded-full size-16 bg-gray-3 text-gray-10">
											<Icon icon={Upload} size={24} />
										</div>
										<div className="flex flex-col gap-1 items-center text-center">
											<p className="text-sm font-medium text-gray-12">
												Drag and drop your CSV here
											</p>
											<p className="text-xs text-gray-10">
												Or browse your computer to upload a file.
											</p>
										</div>
										<Button
											type="button"
											onClick={() => inputRef.current?.click()}
											variant="primary"
											size="sm"
											className="mt-2"
										>
											Browse CSV
										</Button>
									</div>
								</section>
							</>
						)}

						<input
							ref={inputRef}
							type="file"
							accept=".csv,text/csv"
							onChange={handleFileChange}
							className="hidden"
						/>

						{csvData && (
							<div className="flex overflow-hidden flex-col rounded-xl border bg-gray-1 border-gray-3">
								<div className="flex flex-col gap-3 justify-between px-6 py-5 border-b sm:flex-row sm:items-center border-gray-3">
									<div className="flex gap-3 items-center">
										<div className="flex justify-center items-center rounded-lg size-10 bg-gray-3 text-gray-11">
											<Icon icon={FileSpreadsheet} size={16} />
										</div>
										<div>
											<p className="text-sm font-medium text-gray-12">
												{csvData.fileName}
											</p>
											<p className="text-xs text-gray-10">
												{csvData.rows.length}{" "}
												{pluralize(csvData.rows.length, "row", "rows")} detected
											</p>
										</div>
									</div>
									<Button
										type="button"
										variant="gray"
										size="sm"
										onClick={() => {
											setCsvData(null);
											setMapping({});
											setResult(null);
											setCsvImportProgress(0);
										}}
									>
										Replace CSV
									</Button>
								</div>

								<div className="flex flex-col gap-6 p-6">
									<div>
										<p className="mb-3 text-ui font-medium text-fg-1">
											Map columns
										</p>
										<div className="grid grid-cols-1 gap-4 md:grid-cols-3">
											<MappingField
												label="Loom video URL"
												value={mapping.loomUrl}
												options={columnOptions}
												onValueChange={(value) =>
													setMapping((current) => ({
														...current,
														loomUrl: value,
													}))
												}
											/>
											<MappingField
												label="User email"
												value={mapping.userEmail}
												options={columnOptions}
												onValueChange={(value) =>
													setMapping((current) => ({
														...current,
														userEmail: value,
													}))
												}
											/>
											<MappingField
												label="Space name"
												value={mapping.spaceName}
												options={columnOptions}
												optional
												onValueChange={(value) =>
													setMapping((current) => ({
														...current,
														spaceName: value,
													}))
												}
											/>
										</div>
										{selectedColumnsConflict && (
											<p
												role="alert"
												className="mt-3 text-ui text-app-danger-text"
											>
												Choose different columns for each mapped field.
											</p>
										)}
									</div>

									<div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
										<StatBox
											tone="positive"
											label="Ready to import"
											value={readyRows.length}
										/>
										<StatBox
											tone="warn"
											label="Needs fix"
											value={invalidRows}
										/>
										<StatBox
											tone="neutral"
											label="Total mapped"
											value={mappedRows.length}
										/>
									</div>

									{csvLimitExceeded && (
										<div className="flex gap-3 items-start p-4 rounded-lg border border-app-danger-line bg-app-danger-soft text-app-danger-text">
											<Icon
												icon={TriangleAlert}
												size={16}
												className="mt-0.5 shrink-0"
											/>
											<div className="text-sm">
												<p className="font-medium">
													CSV imports are limited to{" "}
													{MAX_LOOM_CSV_IMPORT_ROWS.toLocaleString("en-US")}{" "}
													videos at a time.
												</p>
												<p className="mt-1">
													{buildEnv.NEXT_PUBLIC_IS_CAP ? (
														<>
															For a library this size,{" "}
															<a
																className="underline"
																href={`#${LOOM_CONCIERGE_ANCHOR}`}
															>
																request a concierge migration
															</a>{" "}
															and we'll move everything for you.
														</>
													) : (
														"Split this file into smaller batches."
													)}
												</p>
											</div>
										</div>
									)}

									{previewRows.length > 0 && (
										<div className="overflow-hidden rounded-lg border border-gray-3">
											<Table>
												<TableHeader>
													<TableRow>
														<TableHead className="w-16">Row</TableHead>
														<TableHead>Loom URL</TableHead>
														<TableHead>User email</TableHead>
														<TableHead>Space</TableHead>
														<TableHead className="w-32">Status</TableHead>
													</TableRow>
												</TableHeader>
												<TableBody>
													{previewRows.map((row) => {
														const valid =
															isLoomUrl(row.loomUrl) &&
															isEmail(row.userEmail) &&
															isValidSpaceName(row.spaceName);
														return (
															<TableRow key={row.rowNumber}>
																<TableCell className="text-gray-10">
																	{row.rowNumber}
																</TableCell>
																<TableCell className="max-w-[260px] truncate">
																	{row.loomUrl || (
																		<span className="sr-only">None</span>
																	)}
																</TableCell>
																<TableCell>
																	{row.userEmail || (
																		<span className="sr-only">None</span>
																	)}
																</TableCell>
																<TableCell>
																	{row.spaceName || (
																		<span className="sr-only">None</span>
																	)}
																</TableCell>
																<TableCell>
																	<StatusPill ready={valid} />
																</TableCell>
															</TableRow>
														);
													})}
												</TableBody>
											</Table>
											{mappedRows.length > previewRows.length && (
												<div className="px-4 py-2 text-xs border-t bg-gray-2 text-gray-10 border-gray-3">
													Showing {previewRows.length} of {mappedRows.length}{" "}
													mapped rows.
												</div>
											)}
										</div>
									)}

									<div className="flex flex-col-reverse gap-3 justify-end sm:flex-row">
										<Button
											type="button"
											variant="gray"
											size="sm"
											onClick={() => {
												setCsvData(null);
												setMapping({});
												setResult(null);
												setCsvImportProgress(0);
											}}
										>
											Clear
										</Button>
										<Button
											type="button"
											variant="primary"
											size="sm"
											disabled={!canImport}
											onClick={() => setConfirmOpen(true)}
										>
											Review import
										</Button>
									</div>
								</div>
							</div>
						)}

						{result && (
							<div className="flex overflow-hidden flex-col rounded-xl border bg-gray-1 border-gray-3">
								<div className="flex flex-col gap-3 justify-between px-6 py-5 border-b sm:flex-row sm:items-center border-gray-3">
									<div>
										<p className="text-sm font-medium text-gray-12">
											Import results
										</p>
										<p className="mt-1 text-xs text-gray-10">
											{result.importedCount}{" "}
											{pluralize(result.importedCount, "started", "started")},{" "}
											{result.failedCount}{" "}
											{pluralize(result.failedCount, "failed", "failed")}
										</p>
									</div>
									<div className="flex flex-wrap gap-2 items-center">
										<StatusPill
											ready
											label={`${result.importedCount} started`}
										/>
										{result.failedCount > 0 && (
											<StatusPill
												ready={false}
												label={`${result.failedCount} failed`}
											/>
										)}
										<Button
											type="button"
											variant="white"
											size="sm"
											onClick={handleResultsDownload}
											disabled={isCsvImporting}
											className="flex-shrink-0"
										>
											<Icon icon={Download} size={14} />
											Download Results
										</Button>
									</div>
								</div>
								<div className="overflow-hidden">
									<Table>
										<TableHeader>
											<TableRow>
												<TableHead className="w-16">Row</TableHead>
												<TableHead>User email</TableHead>
												<TableHead>Space</TableHead>
												<TableHead>Status</TableHead>
											</TableRow>
										</TableHeader>
										<TableBody>
											{result.results.map((row) => (
												<TableRow key={`${row.rowNumber}-${row.userEmail}`}>
													<TableCell className="text-gray-10">
														{row.rowNumber}
													</TableCell>
													<TableCell>
														{row.userEmail || (
															<span className="sr-only">None</span>
														)}
													</TableCell>
													<TableCell>
														{row.spaceName || (
															<span className="sr-only">None</span>
														)}
													</TableCell>
													<TableCell
														className={
															row.success && !row.error
																? "text-green-11"
																: "text-app-danger-text"
														}
													>
														{row.error || (row.success ? "Started" : "Failed")}
													</TableCell>
												</TableRow>
											))}
										</TableBody>
									</Table>
								</div>
							</div>
						)}
					</div>
				)}

				{canUseCsvImport && activeOrganization?.organization.id && (
					<LoomImportStatus
						organizationId={activeOrganization.organization.id}
					/>
				)}

				{canUseCsvImport &&
					user.isPro &&
					activeOrganization?.organization.id && (
						<LoomAgentPromptRow
							organizationId={activeOrganization.organization.id}
							organizationName={activeOrganization.organization.name}
							userEmail={user.email}
						/>
					)}

				{buildEnv.NEXT_PUBLIC_IS_CAP &&
					canUseCsvImport &&
					activeOrganization?.organization.id && (
						<div id={LOOM_CONCIERGE_ANCHOR} className="scroll-mt-6">
							<LoomConciergeRow
								organizationId={activeOrganization.organization.id}
							/>
						</div>
					)}
			</div>

			<Dialog open={confirmOpen} onOpenChange={setConfirmOpen}>
				<DialogContent className="w-[calc(100%-20px)] max-w-md">
					<DialogHeader icon={<Icon icon={FileSpreadsheet} size={14} />}>
						<DialogTitle>Start CSV import</DialogTitle>
					</DialogHeader>
					<div className="p-5 text-sm text-gray-11">
						{readyRows.length} {pluralize(readyRows.length, "video", "videos")}{" "}
						will be imported for existing members or newly added users in
						batches of {LOOM_CSV_BATCH_SIZE}.
						{readyRows.some((row) => row.spaceName) && (
							<span className="block mt-2">
								Rows with a space name will be added to that space. Missing
								spaces will be created.
							</span>
						)}
						{invalidRows > 0 && (
							<span className="block mt-2">
								{invalidRows} {pluralize(invalidRows, "row", "rows")} will be
								skipped because the Loom URL, email, or space name is invalid.
							</span>
						)}
					</div>
					<DialogFooter>
						<Button
							type="button"
							size="sm"
							variant="gray"
							onClick={() => setConfirmOpen(false)}
						>
							Cancel
						</Button>
						<Button
							type="button"
							onClick={handleCsvImport}
							size="sm"
							spinner={isCsvImporting}
							variant="primary"
							disabled={!canImport}
						>
							{isCsvImporting
								? `Importing ${csvImportProgress}/${readyRows.length}`
								: "Start import"}
						</Button>
					</DialogFooter>
				</DialogContent>
			</Dialog>

			<UpgradeModal
				open={upgradeModalOpen}
				onOpenChange={setUpgradeModalOpen}
			/>
		</div>
	);
};

const ModeTab = ({
	active,
	icon,
	label,
	onClick,
}: {
	active: boolean;
	icon: LucideIcon;
	label: string;
	onClick: () => void;
}) => (
	<button
		type="button"
		role="tab"
		aria-selected={active}
		onClick={onClick}
		className={clsx(
			"relative flex items-center gap-2 px-4 h-9 rounded-full text-sm font-medium transition-colors",
			active
				? "text-gray-12"
				: "text-gray-10 hover:text-gray-12 cursor-pointer",
		)}
	>
		{active && (
			<motion.span
				layoutId="loom-mode-indicator"
				className="absolute inset-0 rounded-full border shadow-sm bg-gray-1 border-gray-4"
				transition={{ type: "spring", stiffness: 500, damping: 35 }}
			/>
		)}
		<Icon icon={icon} size={14} className="relative" />
		<span className="relative">{label}</span>
	</button>
);

const MappingField = ({
	label,
	value,
	options,
	optional = false,
	onValueChange,
}: {
	label: string;
	value: string | undefined;
	options: { value: string; label: string }[];
	optional?: boolean;
	onValueChange: (value: string | undefined) => void;
}) => {
	const fieldOptions = optional
		? [{ value: OPTIONAL_COLUMN_VALUE, label: "Do not import" }, ...options]
		: options;

	return (
		<div className="flex flex-col gap-2">
			<p className="text-xs font-medium text-gray-11">{label}</p>
			<Select
				value={value}
				onValueChange={(nextValue) =>
					onValueChange(
						nextValue === OPTIONAL_COLUMN_VALUE ? undefined : nextValue,
					)
				}
				options={fieldOptions}
				placeholder="Choose column"
			/>
		</div>
	);
};

const StatusPill = ({ ready, label }: { ready: boolean; label?: string }) => (
	<span
		className={clsx(
			"inline-flex items-center gap-1.5 px-2 h-6 rounded-full text-xs font-medium",
			ready ? "bg-green-3 text-green-11" : "bg-red-3 text-red-11",
		)}
	>
		<Icon icon={ready ? CircleCheck : TriangleAlert} size={12} />
		{label ?? (ready ? "Ready" : "Needs fix")}
	</span>
);

const StatBox = ({
	label,
	value,
	tone,
}: {
	label: string;
	value: number;
	tone: "positive" | "warn" | "neutral";
}) => {
	const accent =
		tone === "positive"
			? "text-green-11"
			: tone === "warn" && value > 0
				? "text-red-11"
				: "text-gray-12";

	return (
		<div className="flex flex-col gap-1 p-4 rounded-lg border bg-gray-2 border-gray-3">
			<p className="text-xs text-gray-10">{label}</p>
			<p className={clsx("text-xl font-medium", accent)}>{value}</p>
		</div>
	);
};
