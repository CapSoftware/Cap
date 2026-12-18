"use client";

import { ArrowLeftIcon } from "lucide-react";
import { useEffect, useRef } from "react";
import { Icon } from "@/components/app-ui/icon";

export const RecorderPanelHeader = ({
	title,
	onBack,
}: {
	title: string;
	onBack: () => void;
}) => {
	const backRef = useRef<HTMLButtonElement>(null);

	// The button that opened the panel unmounts with it, so keyboard focus
	// would otherwise fall back to the page.
	useEffect(() => {
		backRef.current?.focus({ preventScroll: true });
	}, []);

	return (
		<div className="grid h-12 shrink-0 grid-cols-[32px_1fr_32px] items-center gap-2 border-b border-app-line px-2">
			<button
				ref={backRef}
				type="button"
				onClick={onBack}
				aria-label="Back"
				className="flex size-8 items-center justify-center rounded-lg text-fg-2 transition-colors duration-150 ease-snap hover:bg-app-hover hover:text-fg-1 focus-ring [@media(pointer:coarse)]:size-10"
			>
				<Icon icon={ArrowLeftIcon} size={16} />
			</button>
			<h2 className="truncate text-center text-ui font-medium text-fg-1">
				{title}
			</h2>
			<span aria-hidden />
		</div>
	);
};
