"use client";

import { Mic, Monitor, Video } from "lucide-react";
import { Icon } from "@/components/app-ui/icon";
import type { RecordIntentKind } from "../timeline/TimelineComposer";

/**
 * The three media reply kinds, shared by every composer that offers them
 * (sidebar, reaction bar, timeline) so the icons and ordering never drift.
 */
export const RECORD_OPTIONS: { kind: RecordIntentKind; label: string }[] = [
	{ kind: "screen", label: "Record screen" },
	{ kind: "camera", label: "Record camera" },
	{ kind: "voice", label: "Record voice note" },
];

export function RecordIcon({ kind }: { kind: RecordIntentKind }) {
	return (
		<Icon
			icon={kind === "voice" ? Mic : kind === "camera" ? Video : Monitor}
			size={16}
		/>
	);
}

/**
 * One icon button per media reply kind, styled for a light composer row.
 * `onPointerDown` preventDefault belongs on the caller's row when the buttons
 * sit next to a focused input (a blur-first would unmount them mid-click).
 */
export function RecordActionButtons({
	disabled,
	onSelect,
}: {
	disabled?: boolean;
	onSelect: (kind: RecordIntentKind) => void;
}) {
	return (
		<>
			{RECORD_OPTIONS.map((option) => (
				<button
					key={option.kind}
					type="button"
					aria-label={option.label}
					title={option.label}
					disabled={disabled}
					onClick={() => onSelect(option.kind)}
					className="flex size-8 shrink-0 items-center justify-center rounded-lg text-fg-3 transition-colors duration-150 hover:bg-app-hover hover:text-fg-1 active:bg-app-press focus-ring disabled:pointer-events-none disabled:opacity-50 [@media(pointer:coarse)]:size-10"
				>
					<RecordIcon kind={option.kind} />
				</button>
			))}
		</>
	);
}
