import { stripe } from "@cap/utils";
import type Stripe from "stripe";

// Set on a subscription the cancel flow ends early. Stripe stops retrying the
// failed renewal after the cancel but leaves the invoice open and payable, so
// the `customer.subscription.deleted` webhook voids it too, and a failure there
// is retried by Stripe's redelivery.
export const VOID_OPEN_INVOICES_METADATA = "cap_void_open_invoices";

export const voidsOpenInvoicesOnEnd = (
	subscription: Pick<Stripe.Subscription, "metadata" | "cancellation_details">,
) =>
	subscription.metadata?.[VOID_OPEN_INVOICES_METADATA] === "true" &&
	subscription.cancellation_details?.reason === "cancellation_requested";

export async function voidOpenInvoices(subscriptionId: string) {
	const open = await stripe().invoices.list({
		subscription: subscriptionId,
		status: "open",
		limit: 100,
	});
	for (const invoice of open.data) {
		try {
			await stripe().invoices.voidInvoice(invoice.id);
		} catch (error) {
			// Another caller may have voided it first.
			const current = await stripe().invoices.retrieve(invoice.id);
			if (current.status === "open") throw error;
		}
	}
}
