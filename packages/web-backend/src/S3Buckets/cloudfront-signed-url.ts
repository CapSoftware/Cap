import * as CloudFrontPresigner from "@aws-sdk/cloudfront-signer";
import type { DateInput, RequestPresigningArguments } from "@smithy/types";

const DEFAULT_EXPIRES_SECONDS = 3600;

// Reads a signing date the way the S3 presigner does: a number, or a string
// holding one, is seconds since the epoch.
const epochMs = (date: DateInput) => {
	if (date instanceof Date) return date.getTime();
	const seconds = Number(date);
	return Number.isFinite(seconds) ? seconds * 1000 : new Date(date).getTime();
};

export const cloudFrontExpiresAt = (
	signingArgs:
		| Pick<RequestPresigningArguments, "expiresIn" | "signingDate">
		| undefined,
	now: number,
) => {
	const expiresIn = signingArgs?.expiresIn ?? DEFAULT_EXPIRES_SECONDS;
	const given =
		signingArgs?.signingDate === undefined
			? now
			: epochMs(signingArgs.signingDate);
	const signedAt = Number.isFinite(given) ? given : now;
	return Math.floor((signedAt + expiresIn * 1000) / 1000);
};

const encodeKeySegment = (segment: string) =>
	encodeURIComponent(segment).replace(
		/[!'()*]/g,
		(char) => `%${char.charCodeAt(0).toString(16).toUpperCase()}`,
	);

export const getCloudFrontObjectUrl = (bucketUrl: string, key: string) =>
	`${bucketUrl}/${key.split("/").map(encodeKeySegment).join("/")}`;

export const isCloudFrontSignedUrl = (url: string) => {
	try {
		const query = new URL(url).searchParams;
		return query.has("Key-Pair-Id") && query.has("Signature");
	} catch {
		return false;
	}
};

export const cloudFrontSigningAlgorithm = (
	flag: string | undefined,
): "SHA256" | undefined => (flag?.trim() === "1" ? "SHA256" : undefined);

export const createCloudFrontSignedUrl = ({
	bucketUrl,
	key,
	keyPairId,
	privateKey,
	expiresAt,
	algorithm,
}: {
	bucketUrl: string;
	key: string;
	keyPairId: string;
	privateKey: string;
	expiresAt: number;
	algorithm?: "SHA256";
}) => {
	const policy = {
		Statement: [
			{
				Resource: getCloudFrontObjectUrl(bucketUrl, key),
				Condition: {
					DateLessThan: {
						"AWS:EpochTime": expiresAt,
					},
				},
			},
		],
	};

	// No `url` here on purpose: the signer re-encodes `url` with
	// encodeURIComponent(decodeURIComponent(segment)), which turns %2A back into
	// a literal `*`. Without `url` it uses the policy Resource verbatim, so the
	// returned URL matches the signed Resource byte for byte, and CloudFront
	// compares against the raw request URL.
	return CloudFrontPresigner.getSignedUrl({
		keyPairId,
		privateKey,
		policy: JSON.stringify(policy),
		algorithm,
	});
};

export const createCloudFrontSignedPrefixSigner = ({
	bucketUrl,
	keyPrefix,
	keyPairId,
	privateKey,
	expiresAt,
	algorithm,
}: {
	bucketUrl: string;
	keyPrefix: string;
	keyPairId: string;
	privateKey: string;
	expiresAt: number;
	algorithm?: "SHA256";
}) => {
	if (!keyPrefix || !keyPrefix.endsWith("/")) {
		throw new Error("CloudFront signed key prefix must end with '/'");
	}
	const encodedPrefixUrl = getCloudFrontObjectUrl(bucketUrl, keyPrefix);
	const policy = {
		Statement: [
			{
				Resource: `${encodedPrefixUrl}*`,
				Condition: {
					DateLessThan: {
						"AWS:EpochTime": expiresAt,
					},
				},
			},
		],
	};
	const signedPrefixUrl = CloudFrontPresigner.getSignedUrl({
		keyPairId,
		privateKey,
		policy: JSON.stringify(policy),
		algorithm,
	});
	const queryIndex = signedPrefixUrl.indexOf("?");
	if (queryIndex === -1) {
		throw new Error("CloudFront signed URL did not include query parameters");
	}
	const query = signedPrefixUrl.slice(queryIndex);

	return (key: string) => {
		if (!key.startsWith(keyPrefix)) {
			throw new Error("Key is outside the signed CloudFront prefix");
		}
		const remainder = key.slice(keyPrefix.length);
		if (!remainder || remainder.includes("/")) {
			throw new Error("Key must be a direct child of the signed prefix");
		}
		return `${encodedPrefixUrl}${encodeKeySegment(remainder)}${query}`;
	};
};
