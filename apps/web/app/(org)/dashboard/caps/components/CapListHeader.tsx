"use client";

import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuTrigger,
} from "@cap/ui";
import clsx from "clsx";
import { Check, ChevronDown, Minus } from "lucide-react";
import { useRouter } from "next/navigation";
import { type ReactNode, useTransition } from "react";
import { toast } from "sonner";
import { setDashboardPageSize } from "@/actions/caps/page-size";
import { Icon } from "@/components/app-ui/icon";
import type { PageSelectionState } from "@/lib/cap-selection";
import { DASHBOARD_PAGE_SIZES } from "@/lib/dashboard-page-size";

export const listControlClass =
	"flex items-center justify-center h-8 [@media(pointer:coarse)]:h-10 text-ui font-medium rounded-lg border transition-colors duration-150 ease-snap text-fg-2 bg-app-surface border-app-line shadow-app-xs hover:bg-app-hover hover:border-app-line-strong hover:text-fg-1 focus-ring disabled:opacity-60";

export function SelectAllCheckbox({
	state,
	onToggle,
	disabled,
}: {
	state: PageSelectionState;
	onToggle: () => void;
	disabled?: boolean;
}) {
	return (
		<button
			type="button"
			aria-pressed={state === "all" ? true : state === "some" ? "mixed" : false}
			aria-label="Select all on this page"
			title="Select all on this page"
			disabled={disabled}
			onClick={onToggle}
			className={clsx(
				"flex justify-center items-center w-[22px] h-[22px] rounded-md border shadow-sm transition-[background-color,border-color,transform] duration-150 shrink-0 active:scale-90",
				"hit focus-ring disabled:opacity-50 motion-reduce:transition-none motion-reduce:active:scale-100",
				state === "none"
					? "border-app-line-strong bg-app-surface hover:border-gray-8"
					: "bg-blue-9 border-blue-9",
			)}
		>
			<Icon
				icon={state === "some" ? Minus : Check}
				size={14}
				strokeWidth={2}
				className={clsx(
					"text-white transition-[opacity,transform] duration-150 ease-out",
					state === "none" ? "opacity-0 scale-50" : "opacity-100 scale-100",
				)}
			/>
		</button>
	);
}

export function PageSizeSelect({ pageSize }: { pageSize: number }) {
	const router = useRouter();
	const [isPending, startTransition] = useTransition();

	const choose = (next: number) => {
		if (next === pageSize) return;
		startTransition(async () => {
			try {
				await setDashboardPageSize(next);
			} catch {
				toast.error("Couldn't save your page size. Please try again.");
				return;
			}
			const url = new URL(window.location.href);
			url.searchParams.delete("page");
			url.searchParams.delete("limit");
			router.replace(`${url.pathname}${url.search}`, {
				scroll: false,
			});
			router.refresh();
		});
	};

	return (
		<DropdownMenu>
			<DropdownMenuTrigger asChild>
				<button
					type="button"
					aria-label={`Caps per page: ${pageSize}`}
					disabled={isPending}
					className={clsx(listControlClass, "gap-2 px-3 tabular-nums")}
				>
					<span>{pageSize} per page</span>
					<Icon icon={ChevronDown} size={14} className="text-fg-3" />
				</button>
			</DropdownMenuTrigger>
			<DropdownMenuContent align="end" className="min-w-36">
				{DASHBOARD_PAGE_SIZES.map((size) => (
					<DropdownMenuItem
						key={size}
						onClick={() => choose(size)}
						role="menuitemradio"
						aria-checked={size === pageSize}
						className={clsx("tabular-nums", size === pageSize && "text-fg-1")}
					>
						<span className="flex-1">{size} per page</span>
						{size === pageSize && (
							<Icon icon={Check} size={14} className="text-fg-1" />
						)}
					</DropdownMenuItem>
				))}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}

export function CapListHeader({
	title,
	count,
	selectionState,
	onToggleSelectAll,
	actions,
}: {
	title: string;
	count?: number;
	selectionState?: PageSelectionState;
	onToggleSelectAll?: () => void;
	actions?: ReactNode;
}) {
	return (
		<div className="flex flex-wrap gap-3 justify-between items-center mb-5 w-full">
			<div className="flex gap-2.5 items-center min-w-0">
				{selectionState && onToggleSelectAll && (
					<SelectAllCheckbox
						state={selectionState}
						onToggle={onToggleSelectAll}
					/>
				)}
				<h2 className="truncate text-title-sm text-fg-1">{title}</h2>
				{typeof count === "number" && (
					<span className="tabular-nums text-body text-fg-2">
						{count.toLocaleString("en-US")}
					</span>
				)}
			</div>
			{actions && (
				<div className="flex flex-wrap gap-2 items-center">{actions}</div>
			)}
		</div>
	);
}
