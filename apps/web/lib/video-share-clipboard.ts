// Rich "Copy link" for Cap videos. Writes text/html alongside the plain URL so
// pasting into an email gives a clickable thumbnail. The HTML also shows the
// URL itself, so apps that paste the HTML as text still get a working link.

const escapeHtml = (value: string) =>
	value
		.replace(/&/g, "&amp;")
		.replace(/</g, "&lt;")
		.replace(/>/g, "&gt;")
		.replace(/"/g, "&quot;");

export const canonicalVideoShareUrl = (url: string) => {
	const match = url.match(
		/^https?:\/\/(?:www\.)?cap\.link\/([^/?#]+)([?#].*)?$/,
	);
	if (!match) return url;
	return `https://cap.so/s/${match[1]}${match[2] ?? ""}`;
};

export type RichVideoLink = {
	/** The share URL to copy (may include ?t= timestamp). */
	url: string;
	title: string;
	/**
	 * Absolute, publicly fetchable image URL (email proxies fetch it without
	 * cookies). The animated preview GIF with the OG card as fallback.
	 */
	previewImageUrl: string;
};

export const videoPreviewImageUrl = (webUrl: string, videoId: string) =>
	`${webUrl}/api/video/preview?videoId=${videoId}&fallback=og`;

export const richVideoLinkHtml = ({
	url,
	title,
	previewImageUrl,
}: RichVideoLink) => {
	const safeUrl = escapeHtml(canonicalVideoShareUrl(url));
	const safeTitle = escapeHtml(title);
	const safeImage = escapeHtml(previewImageUrl);
	// Keep the markup minimal and inline-styled, since email clients strip most
	// other things. The image links to the video, then the title, then the URL
	// as visible text for apps that turn pasted HTML into plain text.
	return (
		`<div>` +
		`<a href="${safeUrl}" title="${safeTitle}">` +
		`<img src="${safeImage}" alt="${safeTitle}" width="420" style="display:block;width:420px;max-width:100%;border-radius:10px;" />` +
		`</a>` +
		`<p style="margin:8px 0 0 0;">` +
		`<a href="${safeUrl}">${safeTitle}</a>` +
		`</p>` +
		`<p style="margin:2px 0 0 0;">` +
		`<a href="${safeUrl}">${safeUrl}</a>` +
		`</p>` +
		`</div>`
	);
};

/**
 * Copies the link with a rich HTML representation when the browser allows it,
 * falling back to plain text. Must be called from a user gesture.
 */
export const copyRichVideoLink = async (link: RichVideoLink) => {
	const canonicalLink = {
		...link,
		url: canonicalVideoShareUrl(link.url),
	};

	try {
		if (
			typeof ClipboardItem !== "undefined" &&
			typeof navigator.clipboard?.write === "function"
		) {
			await navigator.clipboard.write([
				new ClipboardItem({
					"text/plain": new Blob([canonicalLink.url], {
						type: "text/plain",
					}),
					"text/html": new Blob([richVideoLinkHtml(canonicalLink)], {
						type: "text/html",
					}),
				}),
			]);
			return;
		}
	} catch {
		// Rich copy denied or unsupported, so fall back to plain text.
	}
	await navigator.clipboard.writeText(canonicalLink.url);
};

export const copyPlainVideoLink = (url: string) =>
	navigator.clipboard.writeText(canonicalVideoShareUrl(url));
