// Google Ads auto-tagging adds one of these to the landing URL. proxy.ts keeps
// the latest one in a first-party cookie, and the sign-up action copies it to
// users.preferences.adClick so the conversion can be uploaded later.
export const AD_CLICK_COOKIE = "cap_ad_click";
export const AD_CLICK_TYPES = ["gclid", "gbraid", "wbraid"] as const;

export type AdClickType = (typeof AD_CLICK_TYPES)[number];
export type AdClick = { type: AdClickType; id: string; at: number };

const AD_CLICK_ID_PATTERN = /^[A-Za-z0-9_-]{10,512}$/;
const AD_CLICK_COOKIE_PATTERN =
	/^(gclid|gbraid|wbraid)\.([A-Za-z0-9_-]{10,512})\.([1-9][0-9]{0,11})$/;

export function adClickFromSearchParams(
	params: URLSearchParams,
	now: number,
): AdClick | null {
	for (const type of AD_CLICK_TYPES) {
		const id = params.get(type)?.trim();
		if (id && AD_CLICK_ID_PATTERN.test(id)) {
			return { type, id, at: Math.floor(now / 1000) };
		}
	}
	return null;
}

export function serializeAdClick(click: AdClick) {
	return `${click.type}.${click.id}.${click.at}`;
}

export function parseAdClickCookie(
	value: string | null | undefined,
): AdClick | null {
	const match = value ? AD_CLICK_COOKIE_PATTERN.exec(value) : null;
	if (!match) return null;
	return {
		type: match[1] as AdClickType,
		id: match[2] as string,
		at: Number(match[3]),
	};
}
