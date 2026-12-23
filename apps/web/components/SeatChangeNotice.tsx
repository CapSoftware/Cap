import type { ReactNode } from "react";

export function SeatChangeNotice({
	message,
	paymentUrl,
	afterPayment = "After paying, refresh this page.",
}: {
	message: string;
	paymentUrl?: string;
	afterPayment?: ReactNode;
}) {
	return (
		<span role="alert">
			{message}
			{paymentUrl && (
				<>
					{" "}
					{/* Outbound link tracking would send the private invoice URL to analytics. */}
					<button
						type="button"
						className="font-medium underline underline-offset-2"
						onClick={() =>
							window.open(paymentUrl, "_blank", "noopener,noreferrer")
						}
					>
						Complete payment on Stripe
						<span className="sr-only"> (opens in a new tab)</span>
					</button>{" "}
					{afterPayment}
				</>
			)}
		</span>
	);
}
