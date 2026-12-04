export const CHECKOUT_RECOVERY_SOURCE = "recovery_email";
export const CHECKOUT_SOURCE_METADATA_KEY = "checkoutSource";

export const parseCheckoutSource = (value: unknown) =>
	value === CHECKOUT_RECOVERY_SOURCE ? CHECKOUT_RECOVERY_SOURCE : null;
