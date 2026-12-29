"use client";

import { DropdownMenuItem } from "@cap/ui";
import type { Video } from "@cap/web-domain";
import { Building2 } from "lucide-react";
import { useCapOrganizationMoveOptions } from "./use-cap-organization-move-options";

export default function MoveCapToOrganizationMenuItem({
	videoId,
	onSelect,
}: {
	videoId: Video.VideoId;
	onSelect: () => void;
}) {
	const options = useCapOrganizationMoveOptions(videoId, { enabled: true });
	if (!options.data?.destinations.length) return null;

	return (
		<DropdownMenuItem
			onClick={onSelect}
			className="flex items-center gap-2 rounded-lg"
		>
			<Building2 className="size-3.5" />
			<p className="text-sm text-gray-12">Move to organization</p>
		</DropdownMenuItem>
	);
}
