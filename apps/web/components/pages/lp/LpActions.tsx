"use client";

import { classNames } from "@cap/utils/helpers";
import { ArrowRight, Download } from "lucide-react";
import Link from "next/link";
import { trackEvent } from "@/app/utils/analytics";
import { DownloadCtaLink } from "@/components/download/DownloadCtaLink";
import { BTN_PRIMARY, BTN_SECONDARY } from "@/components/pages/HomeTwo/theme";
import { SIGNUP_PATH } from "./content";

export const StartFreeLink = ({
	sourcePage,
	location,
	className,
}: {
	sourcePage: string;
	location: string;
	className?: string;
}) => (
	<Link
		href={SIGNUP_PATH}
		onClick={() =>
			trackEvent("signup_cta_clicked", {
				source_page: sourcePage,
				cta_location: location,
				target_url: SIGNUP_PATH,
			})
		}
		className={classNames(BTN_PRIMARY, "gap-2", className)}
	>
		Start free
		<ArrowRight className="size-4" />
	</Link>
);

export const DownloadAppLink = ({
	sourcePage,
	location,
	className,
}: {
	sourcePage: string;
	location: string;
	className?: string;
}) => (
	<DownloadCtaLink
		sourcePage={sourcePage}
		ctaLocation={location}
		className={classNames(BTN_SECONDARY, "gap-2", className)}
	>
		<Download className="size-4 text-[rgba(17,17,17,0.55)]" />
		Download Cap
	</DownloadCtaLink>
);
