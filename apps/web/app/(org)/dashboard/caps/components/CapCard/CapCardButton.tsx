"use client";

import { Button } from "@cap/ui";
import clsx from "clsx";
import type { MouseEvent } from "react";
import React from "react";
import { Tooltip } from "@/components/Tooltip";

interface CapCardButtonProps {
	tooltipContent: string;
	onClick?: (e: MouseEvent) => void;
	disabled?: boolean;
	className: string;
	icon: React.JSX.Element;
	asChild?: boolean;
}

export const CapCardButton = ({
	tooltipContent,
	onClick = () => {},
	disabled,
	className,
	icon,
	asChild,
}: CapCardButtonProps) => {
	return (
		<Tooltip key={tooltipContent} content={tooltipContent}>
			<Button
				onClick={onClick}
				disabled={disabled}
				asChild={asChild}
				className={clsx(
					"!size-7 !p-0 min-w-fit rounded-lg bg-app-raised border-transparent text-gray-12 shadow-app-sm hover:bg-app-raised hover:border-transparent hover:text-gray-12 hover:shadow-app-md focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-8",
					className,
				)}
				variant="white"
				size="sm"
				aria-label={tooltipContent}
			>
				{React.cloneElement(icon, {
					className: clsx(icon.props.className, "size-3.5"),
				})}
			</Button>
		</Tooltip>
	);
};
