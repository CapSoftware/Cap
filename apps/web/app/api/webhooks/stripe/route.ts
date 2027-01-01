import { db } from "@cap/database";
import { sendEmail } from "@cap/database/emails/config";
import { PaymentFailed } from "@cap/database/emails/payment-failed";
import { nanoId } from "@cap/database/helpers";
import { enqueueLoopsSync } from "@cap/database/loops/queue";
import {
	developerCreditTransactions,
	signedBaas,
	users,
} from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import {
	capPauseStartsAt,
	isProSubscription,
	isSsoSubscription,
	isStandaloneScimSubscription,
	proEntitlementStatus,
	stripe,
} from "@cap/utils";
import { Organisation, User } from "@cap/web-domain";
import { and, eq, inArray, isNull, ne, or, sql } from "drizzle-orm";
import { NextResponse } from "next/server";
import type Stripe from "stripe";
import {
	attachPaidBaaCheckout,
	ensureBaaHasPro,
	hasBaaProWaiver,
	hasPaidBaaInvoice,
	isSignedBaaPrice,
	isSignedBaaSubscription,
} from "@/lib/baa/billing";
import {
	endedByCancelRequest,
	voidMarkedOpenInvoices,
} from "@/lib/billing/void-open-invoices";
import {
	CAP_FRIDAY_METADATA,
	grantCapFridayCredit,
	reverseCapFridayCredit,
} from "@/lib/checkout/cap-friday";
import {
	syncCustomerUsEin,
	US_EIN_METADATA_KEY,
} from "@/lib/checkout/customer-us-ein";
import { parseCheckoutSource } from "@/lib/checkout/plans";
import { isProGift } from "@/lib/checkout/pro-gift";
import {
	emailProGiftLinks,
	recordProGiftClaim,
	revokeProGift,
} from "@/lib/checkout/pro-gift-server";
import { addCreditsToAccount } from "@/lib/developer-credits";
import {
	saveCardFromCheckout,
	settleAutoTopUpPaymentIntent,
} from "@/lib/infra-auto-top-up";
import { isFreeCreditCheckout } from "@/lib/infra-credit-code";
import {
	awaitsCreditGrant,
	reverseDisputedPayment,
	reverseRefundedCharge,
} from "@/lib/infra-credit-reversal";
import { recordPauseFromStripe } from "@/lib/paused-plan";
import { trackServerEvent } from "@/lib/server-analytics";
import {
	attachSsoCheckout,
	getSsoBillingForSubscription,
	syncSsoSubscription,
} from "@/lib/sso/billing";

const relevantEvents = new Set([
	"checkout.session.completed",
	"checkout.session.async_payment_succeeded",
	"checkout.session.expired",
	"customer.subscription.created",
	"customer.subscription.updated",
	"customer.subscription.deleted",
	"invoice.paid",
	"invoice.payment_failed",
	"payment_intent.succeeded",
	"payment_intent.payment_failed",
	"charge.refunded",
	"charge.dispute.created",
	"charge.refund.updated",
	"refund.failed",
]);

async function grantDeveloperCredits(
	session: Stripe.Checkout.Session,
): Promise<Response> {
	const { accountId, amountCents } = session.metadata ?? {};
	const paymentIntentId =
		typeof session.payment_intent === "string" ? session.payment_intent : null;
	const free = isFreeCreditCheckout(session, Number(amountCents));
	const reference = paymentIntentId
		? ({ id: paymentIntentId, type: "stripe_payment_intent" } as const)
		: free
			? ({ id: session.id, type: "stripe_checkout_session" } as const)
			: null;

	if (!accountId || !amountCents || !reference) {
		console.error("Missing required metadata for developer credits:", {
			accountId,
			amountCents,
			paymentIntentId,
		});
		return new Response("Missing metadata", { status: 400 });
	}

	if (session.payment_status !== "paid" && !free) {
		console.log(
			`Developer credits checkout not paid yet (payment_status=${session.payment_status}); skipping credit grant`,
			{ accountId, referenceId: reference.id },
		);
		return NextResponse.json({ received: true });
	}

	console.log("Processing developer credits purchase:", {
		accountId,
		amountCents,
		referenceId: reference.id,
	});

	const [existingTxn] = await db()
		.select({ id: developerCreditTransactions.id })
		.from(developerCreditTransactions)
		.where(
			and(
				eq(developerCreditTransactions.accountId, accountId),
				eq(developerCreditTransactions.referenceId, reference.id),
				eq(developerCreditTransactions.referenceType, reference.type),
			),
		)
		.limit(1);

	if (existingTxn) {
		console.log(
			"Duplicate webhook delivery — transaction already exists:",
			existingTxn.id,
		);
		return NextResponse.json({ received: true });
	}

	await addCreditsToAccount({
		accountId,
		amountCents: Number(amountCents),
		referenceId: reference.id,
		referenceType: reference.type,
		metadata: {
			amountCents: Number(amountCents),
			stripeSessionId: session.id,
			...(typeof session.amount_total === "number" &&
			session.amount_total !== Number(amountCents)
				? { paidCents: session.amount_total }
				: {}),
		},
	});

	console.log("Developer credits added successfully");
	return NextResponse.json({ received: true });
}

// Stripe never moves a subscription out of these statuses.
const ENDED_SUBSCRIPTION_STATUSES = new Set(["canceled", "incomplete_expired"]);

