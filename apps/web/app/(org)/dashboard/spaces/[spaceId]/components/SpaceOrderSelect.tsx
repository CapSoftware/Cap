"use client";

import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuTrigger,
} from "@cap/ui";
import clsx from "clsx";
import {
	ArrowDownWideNarrow,
	ArrowUpWideNarrow,
	Check,
	ChevronDown,
	GripVertical,
	type LucideIcon,
} from "lucide-react";
import { useRouter } from "next/navigation";
import { useTransition } from "react";
import { toast } from "sonner";
import { setSpaceVideoOrder } from "@/actions/spaces/video-order";
import { Icon } from "@/components/app-ui/icon";
import {
	SPACE_VIDEO_ORDER_OPTIONS,
	type SpaceVideoOrder,
} from "@/lib/space-video-order";
import { listControlClass } from "../../../caps/components/CapListHeader";

const ORDER_ICONS: Record<SpaceVideoOrder, LucideIcon> = {
	newest: ArrowDownWideNarrow,
	oldest: ArrowUpWideNarrow,
	custom: GripVertical,
};

export function SpaceOrderSelect({
	spaceId,
	order,
}: {
	spaceId: string;
	order: SpaceVideoOrder;
}) {
	const router = useRouter();
	const [isPending, startTransition] = useTransition();
	const active =
		SPACE_VIDEO_ORDER_OPTIONS.find((option) => option.value === order) ??
		SPACE_VIDEO_ORDER_OPTIONS[0];

	const choose = (next: SpaceVideoOrder) => {
		if (next === order) return;
		startTransition(async () => {
			try {
				await setSpaceVideoOrder(spaceId, next);
			} catch {
				toast.error("Couldn't change the order. Please try again.");
				return;
			}
			router.refresh();
			if (next === "custom")
				toast.success("Custom order is on. Drag Caps to arrange them.");
		});
	};

	return (
		<DropdownMenu>
			<DropdownMenuTrigger asChild>
				<button
					type="button"
					aria-label={`Order for everyone: ${active?.label}`}
					disabled={isPending}
					className={clsx(listControlClass, "gap-2 px-3")}
				>
					<Icon icon={ORDER_ICONS[order]} size={16} className="text-fg-3" />
					<span>{active?.label}</span>
					<Icon icon={ChevronDown} size={14} className="text-fg-3" />
				</button>
			</DropdownMenuTrigger>
			<DropdownMenuContent align="end" className="min-w-52">
				<p className="px-2 pt-1 pb-1.5 text-caption text-fg-3">
					Sets the order for everyone in this space
				</p>
				{SPACE_VIDEO_ORDER_OPTIONS.map((option) => (
					<DropdownMenuItem
						key={option.value}
						onClick={() => choose(option.value)}
						className={clsx(
							"gap-2 rounded-lg",
							option.value === order && "text-fg-1",
						)}
					>
						<Icon
							icon={ORDER_ICONS[option.value]}
							size={16}
							className="text-fg-3"
						/>
						<span className="flex-1">{option.label}</span>
						{option.value === order && (
							<Icon icon={Check} size={16} className="text-fg-1" />
						)}
					</DropdownMenuItem>
				))}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}
