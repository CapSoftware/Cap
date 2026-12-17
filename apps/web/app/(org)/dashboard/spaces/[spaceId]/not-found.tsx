import Link from "next/link";
import { SpacesIcon } from "@/app/(org)/dashboard/_components/spaces-icon";
import { appButtonVariants } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";

export default function SpaceNotFound() {
	return (
		<div className="flex flex-col gap-3 items-center mx-auto mt-24 max-w-sm text-center">
			<Icon icon={SpacesIcon} size={24} className="text-fg-3" />
			<h1 className="font-medium text-title-sm text-fg-1">
				This space isn't available
			</h1>
			<p className="text-body text-fg-2">
				It may have been deleted, or you're not a member yet. Ask a space admin
				to add you.
			</p>
			<Link
				href="/dashboard/spaces/browse"
				className={appButtonVariants({
					variant: "secondary",
					className: "mt-2 [@media(pointer:coarse)]:h-10",
				})}
			>
				Browse spaces
			</Link>
		</div>
	);
}
