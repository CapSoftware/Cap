"use client";

import { useSearchParams } from "next/navigation";
import { useLayoutEffect } from "react";

export type PricingLink = { promo: string | null; gift: boolean };

// Its own component so only this waits for the query string, not the card.
export const PricingParams = ({
	onChange,
}: {
	onChange: (link: PricingLink) => void;
}) => {
	const params = useSearchParams();
	const promo = params.get("promo");
	const gift = params.get("gift") === "1";
	useLayoutEffect(() => onChange({ promo, gift }), [promo, gift, onChange]);
	return null;
};