const ENTITLED_SUBSCRIPTION_STATUSES = new Set([
	"active",
	"trialing",
	"past_due",
]);

// The Signed BAA add-on lives on its own subscription.
// It must never be treated as the Pro subscription: it would otherwise
// overwrite users.stripeSubscriptionId/Status and inflate the seat quota.
function hasEntitledProSubscription(subscriptions: Stripe.Subscription[]) {
	return entitledProSubscriptions(subscriptions).length > 0;
}

function entitledProSubscriptions(subscriptions: Stripe.Subscription[]) {
	return subscriptions.filter(
		(sub) =>
			isProSubscription(sub) && ENTITLED_SUBSCRIPTION_STATUSES.has(sub.status),
	);
}

function seatCount(subscriptions: Stripe.Subscription[]) {
	return subscriptions.reduce(
		(total, sub) =>
			total +
			sub.items.data.reduce(
				(subTotal, item) => subTotal + (item.quantity || 1),
				0,
			),
		0,
	);
}

const isMissingStripeResource = (error: unknown) =>
	typeof error === "object" &&
	error !== null &&
	"code" in error &&
	error.code === "resource_missing";

async function tracksOtherLiveProSubscription(
	user: Pick<typeof users.$inferSelect, "stripeSubscriptionId">,
	subscriptionId: string,
) {
	const currentSubscriptionId = user.stripeSubscriptionId;
	if (!currentSubscriptionId || currentSubscriptionId === subscriptionId) {
		return false;
	}
	const current = await stripe()
		.subscriptions.retrieve(currentSubscriptionId)
		.catch((error: unknown) => {
			if (isMissingStripeResource(error)) return null;
			throw error;
		});
	return Boolean(
		current &&
			isProSubscription(current) &&
			ENTITLED_SUBSCRIPTION_STATUSES.has(current.status),
	);
}

function skipUnlinkedProSubscription(
	eventType: string,
	user: Pick<typeof users.$inferSelect, "id" | "stripeSubscriptionId">,
	subscriptionId: string,
) {
	console.error(
		"Cap Pro subscription needs reconciliation: the account already has a different live subscription",
		{
			eventType,
			userId: user.id,
			currentSubscriptionId: user.stripeSubscriptionId,
			subscriptionId,
		},
	);
	return NextResponse.json({ received: true });
}

async function cancelEntitledBaaSubscriptions(
	subscriptions: Stripe.Subscription[],
	customerId: string,
) {
	const waivedSubscriptionIds = subscriptions
		.filter(
			(subscription) =>
				isSignedBaaSubscription(subscription) &&
				subscription.metadata?.proRequirement === "waived",
		)
		.map((subscription) => subscription.id);
	const linked = await db()
		.select({
			id: signedBaas.id,
			organizationId: signedBaas.organizationId,
			userId: signedBaas.userId,
			subscriptionId: signedBaas.stripeSubscriptionId,
		})
		.from(signedBaas)
		.innerJoin(users, eq(signedBaas.userId, users.id))
		.where(
			and(
				or(
					eq(users.stripeCustomerId, customerId),
					...(waivedSubscriptionIds.length
						? [inArray(signedBaas.stripeSubscriptionId, waivedSubscriptionIds)]
						: []),
				),
				ne(signedBaas.status, "canceled"),
			),
		)
		.limit(100);
	const allSubscriptions = [...subscriptions];
	for (const record of linked) {
		if (
			record.subscriptionId &&
			!allSubscriptions.some((sub) => sub.id === record.subscriptionId)
		) {
			const subscription = await stripe().subscriptions.retrieve(
				record.subscriptionId,
			);
			if (!isSignedBaaSubscription(subscription)) {
				throw new Error("Refusing to cancel a non-BAA subscription.");
			}
			allSubscriptions.push(subscription);
		}
	}
	// BAA terms end with the services agreement, so the add-on must stop
	// billing when no entitled Pro subscription remains.
	for (const sub of allSubscriptions) {
		if (!isSignedBaaSubscription(sub)) continue;
		const record = linked.find((item) => item.subscriptionId === sub.id);
		if (record && hasBaaProWaiver(sub, record)) continue;
		if (ENTITLED_SUBSCRIPTION_STATUSES.has(sub.status)) {
			await stripe().subscriptions.cancel(sub.id);
		}
		await db()
			.update(signedBaas)
			.set({ status: "canceled" })
			.where(eq(signedBaas.stripeSubscriptionId, sub.id));
		console.log("Signed BAA subscription canceled alongside Pro", {
			subscriptionId: sub.id,
		});
	}
}

