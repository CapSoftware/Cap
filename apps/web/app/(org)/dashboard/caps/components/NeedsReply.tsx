"use client";

import type { ImageUpload } from "@cap/web-domain";
import clsx from "clsx";
import { Check, Reply } from "lucide-react";
import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import Link from "next/link";
import { useId, useState } from "react";
import { toast } from "sonner";
import { markAsRead } from "@/actions/notifications/mark-as-read";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";

export interface NeedsReplyItem {
	id: string;
	href: string;
	authorName: string;
	authorImage: ImageUpload.ImageUrl | null;
	videoTitle: string;
	content: string;
	ago: string;
}

export function NeedsReply({
	items,
	hasMore = false,
}: {
	items: NeedsReplyItem[];
	hasMore?: boolean;
}) {
	// Dismissals live apart from the server's list, so a fresh list after a
	// refresh or a workspace switch replaces the cards instead of being ignored.
	const [dismissed, setDismissed] = useState<ReadonlySet<string>>(
		() => new Set(),
	);
	const open = items.filter((item) => !dismissed.has(item.id));
	const reduceMotion = useReducedMotion() ?? false;
	const titleId = useId();

	const done = (id: string, button: HTMLButtonElement) => {
		if (button === document.activeElement) {
			const row = button.closest("li");
			for (const next of [
				row?.nextElementSibling,
				row?.previousElementSibling,
			]) {
				const link = next?.querySelector("a");
				link?.focus();
				if (link && document.activeElement === link) break;
			}
			if (button === document.activeElement)
				document
					.getElementById("dashboard-main")
					?.focus({ preventScroll: true });
		}
		setDismissed((current) => new Set(current).add(id));
		markAsRead(id).catch(() => {
			setDismissed((current) => {
				const next = new Set(current);
				next.delete(id);
				return next;
			});
			toast.error("Couldn't mark that as done. Please try again.");
		});
	};

	if (open.length === 0) return null;

	return (
		<section aria-labelledby={titleId} className="mb-8">
			<div className="flex gap-2 items-baseline mb-3">
				<h2 id={titleId} className="text-title-sm text-fg-1">
					Needs your reply
				</h2>
				<span className="tabular-nums text-ui text-fg-2">
					{open.length}
					{hasMore ? "+" : ""}
				</span>
			</div>
			{/* Phones get one swipeable row so the library still starts in the
			    first screen; wider screens lay the cards out in a grid. */}
			<ul className="flex overflow-x-auto gap-3 px-5 -mx-5 pb-1 snap-x snap-mandatory scroll-px-5 [scrollbar-width:none] sm:grid sm:grid-cols-2 sm:overflow-visible sm:px-0 sm:mx-0 sm:pb-0 lg:grid-cols-3">
				<AnimatePresence initial={false}>
					{open.map((item, index) => (
						<motion.li
							key={item.id}
							layout={!reduceMotion}
							exit={reduceMotion ? { opacity: 0 } : { opacity: 0, scale: 0.96 }}
							transition={{ type: "spring", stiffness: 420, damping: 34 }}
							className={clsx(
								"flex flex-col gap-2.5 p-3 rounded-xl border snap-start shrink-0 border-app-line bg-app-surface sm:w-auto",
								open.length > 1 ? "w-[85%]" : "w-full",
								// Two columns between sm and lg: a third card would sit alone.
								index === 2 && "sm:max-lg:hidden",
							)}
						>
							<div className="flex gap-2 items-center min-w-0">
								<SignedImageUrl
									image={item.authorImage}
									name={item.authorName}
									className="size-6 shrink-0"
									letterClass="text-micro"
								/>
								<p className="flex-1 min-w-0 truncate text-caption text-fg-2">
									<span className="font-medium text-ui text-fg-1">
										{item.authorName}
									</span>{" "}
									on {item.videoTitle}
								</p>
								<span className="shrink-0 text-caption text-fg-2">
									{item.ago}
								</span>
							</div>
							<p className="text-body text-fg-1 line-clamp-2 [overflow-wrap:anywhere]">
								{item.content}
							</p>
							<div className="flex gap-1.5 items-center mt-auto">
								<AppButton
									asChild
									size="sm"
									variant="secondary"
									className="max-sm:h-10"
								>
									<Link href={item.href} prefetch={false}>
										<Icon icon={Reply} size={14} />
										Reply
									</Link>
								</AppButton>
								<AppButton
									size="sm"
									variant="ghost"
									className="max-sm:h-10"
									onClick={(event) => done(item.id, event.currentTarget)}
									aria-label={`Mark ${item.authorName}'s comment as done`}
								>
									<Icon icon={Check} size={14} />
									Done
								</AppButton>
							</div>
						</motion.li>
					))}
				</AnimatePresence>
			</ul>
		</section>
	);
}
