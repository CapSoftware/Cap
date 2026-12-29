import { afterEach, describe, expect, it, vi } from "vitest";

const REQUIRED_ENV = {
	DATABASE_URL: "mysql://user:pass@localhost:3306/cap",
	WEB_URL: "https://cap.test",
	NEXTAUTH_SECRET: "secret",
	NEXTAUTH_URL: "https://cap.test",
	CAP_AWS_BUCKET: "bucket",
	CAP_AWS_REGION: "us-east-1",
};

const APP_SIGNING =
	"14:6D:E9:83:C5:73:06:50:D8:EE:B9:95:2F:34:FC:64:16:A0:83:42:E6:1D:BE:A8:8A:04:96:B2:3F:CF:44:E5";
const UPLOAD =
	"9F:86:D0:81:88:4C:7D:65:9A:2F:EA:A0:C5:5A:D0:15:A3:BF:4F:1B:2B:0B:82:2C:D1:5D:6C:15:B0:F0:0A:08";

const statementList = (...fingerprints: string[]) =>
	`[{"relation":["delegate_permission/common.handle_all_urls"],"target":{"namespace":"android_app","package_name":"so.cap.mobile","sha256_cert_fingerprints":${JSON.stringify(fingerprints)}}}]`;

const get = async (fingerprints: string | undefined) => {
	vi.resetModules();
	for (const [key, value] of Object.entries(REQUIRED_ENV)) {
		vi.stubEnv(key, value);
	}
	vi.stubEnv("CAP_ANDROID_SHA256_CERT_FINGERPRINTS", fingerprints);
	const { GET } = await import("@/app/.well-known/assetlinks.json/route");
	return GET();
};

const expectNoClaim = async (fingerprints: string | undefined) => {
	const response = await get(fingerprints);
	expect(response.status).toBe(404);
	expect(await response.text()).toBe("");
};

afterEach(() => {
	vi.unstubAllEnvs();
	vi.resetModules();
});

describe("/.well-known/assetlinks.json", () => {
	it.each([undefined, "", " "])(
		"is a 404 when the fingerprints are %j",
		(fingerprints) => expectNoClaim(fingerprints),
	);

	it("serves one fingerprint as the statement list", async () => {
		const response = await get(APP_SIGNING);
		expect(response.status).toBe(200);
		expect(response.headers.get("content-type")).toBe("application/json");
		expect(response.headers.get("cache-control")).toBe("public, max-age=300");
		expect(await response.text()).toBe(statementList(APP_SIGNING));
	});

	it("serves two fingerprints in the order given, ignoring whitespace around them", async () => {
		const response = await get(` ${APP_SIGNING} ,\n${UPLOAD}\n`);
		expect(response.status).toBe(200);
		expect(response.headers.get("content-type")).toBe("application/json");
		expect(await response.text()).toBe(statementList(APP_SIGNING, UPLOAD));
	});

	it("normalises lower-case fingerprints to upper case", async () => {
		const response = await get(APP_SIGNING.toLowerCase());
		expect(response.status).toBe(200);
		expect(await response.text()).toBe(statementList(APP_SIGNING));
	});

	it.each([
		[
			"a mistyped entry beside a valid one",
			`${APP_SIGNING},${UPLOAD.slice(1)}`,
		],
		["a trailing comma", `${APP_SIGNING},`],
		["31 pairs", APP_SIGNING.slice(3)],
		["33 pairs", `${APP_SIGNING}:00`],
		["a SHA-1 fingerprint", APP_SIGNING.slice(0, 59)],
		["a character that is not hex", APP_SIGNING.replace("14", "1G")],
		["no colons", APP_SIGNING.replaceAll(":", "")],
		["whitespace inside a fingerprint", APP_SIGNING.replace(":", ": ")],
	])("is a 404 for %s", (_, fingerprints) => expectNoClaim(fingerprints));
});