async function syncSignedBaaStatus(
	eventSubscription: Stripe.Subscription,
): Promise<Response> {
	const subscription = await stripe().subscriptions.retrieve(
		eventSubscription.id,
		{ expand: ["latest_invoice"] },
	);
	const entitled = ENTITLED_SUBSCRIPTION_STATUSES.has(subscription.status);
	const unsignedStatus = hasPaidBaaInvoice(subscription) ? "paid" : "pending";
	const organizationId = subscription.metadata?.organizationId
		? Organisation.OrganisationId.make(subscription.metadata.organizationId)
		: undefined;
	if (entitled) {
		await db()
			.update(signedBaas)
			.set({
				stripeSubscriptionId: subscription.id,
				updatedAt: sql`CASE WHEN ${signedBaas.status} = 'processing' THEN ${signedBaas.updatedAt} ELSE CURRENT_TIMESTAMP END`,
			})
			.where(
				and(
					ne(signedBaas.status, "canceled"),
					organizationId
						? or(
								eq(signedBaas.stripeSubscriptionId, subscription.id),
								and(
									eq(signedBaas.organizationId, organizationId),
									isNull(signedBaas.stripeSubscriptionId),
								),
							)
						: eq(signedBaas.stripeSubscriptionId, subscription.id),
				),
			);
		const records = await db()
			.select()
			.from(signedBaas)
			.where(eq(signedBaas.stripeSubscriptionId, subscription.id))
			.limit(2);
		if (records.length === 0) {
			return NextResponse.json({ received: true });
		}
		const [record] = records;
		if (records.length !== 1 || !record) {
			throw new Error("The BAA subscription is linked to multiple records.");
		}
		if (
			subscription.metadata?.userId &&
			subscription.metadata.userId !== record.userId
		) {
			throw new Error("The BAA subscription belongs to a different account.");
		}
		const [owner] = await db()
			.select({
				stripeCustomerId: users.stripeCustomerId,
				stripeSubscriptionId: users.stripeSubscriptionId,
			})
			.from(users)
			.where(eq(users.id, record.userId))
			.limit(1);
		if (!owner) {
			throw new Error("The BAA owner could not be found.");
		}
		if (!(await ensureBaaHasPro(owner, subscription, record))) {
			return NextResponse.json({ received: true });
		}
	}
	await db()
		.update(signedBaas)
		.set({
			status: entitled
				? sql`CASE
					WHEN ${signedBaas.status} = 'processing' THEN 'processing'
					WHEN ${signedBaas.signedAt} IS NOT NULL THEN 'active'
					WHEN ${signedBaas.status} = 'paid' THEN 'paid'
					ELSE ${unsignedStatus}
				END`
				: "canceled",
			stripeSubscriptionId: subscription.id,
			updatedAt: sql`CASE WHEN ${signedBaas.status} = 'processing' AND ${entitled} THEN ${signedBaas.updatedAt} ELSE CURRENT_TIMESTAMP END`,
		})
		.where(
			and(
				...(entitled ? [ne(signedBaas.status, "canceled")] : []),
				eq(signedBaas.stripeSubscriptionId, subscription.id),
			),
		);
	console.log("Signed BAA subscription synced", {
		subscriptionId: subscription.id,
		status: subscription.status,
	});
	return NextResponse.json({ received: true });
}

async function createGuestUser(
	email: string,
): Promise<typeof users.$inferSelect> {
	const userId = User.UserId.make(nanoId());

	await db()
		.insert(users)
		.values({
			id: userId,
			email: email,
			emailVerified: null,
			name: null,
			image: null,
			activeOrganizationId: Organisation.OrganisationId.make(""),
		});

	const result = await db()
		.select()
		.from(users)
		.where(eq(users.id, userId))
		.limit(1);

	const newUser = result[0];
	if (!newUser) {
		throw new Error("Failed to create user");
	}

	return newUser;
}

async function findInvoiceUser(customerId: string) {
	const customer = await stripe().customers.retrieve(customerId);

	let foundUserId: User.UserId | undefined;
	let customerEmail: string | null | undefined;
	if ("metadata" in customer) {
		foundUserId = customer.metadata.userId
			? User.UserId.make(customer.metadata.userId)
			: undefined;
	}
	if ("email" in customer) {
		customerEmail = customer.email;
	}

	return findUserWithRetry(customerEmail as string, foundUserId, 3, "throw");
}

async function findUserWithRetry(
	email: string,
	userId?: User.UserId,
	maxRetries = 3,
	onLookupError: "ignore" | "throw" = "ignore",
): Promise<typeof users.$inferSelect | null> {
	for (let i = 0; i < maxRetries; i++) {
		console.log(`[Attempt ${i + 1}/${maxRetries}] Looking for user:`, {
			email,
			userId,
		});

		try {
			if (userId) {
				console.log(`Attempting to find user by ID: ${userId}`);
				const userById = await db()
					.select()
					.from(users)
					.where(eq(users.id, userId))
					.limit(1)
					.then((rows) => rows[0] ?? null);

				if (userById) {
					console.log(`Found user by ID: ${userId}`);
					return userById;
				}
				console.log(`No user found by ID: ${userId}`);
			}

			if (email) {
				console.log(`Attempting to find user by email: ${email}`);
				const userByEmail = await db()
					.select()
					.from(users)
					.where(eq(users.email, email))
					.limit(1)
					.then((rows) => rows[0] ?? null);

				if (userByEmail) {
					console.log(`Found user by email: ${email}`);
					return userByEmail;
				}
				console.log(`No user found by email: ${email}`);
			}

			if (i < maxRetries - 1) {
				const delay = 2 ** i * 1000;
				console.log(
					`No user found on attempt ${
						i + 1
					}. Waiting ${delay}ms before retry...`,
				);
				await new Promise((resolve) => setTimeout(resolve, delay));
			}
		} catch (error) {
			console.error(`Error during attempt ${i + 1}:`, error);
			if (i < maxRetries - 1) {
				const delay = 2 ** i * 1000;
				await new Promise((resolve) => setTimeout(resolve, delay));
			} else if (onLookupError === "throw") {
				throw error;
			}
		}
	}

	console.log("All attempts exhausted. No user found.");
	return null;
}

