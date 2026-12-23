import { useEffect, useState } from "react";
import { isProGiftOffer, PRO_GIFT_OFFER } from "@/lib/checkout/pro-gift";

// Checked again while the page is open, so a tab left open past the deadline
// stops promising the discount.
export function useGiftOfferLive() {
	const [live, setLive] = useState(false);
	useEffect(() => {
		const check = () => setLive(isProGiftOffer(PRO_GIFT_OFFER.code));
		check();
		const timer = window.setInterval(check, 30_000);
		return () => window.clearInterval(timer);
	}, []);
	return live;
}
