import { LogoBadge } from "@cap/ui";
import { MODE_THEME } from "@/components/pages/HomeTwo/theme";
import { GiftCard } from "@/components/pages/redeem/GiftCard";
import type { CheckoutPlan } from "@/lib/checkout/plans";
import { PRO_GIFT_LENGTH } from "@/lib/checkout/pro-gift";

export const ProGiftCard = ({
	wrapped,
	count = 1,
	plan,
	owner,
}: {
	wrapped: boolean;
	count?: number;
	plan: CheckoutPlan | null;
	owner: string;
}) => (
	<GiftCard wrapped={wrapped} count={count} theme={MODE_THEME.instant}>
		<div className="flex items-center justify-between gap-3">
			<span className="flex items-center gap-2.5">
				<LogoBadge className="size-7 shrink-0" />
				<span className="text-[15px] font-medium leading-none tracking-[-0.01em] text-[#111111]">
					Cap Pro
				</span>
			</span>
			<span className="rounded-full bg-white/70 px-2.5 py-[6px] text-[12px] font-medium leading-none tracking-[-0.01em] text-[#2A5C9A] shadow-[0_0_0_1px_rgba(61,119,194,0.18)]">
				Gift
			</span>
		</div>

		<p className="text-[26px] font-medium leading-none tracking-[-0.02em] text-[#111111] min-[380px]:text-[30px]">
			{plan ? PRO_GIFT_LENGTH[plan] : "Cap Pro"}
		</p>

		<div className="flex items-end justify-between gap-3">
			<span className="min-w-0">
				<span className="block text-[12.5px] leading-none text-[rgba(17,17,17,0.5)]">
					For
				</span>
				<span className="mt-1.5 block truncate text-[14.5px] leading-tight text-[#111111]">
					{owner}
				</span>
			</span>
			<span className="shrink-0 text-[12.5px] leading-none text-[rgba(17,17,17,0.5)]">
				Cap.so
			</span>
		</div>
	</GiftCard>
);
