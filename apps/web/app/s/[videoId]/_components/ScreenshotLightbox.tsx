"use client";

import * as DialogPrimitive from "@radix-ui/react-dialog";
import clsx from "clsx";
import { ExternalLink, X } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { Icon } from "@/components/app-ui/icon";

const CHROME_BUTTON =
	"inline-flex h-10 items-center justify-center gap-1.5 rounded-lg text-ui font-medium text-white/80 transition-colors duration-150 ease-snap hover:bg-white/10 hover:text-white focus-ring";

export default function ScreenshotLightbox({
	open,
	onOpenChange,
	src,
	alt,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	src: string;
	alt: string;
}) {
	const [zoomed, setZoomed] = useState(false);
	const scrollRef = useRef<HTMLDivElement | null>(null);
	// Where the viewer clicked, as a fraction of the fitted image, so actual
	// size opens on that spot instead of the top-left corner.
	const focusPoint = useRef<{ x: number; y: number } | null>(null);

	useLayoutEffect(() => {
		if (!zoomed) return;
		const el = scrollRef.current;
		const point = focusPoint.current;
		if (!el || !point) return;
		el.scrollLeft = point.x * el.scrollWidth - el.clientWidth / 2;
		el.scrollTop = point.y * el.scrollHeight - el.clientHeight / 2;
	}, [zoomed]);

	return (
		<DialogPrimitive.Root
			open={open}
			onOpenChange={(next) => {
				if (!next) setZoomed(false);
				onOpenChange(next);
			}}
		>
			<DialogPrimitive.Portal>
				<DialogPrimitive.Overlay className="fixed inset-0 z-[500] bg-black/90 data-[state=open]:animate-fadeIn data-[state=closed]:animate-fadeOut motion-reduce:animate-none" />
				<DialogPrimitive.Content
					aria-describedby={undefined}
					className="fixed inset-0 z-[501] outline-none data-[state=open]:animate-fadeIn data-[state=closed]:animate-fadeOut motion-reduce:animate-none"
				>
					<DialogPrimitive.Title className="sr-only">
						{alt}
					</DialogPrimitive.Title>
					<div
						ref={scrollRef}
						className={clsx(
							"size-full",
							zoomed ? "overflow-auto" : "overflow-hidden",
						)}
					>
						<div
							className={clsx(
								"flex justify-center items-center",
								zoomed ? "w-max min-w-full min-h-full p-4" : "size-full px-4",
							)}
						>
							<button
								type="button"
								aria-label={zoomed ? "Fit to screen" : "View actual size"}
								onClick={(event) => {
									if (!zoomed) {
										const rect = event.currentTarget.getBoundingClientRect();
										focusPoint.current =
											rect.width > 0 && rect.height > 0
												? {
														x: (event.clientX - rect.left) / rect.width,
														y: (event.clientY - rect.top) / rect.height,
													}
												: null;
									}
									setZoomed((z) => !z);
								}}
								className={clsx(
									"block shrink-0 rounded-lg focus-ring",
									zoomed ? "cursor-zoom-out" : "cursor-zoom-in",
								)}
							>
								<img
									src={src}
									alt={alt}
									draggable={false}
									className={clsx(
										"block touch-pinch-zoom select-none rounded-lg",
										zoomed
											? "max-w-none"
											: "max-h-[calc(100dvh-8rem)] max-w-[calc(100vw-2rem)] object-contain",
									)}
								/>
							</button>
						</div>
					</div>
					<div className="flex absolute top-3 right-3 gap-1 items-center">
						<a
							href={src}
							target="_blank"
							rel="noopener noreferrer"
							className={clsx(CHROME_BUTTON, "px-3")}
						>
							<Icon icon={ExternalLink} size={16} />
							Open original
							<span className="sr-only"> (opens in a new tab)</span>
						</a>
						<DialogPrimitive.Close
							aria-label="Close"
							className={clsx(CHROME_BUTTON, "w-10")}
						>
							<Icon icon={X} size={20} />
						</DialogPrimitive.Close>
					</div>
				</DialogPrimitive.Content>
			</DialogPrimitive.Portal>
		</DialogPrimitive.Root>
	);
}
