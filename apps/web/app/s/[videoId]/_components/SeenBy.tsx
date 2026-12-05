"use client";

import { Popover, PopoverContent, PopoverTrigger } from "@cap/ui";
import { use } from "react";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { SEEN_BY_LIMIT, type SeenByViewer } from "../seen-by-types";
import { RelativeTime } from "./RelativeTime";
import { fromNow } from "./utils/from-now";

const firstName = (name: string) => name.trim().split(/\s+/)[0] || name;

function summary(viewers: SeenByViewer[]) {
	const [first, second] = viewers;
	if (!first) return "";
	const full = viewers.length >= SEEN_BY_LIMIT;
	if (!second) return `Seen by ${firstName(first.name)}`;
	if (viewers.length === 2)
		return `Seen by ${firstName(first.name)} and ${firstName(second.name)}`;
	const others = viewers.length - 1;
	return `Seen by ${firstName(first.name)} and ${others}${full ? "+" : ""} others`;
}

/**
 * Owner-only: which signed-in teammates have opened this Cap. The avatars sit
 * in the meta line; the full list opens on click.
 */
export function SeenBy({ viewers }: { viewers: Promise<SeenByViewer[]> }) {
	const list = use(viewers);
	if (list.length === 0) return null;
	const faces = list.slice(0, 4);

	return (
		<Popover>
			<PopoverTrigger asChild>
				<button
					type="button"
					className="flex gap-1.5 items-center px-1 -mx-1 min-w-0 rounded-md transition-colors duration-150 shrink-0 text-fg-3 hover:bg-app-hover hover:text-fg-2 focus-visible:outline-none focus-visible:shadow-app-ring"
				>
					<span aria-hidden className="flex -space-x-1.5">
						{faces.map((viewer) => (
							<SignedImageUrl
								key={viewer.id}
								image={viewer.image}
								name={viewer.name}
								className="ring-2 size-5 ring-app-bg"
								letterClass="text-[10px]"
							/>
						))}
					</span>
					<span className="truncate max-sm:sr-only">{summary(list)}</span>
				</button>
			</PopoverTrigger>
			<PopoverContent align="start" className="p-1.5 w-64">
				<p className="px-2 pt-1 pb-2 font-medium text-caption text-fg-2">
					Seen by {list.length}
					{list.length >= SEEN_BY_LIMIT ? "+" : ""}{" "}
					{list.length === 1 ? "person" : "people"}
				</p>
				<ul className="overflow-y-auto max-h-72">
					{list.map((viewer) => (
						<li
							key={viewer.id}
							className="flex gap-2.5 items-center px-2 h-9 rounded-md"
						>
							<SignedImageUrl
								image={viewer.image}
								name={viewer.name}
								className="size-6 shrink-0"
								letterClass="text-micro"
							/>
							<span className="flex-1 min-w-0 font-medium truncate text-ui text-fg-1">
								{viewer.name}
							</span>
							<span className="shrink-0 text-caption text-fg-3">
								<RelativeTime date={new Date(viewer.seenAt)} format={fromNow} />
							</span>
						</li>
					))}
				</ul>
			</PopoverContent>
		</Popover>
	);
}
