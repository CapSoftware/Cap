import { Check, Link2, LoaderCircle, PenLine } from "lucide-react";
import { memo, useEffect, useRef, useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { Kbd } from "@/components/app-ui/kbd";
import { Tooltip } from "@/components/Tooltip";
import { formatClock } from "@/lib/player-time";
import type { TranscriptEntry } from "../utils/parse-transcript-vtt";

export const TranscriptRow = memo(function TranscriptRow({
	entry,
	selected,
	copied = false,
	canEdit,
	isSaving,
	onSelect,
	onEdit,
	onCopyLink,
}: {
	entry: TranscriptEntry;
	selected: boolean;
	copied?: boolean;
	canEdit: boolean;
	isSaving: boolean;
	onSelect: (entry: TranscriptEntry) => void;
	onEdit: (entry: TranscriptEntry) => void;
	onCopyLink?: (entry: TranscriptEntry) => void;
}) {
	const clock = formatClock(entry.startTime);
	return (
		<div
			className={`group flex items-start gap-1 rounded-lg px-2 transition-colors duration-150 ease-snap ${
				selected ? "bg-app-hover" : "hover:bg-app-hover"
			}`}
		>
			<button
				className="flex flex-1 gap-3 items-baseline py-1.5 min-w-0 text-left rounded-lg focus-visible:outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)]"
				onClick={() => onSelect(entry)}
				type="button"
				aria-current={selected || undefined}
				aria-label={`Play from ${clock}. ${entry.text}`}
			>
				<span
					className={`w-10 tabular-nums shrink-0 text-caption ${
						selected ? "font-medium text-app-accent-text" : "text-fg-2"
					}`}
				>
					{clock}
				</span>
				<span
					className={`min-w-0 flex-1 text-ui transition-colors duration-150 ${
						selected ? "text-fg-1" : "text-fg-2 group-hover:text-fg-1"
					}`}
				>
					{entry.text}
				</span>
			</button>
			<div className="flex items-center gap-0.5 mt-1 shrink-0">
				{onCopyLink && (
					<Tooltip content={copied ? "Copied" : "Copy link to timestamp"}>
						<button
							type="button"
							onClick={(event) => {
								event.stopPropagation();
								onCopyLink(entry);
							}}
							aria-label={`Copy link at ${clock}`}
							className={`hit flex justify-center items-center rounded-md transition-[opacity,background-color,color] duration-150 size-6 shrink-0 text-fg-3 hover:bg-app-press hover:text-fg-1 focus-visible:opacity-100 focus-visible:outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)] [@media(hover:none)]:opacity-100 ${
								copied
									? "opacity-100 text-fg-1"
									: "opacity-0 group-hover:opacity-100"
							}`}
						>
							<Icon icon={copied ? Check : Link2} size={14} />
						</button>
					</Tooltip>
				)}
				{canEdit && (
					<button
						disabled={isSaving}
						onClick={(event) => {
							event.stopPropagation();
							onEdit(entry);
						}}
						type="button"
						data-transcript-edit={entry.id}
						aria-label={`Edit line at ${clock}`}
						title="Edit transcript entry"
						className="hit flex justify-center items-center rounded-md opacity-0 transition-[opacity,background-color,color] duration-150 size-6 shrink-0 text-fg-3 hover:bg-app-press hover:text-fg-1 focus-visible:opacity-100 focus-visible:outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)] group-hover:opacity-100 [@media(hover:none)]:opacity-100"
					>
						<Icon icon={PenLine} size={14} />
					</button>
				)}
			</div>
		</div>
	);
});

const isMacLike = () =>
	typeof navigator !== "undefined" &&
	/Mac|iPhone|iPad|iPod/.test(navigator.platform || navigator.userAgent);

export function TranscriptEditor({
	entry,
	isSaving,
	onSave,
	onCancel,
}: {
	entry: TranscriptEntry;
	isSaving: boolean;
	onSave: (text: string) => Promise<void>;
	onCancel: () => void;
}) {
	const [editText, setEditText] = useState(entry.text);
	const textareaRef = useRef<HTMLTextAreaElement>(null);
	const [mac] = useState(isMacLike);
	const clock = formatClock(entry.startTime);
	const canSave = !isSaving && editText.trim().length > 0;

	useEffect(() => {
		const textarea = textareaRef.current;
		if (!textarea) return;
		textarea.focus();
		const end = textarea.value.length;
		textarea.setSelectionRange(end, end);
	}, []);

	return (
		<div className="flex-1 py-2 min-w-0">
			<textarea
				ref={textareaRef}
				disabled={isSaving}
				value={editText}
				aria-label={`Edit line at ${clock}`}
				onChange={(e) => setEditText(e.target.value)}
				onKeyDown={(event) => {
					if (event.key === "Escape") {
						event.preventDefault();
						event.stopPropagation();
						onCancel();
						return;
					}
					if (
						event.key === "Enter" &&
						(event.metaKey || event.ctrlKey) &&
						!event.nativeEvent.isComposing
					) {
						event.preventDefault();
						if (canSave) void onSave(editText);
					}
				}}
				className="w-full resize-none rounded-lg border border-app-line-strong bg-app-surface p-2.5 text-ui text-fg-1 outline-none transition-[border-color,box-shadow] duration-150 placeholder:text-fg-3 focus:border-app-accent focus:shadow-[0_0_0_3px_var(--app-accent-soft)] disabled:opacity-60"
				rows={Math.max(2, Math.ceil(editText.length / 60))}
				onClick={(e) => e.stopPropagation()}
				placeholder="Edit this line"
			/>
			<div className="flex gap-2 justify-end items-center mt-2">
				<p className="flex gap-1 items-center mr-auto text-caption text-fg-2 [@media(pointer:coarse)]:hidden">
					<Kbd>{mac ? "⌘" : "Ctrl"}</Kbd>
					<Kbd>Enter</Kbd>
					<span>to save</span>
				</p>
				<AppButton
					variant="secondary"
					size="md"
					className="[@media(pointer:coarse)]:h-10"
					onClick={(e) => {
						e.stopPropagation();
						onCancel();
					}}
					disabled={isSaving}
				>
					Cancel
				</AppButton>
				<AppButton
					variant="primary"
					size="md"
					className="[@media(pointer:coarse)]:h-10"
					onClick={(e) => {
						e.stopPropagation();
						void onSave(editText);
					}}
					disabled={!canSave}
				>
					{isSaving && (
						<Icon
							icon={LoaderCircle}
							size={14}
							className="motion-safe:animate-spin"
						/>
					)}
					Save
				</AppButton>
			</div>
		</div>
	);
}
