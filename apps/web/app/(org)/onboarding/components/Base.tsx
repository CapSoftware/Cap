"use client";

import { LogoBadge } from "@cap/ui";
import clsx from "clsx";
import { ArrowLeft } from "lucide-react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { Icon } from "@/components/app-ui/icon";
import { entryBackClass, entryCardClass } from "../../entry-ui";

export const Base = ({
	children,
	title,
	description,
	descriptionClassName,
	hideBackButton = true,
}: {
	children: React.ReactNode;
	title: string;
	description: string | React.ReactNode;
	descriptionClassName?: string;
	hideBackButton?: boolean;
}) => {
	const router = useRouter();
	return (
		<div className={entryCardClass}>
			{!hideBackButton && (
				<button
					type="button"
					onClick={() => router.back()}
					className={`hit ${entryBackClass}`}
				>
					<Icon icon={ArrowLeft} />
					Back
				</button>
			)}
			<Link href="/" className="flex mx-auto rounded-lg size-fit focus-ring">
				<LogoBadge className="size-10" />
			</Link>
			<div className="mt-6 text-center">
				<h1 className="font-medium text-title text-fg-1 text-balance">
					{title}
				</h1>
				{typeof description === "string" ? (
					<p
						className={clsx(
							"mx-auto mt-1 text-body text-fg-2 text-pretty",
							descriptionClassName,
						)}
					>
						{description}
					</p>
				) : (
					description
				)}
			</div>
			<div className="mt-7">{children}</div>
		</div>
	);
};
