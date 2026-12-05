"use client";

import { classNames } from "@cap/utils";
import * as TooltipPrimitive from "@radix-ui/react-tooltip";
import type * as React from "react";

const Tooltip = ({
	children,
	content,
	className,
	position = "top",
	kbd,
	disable,
	delayDuration,
}: {
	children: React.ReactNode;
	content: string;
	className?: string;
	position?: "top" | "bottom" | "left" | "right";
	kbd?: string[];
	disable?: boolean;
	delayDuration?: number;
}) => {
	if (disable) {
		return <>{children}</>;
	}
	return (
		<TooltipPrimitive.Root delayDuration={delayDuration}>
			<TooltipPrimitive.Trigger asChild>{children}</TooltipPrimitive.Trigger>
			<TooltipPrimitive.Portal>
				<TooltipPrimitive.Content
					side={position}
					className={classNames(
						"select-none rounded-md z-[60] text-gray-1 font-medium flex items-center gap-1.5 TooltipContent bg-gray-12 px-2 py-1 text-caption shadow-app-md data-[state=delayed-open]:data-[side=bottom]:animate-slideUpAndFade data-[state=delayed-open]:data-[side=left]:animate-slideRightAndFade data-[state=delayed-open]:data-[side=right]:animate-slideLeftAndFade data-[state=delayed-open]:data-[side=top]:animate-slideDownAndFade",
						className,
					)}
					sideOffset={5}
				>
					{content}
					{kbd && (
						<span className="flex gap-0.5 items-center">
							{kbd.map((key, index) => (
								<kbd
									className="inline-flex justify-center items-center px-1 h-4 font-sans rounded text-micro min-w-4 bg-white/15 text-gray-1"
									key={index.toString()}
								>
									{key}
								</kbd>
							))}
						</span>
					)}
				</TooltipPrimitive.Content>
			</TooltipPrimitive.Portal>
		</TooltipPrimitive.Root>
	);
};

Tooltip.displayName = TooltipPrimitive.Root.displayName;

export { Tooltip };
