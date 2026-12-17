"use client";

import { buildEnv } from "@cap/env";
import {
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
	LoaderCircle,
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
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { UpgradeModal } from "@/components/UpgradeModal";
import { getClientErrorMessage } from "@/lib/client-error-message";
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
	return getClientErrorMessage(
		error,
		"The import request failed for this batch.",
	);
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
			toast.error(getClientErrorMessage(error, "Could not parse CSV."));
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
		<div className="flex flex-col mx-auto w-full max-w-4xl h-full">
			<div className="mb-8">
				<div className="flex gap-4 items-center">
					<div className="flex flex-shrink-0 justify-center items-center rounded-full size-12 bg-app-sunken">
						<LoomMark size={20} />
					</div>
					<div>
						<p className="max-w-xl text-body text-fg-2">
							{!user.isPro
								? "Importing from Loom requires Cap Pro."
								: canUseCsvImport
									? "Paste a Loom share link or import several videos from a CSV."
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
						className="flex gap-1 p-1 rounded-lg w-fit bg-app-sunken"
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
					<div className="flex overflow-hidden flex-col rounded-xl border bg-app-surface border-app-line">
						<div className="flex flex-col gap-1 px-6 py-5 border-b border-app-line">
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
									className="text-ui font-medium text-fg-1"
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
										className="flex flex-wrap gap-2 items-center text-caption text-app-danger-text"
									>
										<p>
											We couldn't load this destination. Check your access or
											try again.
										</p>
										<AppButton
											type="button"
											size="sm"
											variant="secondary"
											onClick={() => foldersQuery.refetch()}
											disabled={foldersQuery.isFetching}
										>
											Retry
										</AppButton>
										{spaceId && (
											<Link href="/dashboard/import/loom" className="underline">
												Import to My Caps instead
											</Link>
										)}
									</div>
								) : foldersQuery.isSuccess && !destinationAvailable ? (
									<p role="alert" className="text-caption text-app-danger-text">
										This folder is no longer available. Choose another
										destination.
									</p>
								) : spaceId ? (
									<p className="text-caption text-fg-2">
										This video will be shared with {rootLabel}.
									</p>
								) : null}
							</div>

							<div className="flex flex-col-reverse gap-3 justify-end sm:flex-row">
								<AppButton
									type="button"
									variant="secondary"
									className="[@media(pointer:coarse)]:h-10"
									onClick={() => router.push(importPageHref)}
								>
									Cancel
								</AppButton>
								<AppButton
									type="button"
									onClick={handleSingleImport}
									variant="primary"
									className="[@media(pointer:coarse)]:h-10"
									disabled={
										isImporting ||
										(user.isPro && (!isValidLoomUrl || !destinationAvailable))
									}
								>
									{isImporting && (
										<Icon
											icon={LoaderCircle}
											size={16}
											className="motion-safe:animate-spin"
										/>
									)}
									{!user.isPro
										? "Upgrade to Pro"
										: isImporting
											? "Importing…"
											: "Import Loom"}
								</AppButton>
							</div>
						</div>
					</div>
				) : (
					<div className="flex flex-col gap-6">
						{!csvData && (
							<>
								<div className="flex flex-col gap-4 justify-between p-5 rounded-xl border sm:flex-row sm:items-center bg-app-surface border-app-line">
									<div className="flex gap-4 items-start sm:items-center">
										<div className="flex flex-shrink-0 justify-center items-center rounded-lg size-10 bg-app-sunken text-fg-2">
											<Icon icon={FileSpreadsheet} size={16} />
										</div>
										<div className="flex flex-col gap-1.5">
											<p className="text-ui font-medium text-fg-1">
												First time? Start with our template
											</p>
											<p className="text-caption text-fg-2">
												Two columns required:{" "}
												<code className="px-1.5 py-0.5 font-mono rounded bg-app-sunken text-fg-1 text-micro">
													loom_video_url
												</code>{" "}
												and{" "}
												<code className="px-1.5 py-0.5 font-mono rounded bg-app-sunken text-fg-1 text-micro">
													user_email
												</code>
												. Add{" "}
												<code className="px-1.5 py-0.5 font-mono rounded bg-app-sunken text-fg-1 text-micro">
													space_name
												</code>{" "}
												to place videos in spaces. Emails that are not members
												yet will be added without an email invite.
											</p>
										</div>
									</div>
									<AppButton
										type="button"
										variant="secondary"
										onClick={handleTemplateDownload}
										className="self-start sm:self-auto [@media(pointer:coarse)]:h-10"
									>
										<Icon icon={Download} size={16} className="text-fg-3" />
										Download template
									</AppButton>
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
										"relative flex flex-col items-center justify-center w-full rounded-xl border-2 border-dashed transition-colors duration-150 ease-snap py-14 px-6 sm:px-8",
										isDragOver
											? "border-app-accent bg-app-accent-soft"
											: "border-app-line-strong bg-app-surface hover:border-[var(--gray-a8)] hover:bg-app-hover",
									)}
								>
									<div className="flex flex-col gap-4 items-center">
										<div className="flex justify-center items-center rounded-full size-14 bg-app-sunken text-fg-3">
											<Icon icon={Upload} size={24} />
										</div>
										<div className="flex flex-col gap-1 items-center text-center">
											<p className="font-medium text-body text-fg-1">
												Drag and drop your CSV here
											</p>
											<p className="text-caption text-fg-2">
												Or browse your computer to upload a file.
											</p>
										</div>
										<AppButton
											type="button"
											onClick={() => {
												if (user.isPro) inputRef.current?.click();
												else setUpgradeModalOpen(true);
											}}
											variant="primary"
											className="mt-1 [@media(pointer:coarse)]:h-10"
										>
											{user.isPro ? "Browse CSV" : "Upgrade to Pro"}
										</AppButton>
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
							<div className="flex overflow-hidden flex-col rounded-xl border bg-app-surface border-app-line">
								<div className="flex flex-col gap-3 justify-between px-6 py-5 border-b sm:flex-row sm:items-center border-app-line">
									<div className="flex gap-3 items-center">
										<div className="flex justify-center items-center rounded-lg size-10 bg-app-sunken text-fg-2">
											<Icon icon={FileSpreadsheet} size={16} />
										</div>
										<div>
											<p className="text-ui font-medium text-fg-1">
												{csvData.fileName}
											</p>
											<p className="text-caption text-fg-2">
												{csvData.rows.length}{" "}
												{pluralize(csvData.rows.length, "row", "rows")} detected
											</p>
										</div>
									</div>
									<AppButton
										type="button"
										variant="secondary"
										className="self-start sm:self-auto [@media(pointer:coarse)]:h-10"
										onClick={() => {
											setCsvData(null);
											setMapping({});
											setResult(null);
											setCsvImportProgress(0);
										}}
									>
										Replace CSV
									</AppButton>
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
											<div className="text-ui">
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
										<div className="overflow-hidden rounded-lg border border-app-line">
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
																<TableCell className="tabular-nums text-fg-3">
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
												<div className="px-4 py-2 border-t text-caption bg-app-sunken text-fg-2 border-app-line">
													Showing {previewRows.length} of {mappedRows.length}{" "}
													mapped rows.
												</div>
											)}
										</div>
									)}

									<div className="flex flex-col-reverse gap-3 justify-end sm:flex-row">
										<AppButton
											type="button"
											variant="secondary"
											className="[@media(pointer:coarse)]:h-10"
											onClick={() => {
												setCsvData(null);
												setMapping({});
												setResult(null);
												setCsvImportProgress(0);
											}}
										>
											Clear
										</AppButton>
										<AppButton
											type="button"
											variant="primary"
											className="[@media(pointer:coarse)]:h-10"
											disabled={!canImport}
											onClick={() => setConfirmOpen(true)}
										>
											Review import
										</AppButton>
									</div>
								</div>
							</div>
						)}

						{result && (
							<div className="flex overflow-hidden flex-col rounded-xl border bg-app-surface border-app-line">
								<div className="flex flex-col gap-3 justify-between px-6 py-5 border-b sm:flex-row sm:items-center border-app-line">
									<div>
										<p className="text-ui font-medium text-fg-1">
											Import results
										</p>
										<p className="mt-1 text-caption text-fg-2">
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
										<AppButton
											type="button"
											variant="secondary"
											onClick={handleResultsDownload}
											disabled={isCsvImporting}
											className="[@media(pointer:coarse)]:h-10"
										>
											<Icon icon={Download} size={16} className="text-fg-3" />
											Download results
										</AppButton>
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
													<TableCell className="tabular-nums text-fg-3">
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
				<DialogContent>
					<DialogHeader>
						<DialogTitle>Start CSV import</DialogTitle>
					</DialogHeader>
					<div className="p-5 text-body text-fg-2">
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
						<AppButton
							type="button"
							variant="secondary"
							className="[@media(pointer:coarse)]:h-10"
							onClick={() => setConfirmOpen(false)}
						>
							Cancel
						</AppButton>
						<AppButton
							type="button"
							onClick={handleCsvImport}
							variant="primary"
							className="tabular-nums [@media(pointer:coarse)]:h-10"
							disabled={!canImport}
						>
							{isCsvImporting && (
								<Icon
									icon={LoaderCircle}
									size={16}
									className="motion-safe:animate-spin"
								/>
							)}
							{isCsvImporting
								? `Importing ${csvImportProgress}/${readyRows.length}`
								: "Start import"}
						</AppButton>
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
			"relative flex items-center gap-2 px-3 h-8 rounded-md text-ui font-medium transition-colors duration-150 ease-snap focus-ring [@media(pointer:coarse)]:h-9",
			active ? "text-fg-1" : "text-fg-2 hover:text-fg-1 cursor-pointer",
		)}
	>
		{active && (
			<motion.span
				layoutId="loom-mode-indicator"
				className="absolute inset-0 rounded-md bg-app-surface shadow-app-xs"
				transition={{ type: "spring", stiffness: 500, damping: 35 }}
			/>
		)}
		<Icon icon={icon} size={16} className="relative" />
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
			<p className="font-medium text-caption text-fg-2">{label}</p>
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
			"inline-flex items-center gap-1 px-2 h-5 rounded-full text-micro font-medium whitespace-nowrap",
			ready
				? "bg-green-3 text-green-11"
				: "bg-app-danger-soft text-app-danger-text",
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
				? "text-app-danger-text"
				: "text-fg-1";

	return (
		<div className="flex flex-col gap-1 p-4 rounded-lg border bg-app-sunken border-app-line">
			<p className="text-caption text-fg-2">{label}</p>
			<p className={clsx("font-medium tabular-nums text-title", accent)}>
				{value}
			</p>
		</div>
	);
};
