"use client";

import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "@cap/ui";
import clsx from "clsx";
import { Download, Plus, Upload } from "lucide-react";
import Link from "next/link";
import { Tooltip } from "@/components/Tooltip";

type Props = {
	collapsed: boolean;
	importHref: string;
	onNavigate?: () => void;
};

export function NewCapMenu({ collapsed, importHref, onNavigate }: Props) {
	return (
		<div className={clsx("mt-3", collapsed && "flex justify-center")}>
			<DropdownMenu modal={false}>
				<Tooltip disable={!collapsed} content="New Cap" position="right">
					<DropdownMenuTrigger asChild>
						<button
							type="button"
							aria-label="New Cap"
							className={clsx(
								"flex items-center gap-2 rounded-lg bg-gray-12 text-gray-1 shadow-app-xs transition-[opacity,transform] duration-150 ease-app hover:opacity-90 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-8 focus-visible:ring-offset-2 focus-visible:ring-offset-app-bg data-[state=open]:opacity-90",
								collapsed ? "justify-center size-8" : "w-full h-8 px-2.5",
							)}
						>
							<Plus className="size-4 shrink-0" strokeWidth={2.25} />
							{!collapsed && (
								<span className="text-[13px] font-medium leading-5">
									New Cap
								</span>
							)}
						</button>
					</DropdownMenuTrigger>
				</Tooltip>
				<DropdownMenuContent
					align="start"
					side={collapsed ? "right" : "bottom"}
					sideOffset={6}
					className="w-60"
				>
					<DropdownMenuItem asChild>
						<Link href="/dashboard/caps/record" onClick={onNavigate}>
							<span className="flex justify-center items-center size-4 shrink-0">
								<span className="rounded-full size-2.5 bg-app-record" />
							</span>
							<span className="flex-1">Record in browser</span>
						</Link>
					</DropdownMenuItem>
					<DropdownMenuItem asChild>
						<Link href={importHref} onClick={onNavigate}>
							<Upload className="size-4 shrink-0 text-gray-10" />
							<span className="flex-1">Upload or import</span>
						</Link>
					</DropdownMenuItem>
					<DropdownMenuSeparator />
					<DropdownMenuItem asChild>
						<a
							href="https://cap.so/download"
							target="_blank"
							rel="noopener noreferrer"
						>
							<Download className="size-4 shrink-0 text-gray-10" />
							<span className="flex-1">Get the desktop app</span>
						</a>
					</DropdownMenuItem>
				</DropdownMenuContent>
			</DropdownMenu>
		</div>
	);
}
