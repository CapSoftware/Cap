import { serverEnv } from "@cap/env";

const ANDROID_PACKAGE_NAME = "so.cap.mobile";

const SHA256_FINGERPRINT = /^[0-9A-F]{2}(?::[0-9A-F]{2}){31}$/;

export function GET() {
	const fingerprints = (serverEnv().CAP_ANDROID_SHA256_CERT_FINGERPRINTS ?? "")
		.split(",")
		.map((fingerprint) => fingerprint.trim().toUpperCase());

	if (
		!fingerprints.every((fingerprint) => SHA256_FINGERPRINT.test(fingerprint))
	) {
		return new Response(null, { status: 404 });
	}

	return Response.json(
		[
			{
				relation: ["delegate_permission/common.handle_all_urls"],
				target: {
					namespace: "android_app",
					package_name: ANDROID_PACKAGE_NAME,
					sha256_cert_fingerprints: fingerprints,
				},
			},
		],
		{ headers: { "Cache-Control": "public, max-age=300" } },
	);
}
