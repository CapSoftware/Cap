"use client";

import { ChevronRight, Upload } from "lucide-react";
import Link from "next/link";
import type { ReactNode } from "react";
import { Icon } from "@/components/app-ui/icon";
import {
	type LoomImportDestination,
	loomImportPageHref,
} from "@/lib/loom-import-destination";
import {
	canManageOrganizationSettings,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import { useDashboardContext } from "../Contexts";

const LoomMark = () => (
	<svg
		xmlns="http://www.w3.org/2000/svg"
		width="16"
		height="16"
		viewBox="0 0 16 16"
		fill="none"
		aria-hidden="true"
	>
		<path
			fill="#625DF5"
			d="M15 7.222h-4.094l3.546-2.047-.779-1.35-3.545 2.048 2.046-3.546-1.349-.779L8.78 5.093V1H7.22v4.094L5.174 1.548l-1.348.779 2.046 3.545-3.545-2.046-.779 1.348 3.546 2.047H1v1.557h4.093l-3.545 2.047.779 1.35 3.545-2.047-2.047 3.545 1.35.779 2.046-3.546V15h1.557v-4.094l2.047 3.546 1.349-.779-2.047-3.546 3.545 2.047.779-1.349-3.545-2.046h4.093L15 7.222zm-7 2.896a2.126 2.126 0 110-4.252 2.126 2.126 0 010 4.252z"
		/>
	</svg>
);

// Same query as the Loom link, so a folder chosen before arriving here
// carries through to the upload.
function uploadFileHref(destination: LoomImportDestination) {
	const href = loomImportPageHref(destination);
	const query = href.indexOf("?");
	return `/dashboard/import/file${query === -1 ? "" : href.slice(query)}`;
}

const ImportRow = ({
	href,
	icon,
	title,
	description,
}: {
	href: string;
	icon: ReactNode;
	title: string;
	description: string;
}) => (
	<li>
		<Link
			href={href}
			className="group flex gap-3 items-center px-4 py-2 min-h-[56px] transition-colors duration-150 ease-snap hover:bg-app-hover focus-ring"
		>
			<span className="flex shrink-0 justify-center items-center size-4">
				{icon}
			</span>
			<span className="flex flex-col flex-1 gap-0.5 min-w-0">
				<span className="font-medium text-ui text-fg-1">{title}</span>
				<span className="text-caption text-fg-2">{description}</span>
			</span>
			<Icon
				icon={ChevronRight}
				size={16}
				className="shrink-0 transition-colors duration-150 text-fg-3 group-hover:text-fg-2"
			/>
		</Link>
	</li>
);

export const ImportPage = ({
	initialDestination = {},
}: {
	initialDestination?: LoomImportDestination;
}) => {
	const { user, activeOrganization } = useDashboardContext();
	const canImportCsv = canManageOrganizationSettings(
		getEffectiveOrganizationRole({
			userId: user.id,
			ownerId: activeOrganization?.organization.ownerId,
			memberRole: activeOrganization?.members.find(
				(member) => member.userId === user.id,
			)?.role,
		}),
	);
	return (
		<div className="flex flex-col mx-auto w-full max-w-4xl h-full">
			<p className="mb-6 text-ui text-fg-2">
				{user.isPro
					? "Upload from your device or bring your videos over from Loom."
					: "File uploads and Loom imports require Cap Pro."}
			</p>

			<ul className="w-full rounded-xl border divide-y border-app-line divide-app-line bg-app-surface [&>li:first-child>a]:rounded-t-xl [&>li:last-child>a]:rounded-b-xl">
				<ImportRow
					href={uploadFileHref(initialDestination)}
					icon={<Icon icon={Upload} size={16} className="text-fg-3" />}
					title="Upload a file"
					description={
						initialDestination.spaceId
							? "Save a video or image to My Caps, then share it with this space."
							: "A video or image from your device"
					}
				/>
				<ImportRow
					href={loomImportPageHref(initialDestination, "loom")}
					icon={<LoomMark />}
					title="Loom"
					description={
						canImportCsv
							? "One share link, or many from a CSV"
							: "One share link"
					}
				/>
			</ul>
		</div>
	);
};
