"use client";

import type { Organisation } from "@cap/web-domain";
import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { updateActiveOrganization } from "@/app/(org)/dashboard/_components/Navbar/server";

export function OpenSeatRequests({
	organizationId,
	path,
}: {
	organizationId: Organisation.OrganisationId;
	path: string;
}) {
	const router = useRouter();
	const [failed, setFailed] = useState(false);

	useEffect(() => {
		let cancelled = false;
		updateActiveOrganization(organizationId)
			.then(() => {
				if (cancelled) return;
				router.replace(path);
				router.refresh();
			})
			.catch(() => {
				if (!cancelled) setFailed(true);
			});
		return () => {
			cancelled = true;
		};
	}, [organizationId, path, router]);

	return (
		<p className="p-8 text-sm text-gray-11">
			{failed
				? "That workspace couldn't be opened. Switch to it from the sidebar."
				: "Opening seat requests..."}
		</p>
	);
}
