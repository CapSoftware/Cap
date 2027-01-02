import { stripe } from "@cap/utils";
import type Stripe from "stripe";

// Set on each open invoice of a subscription the cancel flow ends early.
// Stripe stops retrying the failed renewal after the cancel but leaves the
// invoice open and payable, so the `customer.subscription.deleted` webhook
// voids it too, and a failure there is retried by Stripe's redelivery. The
// marker lives on the invoice, not the subscription, so the cancel flow never
// emits a `customer.subscription.updated` event for the plan it is ending.
const VOID_ON_CANCEL_METADATA = "cap_void_on_cancel";

export const endedByCancelRequest = (
	subscription: Pick<Stripe.Subscription, "cancellation_details">,
) => subscription.cancellation_details?.reason === "cancellation_requested";

const openInvoices = async (subscriptionId: string) =>
	(
		await stripe().invoices.list({
			subscription: subscriptionId,
			status: "open",
			limit: 100,
		})
	).data;

const markedForVoid = (invoice: Pick<Stripe.Invoice, "metadata">) =>
	invoice.metadata?.[VOID_ON_CANCEL_METADATA] === "true";

export async function markOpenInvoicesForVoid(subscriptionId: string) {
	for (const invoice of await openInvoices(subscriptionId)) {
		if (markedForVoid(invoice)) continue;
		await stripe().invoices.update(invoice.id, {
			metadata: { [VOID_ON_CANCEL_METADATA]: "true" },
		});
	}
}

// Returns how many marked invoices were still open.
export async function voidMarkedOpenInvoices(subscriptionId: string) {
	const marked = (await openInvoices(subscriptionId)).filter(markedForVoid);
	for (const invoice of marked) {
		try {
			await stripe().invoices.voidInvoice(invoice.id);
		} catch (error) {
			// Another caller may have voided it first.
			const current = await stripe().invoices.retrieve(invoice.id);
			if (current.status === "open") throw error;
		}
	}
	return marked.length;
}

// True when any invoice of the subscription, in any status, carries the
// marker, which means the cancel flow already ended this plan.
export async function hasMarkedInvoice(subscriptionId: string) {
	const { data } = await stripe().invoices.list({
		subscription: subscriptionId,
		limit: 100,
	});
	return data.some(markedForVoid);
}
