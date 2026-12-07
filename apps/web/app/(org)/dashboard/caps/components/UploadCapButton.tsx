"use client";

import { Button } from "@cap/ui";
import { Upload } from "lucide-react";
import { usePathname, useRouter } from "next/navigation";
import { type ReactNode, useState } from "react";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { Icon } from "@/components/app-ui/icon";
import { UpgradeModal } from "@/components/UpgradeModal";
import {
	loomImportDestinationFromPathname,
	loomImportPageHref,
} from "@/lib/loom-import-destination";

export const UploadCapButton = ({
	size = "md",
	renderTrigger,
}: {
	size?: "sm" | "lg" | "md";
	grey?: boolean;
	renderTrigger?: (onClick: () => void) => ReactNode;
}) => {
	const { user } = useDashboardContext();
	const [upgradeModalOpen, setUpgradeModalOpen] = useState(false);
	const router = useRouter();
	const pathname = usePathname();

	const handleClick = () => {
		if (!user) return;

		if (!user.isPro) {
			setUpgradeModalOpen(true);
			return;
		}

		router.push(
			loomImportPageHref(loomImportDestinationFromPathname(pathname)),
		);
	};

	return (
		<>
			{renderTrigger ? (
				renderTrigger(handleClick)
			) : (
				<Button
					onClick={handleClick}
					variant="secondary"
					className="flex gap-2 items-center"
					size={size}
				>
					<Icon icon={Upload} size={14} className="text-fg-2" />
					Upload or import
				</Button>
			)}
			<UpgradeModal
				open={upgradeModalOpen}
				onOpenChange={setUpgradeModalOpen}
			/>
		</>
	);
};
