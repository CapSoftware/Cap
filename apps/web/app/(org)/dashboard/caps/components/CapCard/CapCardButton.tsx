"use client";

import clsx from "clsx";
import type { MouseEvent } from "react";
import React from "react";
import { Tooltip } from "@/components/Tooltip";

interface CapCardButtonProps
	extends Omit<
		React.ButtonHTMLAttributes<HTMLButtonElement>,
		"onClick" | "className"
	> {
	tooltipContent: string;
	onClick?: (e: MouseEvent) => void;
	disabled?: boolean;
	className: string;
	icon: React.JSX.Element;
	asChild?: boolean;
}

export const CapCardButton = React.forwardRef<
	HTMLButtonElement,
	CapCardButtonProps
>(
	(
		{
			tooltipContent,
			onClick = () => {},
			disabled,
			className,
			icon,
			asChild: _asChild,
			...rest
		},
		ref,
	) => {
		return (
			<Tooltip key={tooltipContent} content={tooltipContent} position="bottom">
				<button
					ref={ref}
					type="button"
					onClick={onClick}
					disabled={disabled}
					aria-label={tooltipContent}
					className={clsx(
						"inline-flex justify-center items-center rounded-lg transition-[box-shadow,color] duration-150 ease-snap size-8 bg-app-raised text-fg-2 shadow-app-sm hover:text-fg-1 hover:shadow-app-md focus-ring disabled:opacity-50",
						className,
					)}
					{...rest}
				>
					{icon}
				</button>
			</Tooltip>
		);
	},
);
CapCardButton.displayName = "CapCardButton";
