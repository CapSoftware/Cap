import { ChevronDown } from "lucide-react";
import { useRouter } from "next/navigation";
import { type ReactNode, useRef, useState } from "react";
import { toast } from "sonner";
import { editDate } from "@/actions/videos/edit-date";
import { editTitle } from "@/actions/videos/edit-title";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";
import { formatDateTime } from "@/lib/date-format";
import { formatShortAgo } from "../format-short-ago";
import type { CapCardProps } from "./CapCard";

// Only typed dates need moment's parser, so it loads when the date editor opens
// instead of shipping with every dashboard page.
const loadMoment = () => import("moment").then((module) => module.default);

interface CapContentProps {
	cap: CapCardProps["cap"];
	userId?: string;
	sharedCapCard?: boolean;
	hideSharedStatus?: boolean;
	isOwner: boolean;
	setIsSharingDialogOpen: (isSharingDialogOpen: boolean) => void;
	metaEnd?: ReactNode;
	archivedAt?: Date | null;
}

export const CapCardContent: React.FC<CapContentProps> = ({
	cap,
	userId,
	sharedCapCard = false,
	hideSharedStatus,
	isOwner,
	setIsSharingDialogOpen,
	metaEnd,
	archivedAt,
}) => {
	const router = useRouter();
	const effectiveDate = cap.metadata?.customCreatedAt
		? new Date(cap.metadata.customCreatedAt)
		: cap.createdAt;

	const [dateValue, setDateValue] = useState(formatDateTime(effectiveDate));
	const [isDateEditing, setIsDateEditing] = useState(false);
	const [showFullDate, setShowFullDate] = useState(false);
	const [title, setTitle] = useState(cap.name);
	const [savedTitle, setSavedTitle] = useState(cap.name);
	const [isEditing, setIsEditing] = useState(false);
	// The field stays editable while a save is in flight, so the save reads
	// the latest draft and the editor state to avoid replacing text typed
	// after the blur.
	const draftRef = useRef(cap.name);
	const editingRef = useRef(false);
	const dateCancelledRef = useRef(false);

	const setEditing = (value: boolean) => {
		editingRef.current = value;
		setIsEditing(value);
	};

	const setDraft = (value: string) => {
		draftRef.current = value;
		setTitle(value);
	};

	const handleTitleBlur = async () => {
		// Escape already closed the editor; ignore the blur its unmount fires.
		if (!editingRef.current) return;
		const next = title.trim();
		if (!next || next === savedTitle) {
			setDraft(savedTitle);
			setEditing(false);
			return;
		}

		try {
			await editTitle(cap.id, next);
			setSavedTitle(next);
			toast.success("Title updated");
			if (!editingRef.current || draftRef.current.trim() === next) {
				setDraft(next);
				setEditing(false);
			}
			router.refresh();
		} catch (error) {
			if (error instanceof Error) {
				toast.error(error.message);
			} else {
				toast.error("Couldn't update the title. Try again.");
			}
		}
	};

	const canEditDate = !sharedCapCard && userId === cap.ownerId;

	const handleDateClick = () => {
		if (canEditDate) {
			if (!isDateEditing) {
				dateCancelledRef.current = false;
				loadMoment().catch(() => {});
				setIsDateEditing(true);
			}
		} else {
			setShowFullDate(!showFullDate);
		}
	};

	const handleTitleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
		if (e.key === "Enter") {
			e.preventDefault();
			e.currentTarget.blur();
		} else if (e.key === "Escape") {
			e.preventDefault();
			e.stopPropagation();
			setDraft(savedTitle);
			setEditing(false);
		}
	};

	const handleDateChange = (e: React.ChangeEvent<HTMLInputElement>) => {
		setDateValue(e.target.value);
	};

	const handleDateBlur = async () => {
		if (dateCancelledRef.current) return;
		let moment: Awaited<ReturnType<typeof loadMoment>>;
		try {
			moment = await loadMoment();
		} catch {
			toast.error("Couldn't update the date. Try again.");
			return;
		}
		const isValidDate = moment(dateValue).isValid();

		if (!isValidDate) {
			toast.error("Invalid date format. Please use YYYY-MM-DD HH:mm:ss");
			setDateValue(formatDateTime(effectiveDate));
			setIsDateEditing(false);
			return;
		}

		const selectedDate = moment(dateValue);
		const currentDate = moment();

		if (selectedDate.isAfter(currentDate)) {
			toast.error("Cannot set a date in the future");
			setDateValue(formatDateTime(effectiveDate));
			setIsDateEditing(false);
			return;
		}

		if (selectedDate.isSame(effectiveDate)) {
			setIsDateEditing(false);
			return;
		}

		try {
			await editDate(cap.id, selectedDate.toISOString());
			toast.success("Date updated");
			setIsDateEditing(false);
			router.refresh();
		} catch (error) {
			if (error instanceof Error) {
				toast.error(error.message);
			} else {
				toast.error("Couldn't update the date. Try again.");
			}
		}
	};

	const handleDateKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
		if (e.key === "Enter") {
			e.preventDefault();
			e.currentTarget.blur();
		} else if (e.key === "Escape") {
			e.preventDefault();
			e.stopPropagation();
			dateCancelledRef.current = true;
			setDateValue(formatDateTime(effectiveDate));
			setIsDateEditing(false);
		}
	};

	const canEditTitle = canEditDate;
	const archivedDate = archivedAt ? new Date(archivedAt) : null;
	const fullDate = formatDateTime(effectiveDate);

	const renderSharedStatus = () => {
		if (isOwner && !hideSharedStatus) {
			const hasSpaceSharing =
				(cap.sharedOrganizations?.length ?? 0) > 0 ||
				(cap.sharedSpaces?.length ?? 0) > 0;
			return (
				<button
					type="button"
					aria-haspopup="dialog"
					onClick={() => setIsSharingDialogOpen(true)}
					className="flex shrink-0 gap-1 items-center h-5 rounded text-caption text-fg-2 transition-colors duration-150 ease-snap hover:text-fg-1 focus-ring"
				>
					{hasSpaceSharing || cap.public ? "Shared" : "Not shared"}
					<Icon icon={ChevronDown} size={12} className="text-fg-3" />
				</button>
			);
		}
		if (isOwner) return null;
		return (
			<p className="shrink-0 leading-5 text-caption text-fg-2">
				Shared with you
			</p>
		);
	};
	const sharedStatus = renderSharedStatus();

	const renderDate = () => {
		if (archivedDate) {
			return (
				<Tooltip content={`Recorded ${fullDate}`}>
					<p className="shrink-0 leading-5 whitespace-nowrap text-caption text-fg-2">
						Archived {formatShortAgo(archivedDate)}
					</p>
				</Tooltip>
			);
		}
		if (isDateEditing && canEditDate) {
			return (
				<input
					type="text"
					value={dateValue}
					onChange={handleDateChange}
					onBlur={handleDateBlur}
					onKeyDown={handleDateKeyDown}
					aria-label="Recorded date"
					// biome-ignore lint/a11y/noAutofocus: opened by an explicit click
					autoFocus
					className="flex-1 px-1 -mx-1 min-w-0 h-5 leading-5 rounded-md ring-1 outline-none text-caption text-fg-1 bg-app-sunken ring-app-line-strong focus:ring-2 focus:ring-app-accent"
					placeholder="YYYY-MM-DD HH:mm:ss"
				/>
			);
		}
		return (
			<Tooltip content={`Recorded ${fullDate}`}>
				<button
					type="button"
					onClick={handleDateClick}
					aria-label={canEditDate ? `Edit date, ${fullDate}` : undefined}
					aria-pressed={canEditDate ? undefined : showFullDate}
					className="shrink-0 h-5 leading-5 whitespace-nowrap rounded transition-colors duration-150 ease-snap text-caption text-fg-2 hover:text-fg-1 focus-ring"
				>
					{showFullDate ? fullDate : formatShortAgo(effectiveDate)}
				</button>
			</Tooltip>
		);
	};

	return (
		<div className="flex flex-col gap-1 min-w-0">
			<div className="min-h-5">
				{isEditing && !sharedCapCard ? (
					<textarea
						rows={1}
						value={title}
						aria-label="Title"
						// biome-ignore lint/a11y/noAutofocus: opened by an explicit click
						autoFocus
						onChange={(e) => setDraft(e.target.value)}
						onBlur={handleTitleBlur}
						onKeyDown={(e) => handleTitleKeyDown(e)}
						className="overflow-hidden block px-1 -mx-1 m-0 w-[calc(100%+8px)] text-ui font-medium tracking-normal leading-5 rounded-md ring-1 resize-none outline-none bg-app-sunken ring-app-line-strong focus:ring-2 focus:ring-app-accent text-fg-1 font-[inherit] [field-sizing:content] max-h-10"
					/>
				) : canEditTitle ? (
					<button
						type="button"
						title={title}
						aria-label={`Rename ${title}`}
						onClick={() => setEditing(true)}
						className="block p-0 m-0 w-full text-left rounded focus-ring"
					>
						<span className="text-ui font-medium tracking-[-0.006em] leading-5 line-clamp-2 text-fg-1 [overflow-wrap:anywhere]">
							{title}
						</span>
					</button>
				) : (
					<p
						title={title}
						className="p-0 m-0 text-ui font-medium tracking-[-0.006em] leading-5 line-clamp-2 text-fg-1 [overflow-wrap:anywhere]"
					>
						{title}
					</p>
				)}
			</div>

			<div className="flex gap-1.5 items-center min-w-0 h-5">
				{sharedStatus}
				{sharedStatus && (
					<span aria-hidden className="leading-5 text-caption text-fg-3">
						·
					</span>
				)}
				{renderDate()}
				{metaEnd && (
					// Inset padding keeps the stat links' focus rings inside the clip.
					<div className="flex overflow-hidden justify-end py-0.5 pr-0.5 pl-2 -my-0.5 -mr-0.5 ml-auto min-w-0">
						{metaEnd}
					</div>
				)}
			</div>
		</div>
	);
};
