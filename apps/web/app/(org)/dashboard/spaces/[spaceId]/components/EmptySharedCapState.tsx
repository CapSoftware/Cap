import { Plus } from "lucide-react";
import { SpacesIcon } from "@/app/(org)/dashboard/_components/spaces-icon";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";

interface EmptySharedCapStateProps {
	organizationName: string;
	type?: "space" | "organization";
	spaceData?: {
		id: string;
		name: string;
		organizationId: string;
		createdById: string;
	};
	currentUserId?: string;
	canAddVideos?: boolean;
	onAddVideos?: () => void;
}

export const EmptySharedCapState: React.FC<EmptySharedCapStateProps> = ({
	organizationName,
	type = "organization",
	spaceData,
	currentUserId,
	canAddVideos,
	onAddVideos,
}) => {
	const isSpaceOwner =
		type === "space" &&
		Boolean(spaceData) &&
		spaceData?.createdById === currentUserId;
	const canAdd =
		Boolean(onAddVideos) && (isSpaceOwner || Boolean(canAddVideos));

	const name = type === "space" ? (spaceData?.name ?? "this space") : null;
	const title = name
		? `Nothing in ${name} yet`
		: `Nothing shared with ${organizationName || "your organization"} yet`;
	const body = canAdd
		? type === "space"
			? "Add videos you've recorded, or drag Caps onto this space in the sidebar."
			: "Add videos you've recorded so everyone in the organization can watch them."
		: `Videos shared to ${name ?? (organizationName || "this organization")} show up here.`;

	return (
		<div className="flex flex-col gap-2 items-center px-6 py-16 text-center rounded-xl border border-dashed border-app-line">
			<Icon icon={SpacesIcon} size={24} className="mb-2 text-fg-3" />
			<p className="font-medium text-title-sm text-fg-1 [overflow-wrap:anywhere]">
				{title}
			</p>
			<p className="max-w-sm text-body text-fg-2 text-pretty">{body}</p>
			{canAdd && (
				<AppButton variant="secondary" className="mt-3" onClick={onAddVideos}>
					<Icon icon={Plus} size={14} />
					Add videos
				</AppButton>
			)}
		</div>
	);
};
