"use client";

import { Input } from "@cap/ui";
import type { Folder } from "@cap/web-domain";
import clsx from "clsx";
import { Check } from "lucide-react";
import { useRef } from "react";
import { Icon } from "@/components/app-ui/icon";
import {
	FolderDoodle,
	libraryDoodleHost,
} from "../../_components/library-doodles";

export const DEFAULT_FOLDER_COLOR: Folder.FolderColor = "normal";

// Sampled from the folder artwork in the library rail, so the swatch matches
// the folder it creates.
const FOLDER_COLOR_OPTIONS: {
	value: Folder.FolderColor;
	label: string;
	color: string;
	check: string;
}[] = [
	{ value: "normal", label: "Default", color: "#818181", check: "text-white" },
	{ value: "blue", label: "Blue", color: "#70a6db", check: "text-white" },
	{ value: "red", label: "Red", color: "#db7070", check: "text-white" },
	{
		value: "yellow",
		label: "Yellow",
		color: "#f1ce7f",
		check: "text-black/70",
	},
];

export function FolderColorPicker({
	value,
	onChange,
	disabled,
}: {
	value: Folder.FolderColor;
	onChange: (color: Folder.FolderColor) => void;
	disabled?: boolean;
}) {
	const buttons = useRef<(HTMLButtonElement | null)[]>([]);
	const selectedIndex = Math.max(
		0,
		FOLDER_COLOR_OPTIONS.findIndex((option) => option.value === value),
	);

	const move = (from: number, step: number) => {
		const count = FOLDER_COLOR_OPTIONS.length;
		const next = (from + step + count) % count;
		const option = FOLDER_COLOR_OPTIONS[next];
		if (!option) return;
		onChange(option.value);
		buttons.current[next]?.focus();
	};

	return (
		<div
			role="radiogroup"
			aria-label="Folder color"
			className="flex gap-1 items-center -ml-1 min-w-0"
		>
			{FOLDER_COLOR_OPTIONS.map((option, index) => {
				const selected = value === option.value;
				return (
					// biome-ignore lint/a11y/useSemanticElements: swatch buttons in an ARIA radiogroup with roving focus.
					<button
						type="button"
						role="radio"
						key={option.value}
						ref={(node) => {
							buttons.current[index] = node;
						}}
						aria-label={option.label}
						aria-checked={selected}
						tabIndex={index === selectedIndex ? 0 : -1}
						title={option.label}
						disabled={disabled}
						onClick={() => onChange(option.value)}
						onKeyDown={(event) => {
							if (event.key === "ArrowRight" || event.key === "ArrowDown") {
								event.preventDefault();
								move(index, 1);
							} else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
								event.preventDefault();
								move(index, -1);
							}
						}}
						className="group/swatch grid place-items-center rounded-full size-8 max-sm:size-10 [@media(pointer:coarse)]:size-10 focus-ring disabled:opacity-50"
					>
						<span
							className={clsx(
								"grid place-items-center rounded-full ring-offset-2 transition-shadow duration-150 size-6 ring-offset-app-raised shadow-[inset_0_0_0_1px_rgba(0,0,0,0.12)] motion-reduce:transition-none",
								selected
									? "ring-2 ring-app-fg"
									: "group-hover/swatch:ring-2 group-hover/swatch:ring-app-line-strong group-disabled/swatch:ring-0",
							)}
							style={{ backgroundColor: option.color }}
						>
							{selected && (
								<Icon icon={Check} size={14} className={option.check} />
							)}
						</span>
					</button>
				);
			})}
		</div>
	);
}

export function FolderDetailsFields({
	name,
	onNameChange,
	color,
	onColorChange,
	onSubmit,
	placeholder,
	disabled,
}: {
	name: string;
	onNameChange: (name: string) => void;
	color: Folder.FolderColor;
	onColorChange: (color: Folder.FolderColor) => void;
	onSubmit: () => void;
	placeholder: string;
	disabled?: boolean;
}) {
	return (
		<div className={clsx(libraryDoodleHost, "flex gap-4 items-center")}>
			<div className="flex justify-center items-center rounded-lg size-12 shrink-0 bg-app-press">
				<FolderDoodle key={color} size={32} color={color} />
			</div>
			<div className="flex flex-col flex-1 gap-3 min-w-0">
				<Input
					autoFocus
					value={name}
					disabled={disabled}
					maxLength={255}
					onChange={(event) => onNameChange(event.target.value)}
					onKeyDown={(event) => {
						if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
						event.preventDefault();
						onSubmit();
					}}
					required
					placeholder={placeholder}
					aria-label={placeholder}
				/>
				<FolderColorPicker
					value={color}
					onChange={onColorChange}
					disabled={disabled}
				/>
			</div>
		</div>
	);
}