export const POST = async (req: Request) => {
	console.log("Webhook received");
	const buf = await req.text();
	const sig = req.headers.get("Stripe-Signature") as string;
	const webhookSecret = serverEnv().STRIPE_WEBHOOK_SECRET;
	let event: Stripe.Event;

	try {
		if (!sig || !webhookSecret) {
			console.log("❌ Missing webhook secret or signature");
			return new Response("Missing webhook secret or signature", {
				status: 400,
			});
		}
		event = stripe().webhooks.constructEvent(buf, sig, webhookSecret);
		console.log(`✅ Event received: ${event.type}`);
	} catch (err: unknown) {
		const message = err instanceof Error ? err.message : String(err);
		console.log(`❌ Error message: ${message}`);
		return new Response(`Webhook Error: ${message}`, { status: 400 });
	}

	if (relevantEvents.has(event.type)) {
		try {
			if (event.type === "checkout.session.expired") {
				const session = event.data.object as Stripe.Checkout.Session;
				const { recoverExpiredCheckout } = await import(
					"@/lib/checkout/recovery"
				);
				const outcome = await recoverExpiredCheckout(session);
				console.log("Checkout recovery:", {
					sessionId: session.id,
					sent: outcome.sent,
					reason: outcome.sent ? undefined : outcome.reason,
				});
				return NextResponse.json({ received: true });
			}
			if (
				event.type === "payment_intent.succeeded" ||
				event.type === "payment_intent.payment_failed"
			) {
				await settleAutoTopUpPaymentIntent(
					event.data.object as Stripe.PaymentIntent,
					event.type === "payment_intent.succeeded" ? "succeeded" : "failed",
				);
				return NextResponse.json({ received: true });
			}
			if (
				event.type === "charge.refund.updated" ||
				(event.type as string) === "refund.failed"
			) {
				const refund = event.data.object as Stripe.Refund;
				if (
					refund.status === "failed" &&
					(await reverseCapFridayCredit(refund)) === "awaiting_grant"
				) {
					return new Response("Cap Friday credit not granted yet, retry", {
						status: 503,
					});
				}
				return NextResponse.json({ received: true });
			}
			if (
				event.type === "charge.refunded" ||
				event.type === "charge.dispute.created"
			) {
				const capFriday = await reverseCapFridayCredit(
					event.data.object as Stripe.Charge | Stripe.Dispute,
				);
				if (capFriday === "awaiting_grant") {
					return new Response("Cap Friday credit not granted yet, retry", {
						status: 503,
					});
				}
				if (capFriday === "reversed") {
					return NextResponse.json({ received: true });
				}
				const reversed =
					event.type === "charge.refunded"
						? await reverseRefundedCharge(event.data.object as Stripe.Charge)
						: await reverseDisputedPayment(event.data.object as Stripe.Dispute);
				if (awaitsCreditGrant(reversed)) {
					return new Response("Credit grant not recorded yet, retry", {
						status: 503,
					});
				}
				if ([reversed].flat().some((result) => result.state === "ignored")) {
					await revokeProGift(
						event.data.object as Stripe.Charge | Stripe.Dispute,
					);
				}
				return NextResponse.json({ received: true });
			}
			if (
				event.type === "customer.subscription.created" ||
				event.type === "customer.subscription.updated" ||
				event.type === "customer.subscription.deleted"
			) {
				const subscription = event.data.object as Stripe.Subscription;
				if (
					isSsoSubscription(subscription) ||
					(await getSsoBillingForSubscription(subscription.id))
				) {
					await syncSsoSubscription(subscription.id);
					return NextResponse.json({ received: true });
				}
				if (isStandaloneScimSubscription(subscription)) {
					return NextResponse.json({ received: true });
				}
			}
			if (
				event.type === "invoice.paid" ||
				event.type === "invoice.payment_failed"
			) {
				const invoice = event.data.object as Stripe.Invoice;
				if (invoice.metadata?.[CAP_FRIDAY_METADATA] === "prepay") {
					if (event.type === "invoice.paid") {
						await grantCapFridayCredit(invoice);
					}
					return NextResponse.json({ received: true });
				}
				const subscriptionId =
					typeof invoice.subscription === "string"
						? invoice.subscription
						: invoice.subscription?.id;
				const invoiceIdentity = {
					metadata: invoice.subscription_details?.metadata,
					items: { data: invoice.lines?.data ?? [] },
				};
				if (isStandaloneScimSubscription(invoiceIdentity)) {
					return NextResponse.json({ received: true });
				}
				const ssoInvoice = isSsoSubscription(invoiceIdentity);
				if (
					ssoInvoice ||
					(event.type === "invoice.payment_failed" &&
						subscriptionId &&
						(await getSsoBillingForSubscription(subscriptionId)))
				) {
					if (!subscriptionId) {
						throw new Error("SAML SSO invoice is missing its subscription.");
					}
					await syncSsoSubscription(subscriptionId);
					return NextResponse.json({ received: true });
				}
				if (event.type === "invoice.paid") {
					if (serverEnv().CAP_PAYMENT_RECOVERY) {
						const { markInvoiceRecovered } = await import(
							"@/lib/billing/payment-recovery"
						);
						await markInvoiceRecovered(invoice.id, new Date());
					}
					if (subscriptionId) await syncSsoSubscription(subscriptionId);
					return NextResponse.json({ received: true });
				}
			}
			let checkoutSubscription: Stripe.Subscription | undefined;
			if (
				event.type === "checkout.session.completed" ||
				event.type === "checkout.session.async_payment_succeeded"
			) {
				const session = event.data.object as Stripe.Checkout.Session;
				if (session.metadata?.type === "saml_sso") {
					await attachSsoCheckout(session.id);
					return NextResponse.json({ received: true });
				}
				if (session.metadata?.type === "developer_card") {
					await saveCardFromCheckout(session);
					return NextResponse.json({ received: true });
				}
				if (isProGift(session)) {
					await emailProGiftLinks(session);
					return NextResponse.json({ received: true });
				}
				const subscriptionId =
					typeof session.subscription === "string"
						? session.subscription
						: session.subscription?.id;
				if (subscriptionId) {
					checkoutSubscription =
						await stripe().subscriptions.retrieve(subscriptionId);
					if (
						isSsoSubscription(checkoutSubscription) ||
						(await getSsoBillingForSubscription(subscriptionId))
					) {
						await attachSsoCheckout(session.id);
						return NextResponse.json({ received: true });
					}
					if (isSignedBaaSubscription(checkoutSubscription)) {
						const record = await attachPaidBaaCheckout(
							session,
							checkoutSubscription,
						);
						if (!record && session.payment_status === "paid") {
							console.error("Paid BAA checkout needs reconciliation", {
								sessionId: session.id,
								subscriptionId,
							});
						}
						return NextResponse.json({ received: true });
					}
					if (isStandaloneScimSubscription(checkoutSubscription)) {
						return NextResponse.json({ received: true });
					}
				}
			}
			if (event.type === "checkout.session.completed") {
				console.log("Processing checkout.session.completed event");
				const session = event.data.object as Stripe.Checkout.Session;
				console.log("Session data:", {
					id: session.id,
					customerId: session.customer,
					subscriptionId: session.subscription,
				});

				if (session.metadata?.type === "developer_credits") {
					return await grantDeveloperCredits(session);
				}

				// A one-off purchase has no plan to put on the account.
				if (!session.subscription) {
					return NextResponse.json({ received: true });
				}

				const customer = await stripe().customers.retrieve(
					session.customer as string,
				);
				console.log("Retrieved customer:", {
					id: customer.id,
					email: "email" in customer ? customer.email : undefined,
					metadata: "metadata" in customer ? customer.metadata : undefined,
				});

				let foundUserId: User.UserId | undefined;
				let customerEmail: string | null | undefined;

				if ("metadata" in customer) {
					foundUserId = customer.metadata.userId
						? User.UserId.make(customer.metadata.userId)
						: undefined;
				}
				if ("email" in customer) {
					customerEmail = customer.email;
				}

				// Signed-in checkouts record the buyer on the session itself, which
				// still finds them when the Stripe customer has no userId metadata
				// and its email no longer matches their account.
				const sessionUserId = session.metadata?.dubCustomerId
					? User.UserId.make(session.metadata.dubCustomerId)
					: undefined;

				console.log("Starting user lookup with:", {
					foundUserId,
					sessionUserId,
					customerEmail,
				});

				// A failed lookup is not a missing buyer. Throwing answers 400, so
				// Stripe sends the paid checkout again instead of dropping it.
				let dbUser = await findUserWithRetry(
					customerEmail as string,
					foundUserId ?? sessionUserId,
					3,
					"throw",
				);

				if (!dbUser && sessionUserId && sessionUserId !== foundUserId) {
					dbUser = await findUserWithRetry("", sessionUserId, 1, "throw");
				}

				if (!dbUser && session.metadata?.guestCheckout === "true") {
					const guestEmail = customerEmail || session.customer_details?.email;

					if (!guestEmail) {
						console.error("No email found for guest checkout");
						return new Response("No email found for guest checkout", {
							status: 400,
						});
					}

					console.log(
						"Guest checkout detected, creating new user with email:",
						guestEmail,
					);
					try {
						dbUser = await createGuestUser(guestEmail);
					} catch (error) {
						console.error("Failed to create guest user:", error);
						return new Response("Failed to create user", { status: 500 });
					}
				}

				if (!dbUser) {
					console.log(
						"No user found after all lookup attempts. Acknowledging so Stripe does not retry.",
						{ customerId: customer.id },
					);
					return new Response("User not found", { status: 202 });
				}

				console.log("Successfully found user:", {
					userId: dbUser.id,
					email: dbUser.email,
					name: dbUser.name,
				});

				const subscription =
					checkoutSubscription ??
					(await stripe().subscriptions.retrieve(
						session.subscription as string,
					));
				console.log("Retrieved subscription:", {
					id: subscription.id,
					status: subscription.status,
				});

				if (await tracksOtherLiveProSubscription(dbUser, subscription.id)) {
					return skipUnlinkedProSubscription(
						event.type,
						dbUser,
						subscription.id,
					);
				}

				// Later subscription events (renewals, seat changes, cancellation)
				// find the user through this metadata, so link it while the
				// session still says who paid.
				if ("metadata" in customer && customer.metadata.userId !== dbUser.id) {
					await stripe().customers.update(customer.id, {
						metadata: { ...customer.metadata, userId: dbUser.id },
					});
				}

				const usEin = session.metadata?.[US_EIN_METADATA_KEY];
				if (usEin && session.customer_details?.address?.country === "US") {
					try {
						await syncCustomerUsEin(customer.id, usEin, null);
					} catch (error) {
						console.error("Failed to attach checkout EIN to customer:", error);
					}
				}

				// A retried checkout can arrive after its plan has already ended.
				const purchasedSeats = seatCount([subscription]);
				const inviteQuota = ENDED_SUBSCRIPTION_STATUSES.has(subscription.status)
					? 1
					: purchasedSeats;
				const isOnBoarding = session.metadata?.isOnBoarding === "true";

				console.log("Updating user in database with:", {
					subscriptionId: session.subscription,
					status: subscription.status,
					customerId: customer.id,
					inviteQuota,
				});
				console.log("Session metadata:", session.metadata);
				console.log("Is onboarding:", isOnBoarding);

				await db()
					.update(users)
					.set({
						stripeSubscriptionId: session.subscription as string,
						stripeSubscriptionStatus: proEntitlementStatus(subscription),
						stripeCustomerId: customer.id,
						inviteQuota: inviteQuota,
						onboarding_completed_at: isOnBoarding ? new Date() : undefined,
					})
					.where(eq(users.id, dbUser.id));
				await enqueueLoopsSync(db(), dbUser.id);

				console.log("Successfully updated user in database");

				const isFirstPurchase = !dbUser.stripeSubscriptionId;
				const isGuestCheckout = session.metadata?.guestCheckout === "true";
				const checkoutSource = parseCheckoutSource(
					session.metadata?.checkoutSource,
				);
				trackServerEvent(dbUser.id, "purchase_completed", {
					subscription_id: subscription.id,
					subscription_status: subscription.status,
					invite_quota: inviteQuota,
					price_id: subscription.items.data[0]?.price.id,
					quantity: purchasedSeats,
					is_onboarding: session.metadata?.isOnBoarding === "true",
					platform:
						session.metadata?.platform === "desktop" ||
						session.metadata?.platform === "mobile" ||
						session.metadata?.platform === "web"
							? session.metadata.platform
							: "unknown",
					is_first_purchase: isFirstPurchase,
					is_guest_checkout: isGuestCheckout,
					...(checkoutSource ? { checkout_source: checkoutSource } : {}),
					// Joins guest funnels: guest_checkout_started fires on a throwaway
					// guest-<session id> profile, so this is the only shared key.
					session_id: session.id,
				});
			}

			if (event.type === "checkout.session.async_payment_succeeded") {
				console.log(
					"Processing checkout.session.async_payment_succeeded event",
				);
				const session = event.data.object as Stripe.Checkout.Session;

				if (session.metadata?.type === "developer_credits") {
					return await grantDeveloperCredits(session);
				}
			}

			if (event.type === "customer.subscription.created") {
				const subscription = event.data.object as Stripe.Subscription;
				// Recovers purchases whose create response was lost: the purchase
				// action may have reverted its record without a subscription ID, and
				// no updated event fires until the next subscription change, so the
				// creation event is the only reliable association signal.
				if (isSignedBaaSubscription(subscription)) {
					return await syncSignedBaaStatus(subscription);
				}
				if (isProGift(subscription)) await recordProGiftClaim(subscription);
			}

			// A claimed gift starts its plan without a checkout, so its creation
			// event is what backs up the account update made by the claim.
			if (
				event.type === "customer.subscription.updated" ||
				(event.type === "customer.subscription.created" &&
					isProGift(event.data.object as Stripe.Subscription))
			) {
				console.log(`Processing ${event.type} event`);
				const subscription = event.data.object as Stripe.Subscription;
				console.log("Subscription data:", {
					id: subscription.id,
					status: subscription.status,
					customerId: subscription.customer,
				});

				if (isSignedBaaSubscription(subscription)) {
					return await syncSignedBaaStatus(subscription);
				}

				const customer = await stripe().customers.retrieve(
					subscription.customer as string,
				);
				console.log("Retrieved customer:", {
					id: customer.id,
					email: "email" in customer ? customer.email : undefined,
					metadata: "metadata" in customer ? customer.metadata : undefined,
				});

				let foundUserId: User.UserId | undefined;
				let customerEmail: string | null | undefined;

				if ("metadata" in customer) {
					foundUserId = customer.metadata.userId
						? User.UserId.make(customer.metadata.userId)
						: undefined;
				}
				if ("email" in customer) {
					customerEmail = customer.email;
				}

				console.log("Starting user lookup with:", {
					foundUserId,
					customerEmail,
				});

				const dbUser = await findUserWithRetry(
					customerEmail as string,
					foundUserId,
					3,
					"throw",
				);

				const subscriptions = await stripe().subscriptions.list({
					customer: customer.id,
					status: "all",
					limit: 100,
				});

				console.log("Retrieved all subscriptions:", {
					count: subscriptions.data.length,
				});

				// BAA cleanup depends only on Stripe state, so it must run even
				// when the customer cannot be mapped to a user; the 202 below is
				// treated as delivered and the event is never redelivered.
				if (!hasEntitledProSubscription(subscriptions.data)) {
					await cancelEntitledBaaSubscriptions(subscriptions.data, customer.id);
				}

				// Stripe can deliver an older update after the deleted event, so a
				// live status is only written while Stripe still has the plan live.
				let currentSubscription = subscriptions.data.find(
					(sub) => sub.id === subscription.id,
				);
				if (!ENDED_SUBSCRIPTION_STATUSES.has(subscription.status)) {
					currentSubscription ??= await stripe().subscriptions.retrieve(
						subscription.id,
					);
					if (ENDED_SUBSCRIPTION_STATUSES.has(currentSubscription.status)) {
						console.log("Ignoring stale subscription update", {
							subscriptionId: subscription.id,
							eventStatus: subscription.status,
							currentStatus: currentSubscription.status,
						});
						return NextResponse.json({ received: true });
					}
				}

				if (!dbUser) {
					console.log(
						"No user found after all lookup attempts. Acknowledging so Stripe does not retry.",
						{ customerId: customer.id },
					);
					return new Response("User not found", { status: 202 });
				}

				console.log("Successfully found user:", {
					userId: dbUser.id,
					email: dbUser.email,
					name: dbUser.name,
				});

				if (await tracksOtherLiveProSubscription(dbUser, subscription.id)) {
					return skipUnlinkedProSubscription(
						event.type,
						dbUser,
						subscription.id,
					);
				}

				// Quota follows entitlement: past_due keeps its seats during the
				// dunning window instead of collapsing the org to zero while
				// Stripe retries the card.
				const inviteQuota = seatCount(
					entitledProSubscriptions(subscriptions.data),
				);

				console.log("Updating user in database with:", {
					subscriptionId: subscription.id,
					status: subscription.status,
					customerId: customer.id,
					inviteQuota,
				});

				// An event can arrive after a newer one, so the status and the
				// pause dates come from the subscription as Stripe has it now.
				// An ended event keeps its own status unless a pause is involved.
				const useCurrentSubscription =
					!ENDED_SUBSCRIPTION_STATUSES.has(subscription.status) ||
					Boolean(subscription.pause_collection) ||
					dbUser.stripeSubscriptionStatus === "paused";
				const entitlementSource = useCurrentSubscription
					? (currentSubscription ??
						(await stripe().subscriptions.retrieve(subscription.id)))
					: subscription;

				await db()
					.update(users)
					.set({
						stripeSubscriptionId: subscription.id,
						stripeSubscriptionStatus: proEntitlementStatus(entitlementSource),
						stripeCustomerId: customer.id,
						inviteQuota: inviteQuota,
					})
					.where(eq(users.id, dbUser.id));
				if (capPauseStartsAt(entitlementSource) !== null) {
					await recordPauseFromStripe(dbUser.id, entitlementSource);
				}
				await enqueueLoopsSync(db(), dbUser.id);

				console.log(
					"Successfully updated user in database with new invite quota:",
					inviteQuota,
				);
			}

			if (event.type === "invoice.payment_failed") {
				const invoice = event.data.object as Stripe.Invoice;
				console.log("Processing invoice.payment_failed event", {
					invoiceId: invoice.id,
					customerId: invoice.customer,
					billingReason: invoice.billing_reason,
					attemptCount: invoice.attempt_count,
					nextPaymentAttempt: invoice.next_payment_attempt,
				});

				// Checkout-time failures surface in the checkout UI itself; only
				// dun renewals and plan changes.
				if (
					invoice.billing_reason !== "subscription_cycle" &&
					invoice.billing_reason !== "subscription_update"
				) {
					return NextResponse.json({ received: true });
				}

				// A plan change made with pending_if_incomplete leaves the
				// subscription unchanged when its charge fails, and the decline is
				// shown where the change was made, so nothing is overdue.
				if (invoice.billing_reason === "subscription_update") {
					const changedSubscriptionId =
						typeof invoice.subscription === "string"
							? invoice.subscription
							: invoice.subscription?.id;
					if (changedSubscriptionId) {
						const changedSubscription = await stripe().subscriptions.retrieve(
							changedSubscriptionId,
						);
						if (changedSubscription.pending_update) {
							return NextResponse.json({ received: true });
						}
					}
				}

				// Signed BAA renewals must not trigger the Cap Pro dunning email;
				// its status is tracked via customer.subscription.updated instead.
				if (
					invoice.subscription_details?.metadata?.type === "signed_baa" ||
					invoice.lines?.data.some((line) => isSignedBaaPrice(line.price?.id))
				) {
					return NextResponse.json({ received: true });
				}

				if (serverEnv().CAP_PAYMENT_RECOVERY) {
					const recoveryUser = await findInvoiceUser(
						invoice.customer as string,
					);
					if (!recoveryUser) {
						console.log(
							"No user found for failed invoice; skipping payment recovery",
						);
						return NextResponse.json({ received: true });
					}
					const { recordFailedPayment } = await import(
						"@/lib/billing/payment-recovery"
					);
					const outcome = await recordFailedPayment(
						invoice,
						recoveryUser.id,
						new Date(),
					);
					console.log("Payment recovery", {
						invoiceId: invoice.id,
						attemptCount: invoice.attempt_count,
						...outcome,
					});
					return NextResponse.json({ received: true });
				}

				const finalAttempt = invoice.next_payment_attempt === null;
				// Email on the first failure and the final attempt only; the
				// retries in between would just be noise.
				if (invoice.attempt_count !== 1 && !finalAttempt) {
					return NextResponse.json({ received: true });
				}

				const dbUser = await findInvoiceUser(invoice.customer as string);

				if (!dbUser?.email) {
					console.log(
						"No user found for failed invoice; skipping dunning email",
					);
					return NextResponse.json({ received: true });
				}

				const nextRetryDate = invoice.next_payment_attempt
					? new Date(invoice.next_payment_attempt * 1000).toLocaleDateString(
							"en-US",
							{ month: "long", day: "numeric" },
						)
					: null;

				await sendEmail({
					email: dbUser.email,
					subject: finalAttempt
						? "Last chance to keep your Cap Pro subscription"
						: "Your Cap Pro payment didn't go through",
					react: PaymentFailed({
						email: dbUser.email,
						billingUrl: `${serverEnv().WEB_URL}/dashboard/settings/organization`,
						nextRetryDate,
						finalAttempt,
					}),
					idempotencyKey: `payment-failed-${invoice.id}-${invoice.attempt_count}`,
				});

				console.log("Dunning email sent", {
					userId: dbUser.id,
					finalAttempt,
				});
			}

			if (event.type === "customer.subscription.deleted") {
				const subscription = event.data.object as Stripe.Subscription;

				// Throws on failure so Stripe redelivers the event.
				if (endedByCancelRequest(subscription)) {
					await voidMarkedOpenInvoices(subscription.id);
				}

				if (isSignedBaaSubscription(subscription)) {
					return await syncSignedBaaStatus(subscription);
				}

				const customer = await stripe().customers.retrieve(
					subscription.customer as string,
				);

				// BAA cleanup depends only on Stripe state; it must run before the
				// user-mapping early returns so an unmappable customer can't keep
				// an active BAA billing after their last Pro subscription ends.
				const remainingSubscriptions = await stripe().subscriptions.list({
					customer: customer.id,
					status: "all",
					limit: 100,
				});
				if (!hasEntitledProSubscription(remainingSubscriptions.data)) {
					await cancelEntitledBaaSubscriptions(
						remainingSubscriptions.data,
						customer.id,
					);
				}

				let foundUserId: User.UserId | undefined;
				let linkCustomerToUser = false;
				if ("metadata" in customer) {
					foundUserId = customer.metadata.userId
						? User.UserId.make(customer.metadata.userId)
						: undefined;
				}

				let [subscriptionUser] = foundUserId
					? await db()
							.select()
							.from(users)
							.where(eq(users.id, foundUserId))
							.limit(1)
					: [];

				// Older customers carry a metadata userId for an account that no
				// longer exists. Rejecting the event left the account on past_due,
				// which keeps Pro forever, so match on email like the other events.
				if (!subscriptionUser) {
					console.log("No user found from metadata, checking customer email");
					if (!("email" in customer) || !customer.email) {
						console.log("No email found for customer");
						return new Response("No user found", { status: 400 });
					}
					[subscriptionUser] = await db()
						.select()
						.from(users)
						.where(eq(users.email, customer.email))
						.limit(1);
					if (!subscriptionUser) {
						console.log("No user found by email");
						return new Response("No user found", { status: 400 });
					}
					foundUserId = subscriptionUser.id;
					linkCustomerToUser = true;
					console.log(`User found by email: ${foundUserId}`);
				}

				if (
					await tracksOtherLiveProSubscription(
						subscriptionUser,
						subscription.id,
					)
				) {
					return skipUnlinkedProSubscription(
						event.type,
						subscriptionUser,
						subscription.id,
					);
				}

				if (linkCustomerToUser) {
					await stripe().customers.update(customer.id, {
						metadata: { userId: subscriptionUser.id },
					});
				}

				const remainingProSubscriptions = entitledProSubscriptions(
					remainingSubscriptions.data.filter(
						(sub) => sub.id !== subscription.id,
					),
				);
				const [nextSubscription] = remainingProSubscriptions;
				const userUpdate = nextSubscription
					? {
							stripeSubscriptionId: nextSubscription.id,
							stripeSubscriptionStatus: proEntitlementStatus(nextSubscription),
							inviteQuota: seatCount(remainingProSubscriptions),
						}
					: {
							stripeSubscriptionId: subscription.id,
							stripeSubscriptionStatus: subscription.status,
							inviteQuota: 1,
						};

				await db()
					.update(users)
					.set(userUpdate)
					.where(eq(users.id, subscriptionUser.id));
				await enqueueLoopsSync(db(), subscriptionUser.id);

				console.log("User updated successfully", {
					userId: subscriptionUser.id,
					...userUpdate,
				});
			}

			return NextResponse.json({ received: true });
		} catch (error) {
			console.error("❌ Webhook handler failed:", error);
			return new Response(
				'Webhook error: "Webhook handler failed. View logs."',
				{
					status: 400,
				},
			);
		}
	}

	console.log(`Unrecognised event: ${event.type}`);
	return new Response(`Unrecognised event: ${event.type}`, { status: 400 });
};
