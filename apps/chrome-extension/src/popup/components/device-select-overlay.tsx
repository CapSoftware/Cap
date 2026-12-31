import clsx from "clsx";
import { ArrowLeftIcon, CheckIcon, type LucideIcon } from "lucide-react";
import { useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";
import { isPlainKeyPress } from "../../shared/primary-action";

export interface DeviceSelectOption {
	value: string;
	label: string;
	icon: LucideIcon;
}

interface DeviceSelectOverlayProps {
	title: string;
	options: DeviceSelectOption[];
	selectedValue: string;
	onSelect: (value: string) => void;
	onClose: () => void;
}

/**
 * A full-panel device picker. The recorder panel renders inside a narrow,
 * fixed-size iframe, so a popper dropdown overflows it and spills off screen.
 * Instead this slides a sheet over the whole panel with a back button and a
 * scrollable list that always fits the panel bounds.
 */
export const DeviceSelectOverlay = ({
	title,
	options,
	selectedValue,
	onSelect,
	onClose,
}: DeviceSelectOverlayProps) => {
	const dialog = useRef<HTMLDialogElement>(null);

	useLayoutEffect(() => {
		const element = dialog.current;
		if (!element) return;
		element.showModal();
		const selected =
			element.querySelector<HTMLButtonElement>("[aria-pressed=true]") ??
			element.querySelector<HTMLButtonElement>("[aria-pressed]");
		selected?.focus();
		return () => element.close();
	}, []);

	return createPortal(
		<dialog
			ref={dialog}
			className="cap-sheet-in fixed inset-0 m-0 flex h-full max-h-none w-full max-w-none flex-col border-0 bg-gray-2 p-0"
			aria-label={title}
			onCancel={onClose}
			onKeyDown={(event) => {
				if (event.key === "Escape" || event.key === "Enter") {
					event.stopPropagation();
					if (!isPlainKeyPress(event.nativeEvent)) event.preventDefault();
					return;
				}
				if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key))
					return;
				event.preventDefault();
				const items = Array.from(
					event.currentTarget.querySelectorAll<HTMLButtonElement>(
						"[aria-pressed]",
					),
				);
				const index =
					event.target instanceof HTMLButtonElement
						? items.indexOf(event.target)
						: -1;
				const last = items.length - 1;
				const next = {
					ArrowDown: index >= last ? 0 : index + 1,
					ArrowUp: index <= 0 ? last : index - 1,
					Home: 0,
					End: last,
				}[event.key];
				if (next !== undefined) items[next]?.focus();
			}}
		>
			<div className="flex h-[3rem] shrink-0 items-center gap-[0.5rem] border-b border-gray-3 bg-gray-2 px-[0.75rem]">
				<button
					aria-keyshortcuts="Escape"
					type="button"
					onClick={onClose}
					aria-label="Back"
					className="flex size-7 items-center justify-center rounded-lg text-gray-11 transition-colors hover:bg-gray-3 hover:text-[--text-primary] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--blue-8)]"
				>
					<ArrowLeftIcon className="size-4" aria-hidden />
				</button>
				<span className="text-[0.875rem] font-medium text-[--text-primary]">
					{title}
				</span>
			</div>
			<div className="flex-1 overflow-y-auto overscroll-contain p-[0.5rem]">
				<ul className="flex flex-col gap-[0.125rem]">
					{options.map((option) => {
						const Icon = option.icon;
						const selected = option.value === selectedValue;
						return (
							<li key={option.value}>
								<button
									type="button"
									onClick={() => onSelect(option.value)}
									aria-pressed={selected}
									title={option.label}
									className={clsx(
										"flex w-full items-center gap-[0.5rem] rounded-lg px-[0.625rem] py-[0.5rem] text-left text-[0.875rem] transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--blue-8)]",
										selected
											? "bg-[var(--blue-3)] text-[var(--blue-11)]"
											: "text-[--text-primary] hover:bg-gray-3",
									)}
								>
									<Icon
										className={clsx(
											"size-4 shrink-0",
											selected ? "text-[var(--blue-11)]" : "text-gray-11",
										)}
										aria-hidden
									/>
									<span className="flex-1 truncate">{option.label}</span>
									{selected && (
										<CheckIcon
											className="size-4 shrink-0 text-[var(--blue-11)]"
											aria-hidden
										/>
									)}
								</button>
							</li>
						);
					})}
				</ul>
			</div>
			<div
				className="flex shrink-0 justify-center gap-4 border-t border-gray-3 px-2 py-2 text-[0.75rem] text-gray-11"
				aria-hidden
			>
				<span>↑↓ Move</span>
				<span>↵ Choose</span>
				<span>Esc Back</span>
			</div>
		</dialog>,
		document.body,
	);
};
