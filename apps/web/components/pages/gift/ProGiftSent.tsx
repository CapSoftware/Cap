"use client";

import { classNames } from "@cap/utils/helpers";
import { Check, Copy } from "lucide-react";
import Link from "next/link";
import { trackEvent } from "@/app/utils/analytics";
import { BTN_SECONDARY, MONO } from "@/components/pages/HomeTwo/theme";
import {
	CopyButton,
	GiftShell,
	NOTE,
	Panel,
	useCopied,
} from "@/components/pages/redeem/GiftShell";
import type { SentProGifts } from "@/lib/checkout/pro-gift";
import { ProGiftCard } from "./ProGiftCard";

const heading = (sent: SentProGifts) => {
	if (sent.status === "refunded") {
		return {
			title: "This payment was returned",
			body: "The gift links from this order no longer work.",
		};
	}
	if (sent.status === "pending") {
		return {
			title: "Your payment is processing",
			body: sent.email
				? `Some payments take a little longer. We'll email the gift link to ${sent.email} as soon as it clears.`
				: "Some payments take a little longer. Refresh this page to check again.",
		};
	}
	const single = sent.gifts.length === 1;
	if (sent.gifts.every((gift) => gift.claimed)) {
		return single
			? {
					title: "Your gift has been claimed",
					body: "The person you sent it to is on Cap Pro.",
				}
			: {
					title: "Your gifts have been claimed",
					body: "Every link from this order has been used.",
				};
	}
	const length = sent.plan === "yearly" ? "a year" : "a month";
	return single
		? {
				title: "Your gift is ready to send",
				body: `Send the link below to the person it's for. They sign in and get ${length} of Cap Pro.`,
			}
		: {
				title: `${sent.gifts.length} gifts, ready to send`,
				body: `Each link is ${length} of Cap Pro. Send one link to each person.`,
			};
};

export const ProGiftSent = ({ sent }: { sent: SentProGifts }) => {
	const { copied, copy } = useCopied();
	const { title, body } = heading(sent);
	const gifts = sent.status === "ready" ? sent.gifts : [];
	const open = gifts.filter((gift) => !gift.claimed);

	return (
		<GiftShell
			title={title}
			body={body}
			card={
				<ProGiftCard
					wrapped={gifts.length === 0 || open.length > 0}
					count={Math.max(gifts.length, 1)}
					plan={sent.status === "ready" ? sent.plan : null}
					owner={open.length > 0 ? "You choose" : "Claimed"}
				/>
			}
		>
			<Panel>
				{gifts.length > 0 ? (
					<>
						<ul className="space-y-2.5">
							{gifts.map((gift) => (
								<li
									key={gift.position}
									className="flex items-center justify-between gap-3 rounded-[12px] bg-[#F4F7FA] py-2.5 pl-4 pr-2.5"
								>
									<span className="min-w-0">
										<span
											className={classNames(
												"block leading-none",
												gift.claimed
													? "py-2 text-[14.5px] text-[rgba(17,17,17,0.72)]"
													: "mb-1.5 text-[12.5px] text-[rgba(17,17,17,0.5)]",
											)}
										>
											{gifts.length > 1 ? `Gift ${gift.position}` : "Gift link"}
										</span>
										{gift.claimed ? null : (
											<span
												className={classNames(
													MONO,
													"block truncate text-[13.5px] leading-[1.35] text-[#111111]",
												)}
											>
												{gift.link.replace(/^https?:\/\//, "")}
											</span>
										)}
									</span>
									{gift.claimed ? (
										<span className="mr-1.5 inline-flex shrink-0 items-center gap-1.5 text-[13.5px] font-medium text-[#3F9974]">
											<Check className="size-3.5" strokeWidth={2.5} />
											Claimed
										</span>
									) : (
										<CopyButton
											label="Copy link"
											active={copied === `gift-${gift.position}`}
											onClick={() => {
												void copy(`gift-${gift.position}`, gift.link);
												trackEvent("pro_gift_link_copied");
											}}
										/>
									)}
								</li>
							))}
						</ul>
						{open.length > 1 ? (
							<button
								type="button"
								onClick={() =>
									void copy("all", open.map((gift) => gift.link).join("\n"))
								}
								className={classNames(
									BTN_SECONDARY,
									"mt-4 w-full cursor-pointer gap-2",
								)}
							>
								{copied === "all" ? (
									<Check className="size-4 text-[#3F9974]" strokeWidth={2.5} />
								) : (
									<Copy className="size-4" strokeWidth={2} />
								)}
								<span aria-live="polite">
									{copied === "all" ? "Copied" : "Copy all links"}
								</span>
							</button>
						) : null}
						{open.length > 0 ? (
							<p className={classNames(NOTE, "mt-5 break-words")}>
								{sent.status === "ready" && sent.email
									? `We're also emailing ${gifts.length === 1 ? "this link" : "these links"} to ${sent.email}. `
									: ""}
								A link works once, and anyone who has it can claim it, so send
								it only to the person it's for.
							</p>
						) : null}
					</>
				) : (
					<Link href="/pricing" className={classNames(BTN_SECONDARY, "w-full")}>
						Back to pricing
					</Link>
				)}
			</Panel>
		</GiftShell>
	);
};
