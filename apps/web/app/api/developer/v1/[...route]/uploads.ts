import {
	DEVELOPER_VIDEO_RESOLUTION_TIERS,
	type DeveloperKeyMode,
} from "@cap/database/types";
import { serverEnv } from "@cap/env";
import { Hono } from "hono";
import { z } from "zod";
import { invalidIdempotencyKey, readIdempotencyKey } from "@/lib/developer-ids";
import {
	createDeveloperUploadToken,
	UPLOAD_TOKEN_DEFAULT_SECONDS,
	UPLOAD_TOKEN_MAX_SECONDS,
	UPLOAD_TOKEN_MIN_SECONDS,
} from "@/lib/developer-upload-token";
import { normalizeAllowedOrigin } from "@/lib/infra-domain";
import {
	createInfraVideo,
	MAX_UPLOAD_BYTES,
	openUpload,
} from "@/lib/infra-video-upload";
import { developerZValidator } from "@/utils/zod-validator";
import { withDeveloperSecretAuth } from "../../../utils";

export const app = new Hono<{
	Variables: {
		developerAppId: string;
		developerKeyId: string;
		developerKeyType: "secret";
		developerKeyMode: DeveloperKeyMode;
	};
}>().use(withDeveloperSecretAuth);

const isExactOrigin = (value: string) => {
	const allowed = normalizeAllowedOrigin(value);
	return allowed.ok && allowed.origin === value;
};

const tokenOptions = {
	corsOrigin: z
		.string()
		.optional()
		.refine((val) => val === undefined || isExactOrigin(val), {
			message:
				"corsOrigin must be an exact origin such as https://app.example.com, with no path or trailing slash",
		}),
	timeoutSeconds: z
		.number()
		.int()
		.min(UPLOAD_TOKEN_MIN_SECONDS)
		.max(UPLOAD_TOKEN_MAX_SECONDS)
		.optional(),
	maxBytes: z.number().int().min(1).max(MAX_UPLOAD_BYTES).optional(),
};

function issueUploadToken(
	appId: string,
	keyId: string,
	videoId: string,
	options: { corsOrigin?: string; timeoutSeconds?: number; maxBytes?: number },
) {
	const expiresAt =
		Date.now() +
		(options.timeoutSeconds ?? UPLOAD_TOKEN_DEFAULT_SECONDS) * 1000;
	const corsOrigin = options.corsOrigin ?? null;
	return {
		id: videoId,
		videoId,
		token: createDeveloperUploadToken({
			appId,
			videoId,
			expiresAt,
			corsOrigin,
			maxBytes: options.maxBytes,
			keyId,
		}),
		expiresAt: new Date(expiresAt).toISOString(),
		corsOrigin,
		maxBytes: options.maxBytes ?? null,
		status: "uploading" as const,
		uploadUrl: `${serverEnv().WEB_URL.replace(/\/+$/, "")}/api/developer/sdk/v1/upload/multipart`,
	};
}

app.post(
	"/",
	developerZValidator(
		"json",
		z.strictObject({
			name: z.string().max(255).optional(),
			userId: z.string().max(255).optional(),
			maxResolutionTier: z.enum(DEVELOPER_VIDEO_RESOLUTION_TIERS).optional(),
			metadata: z
				.record(z.string(), z.unknown())
				.optional()
				.refine(
					(val) => val === undefined || JSON.stringify(val).length <= 8192,
					{ message: "Metadata must be under 8KB" },
				),
			...tokenOptions,
		}),
	),
	async (c) => {
		const idempotency = readIdempotencyKey(c.req.header("idempotency-key"));
		if (!idempotency.ok) return c.json(invalidIdempotencyKey(), 400);
		const appId = c.get("developerAppId");
		const { corsOrigin, timeoutSeconds, maxBytes, ...video } =
			c.req.valid("json");

		const created = await createInfraVideo({
			appId,
			...video,
			idempotencyKey: idempotency.key,
			test: c.get("developerKeyMode") === "test",
		});
		if (created.status !== 200) {
			return c.json(
				created.body,
				created.status,
				"headers" in created ? created.headers : undefined,
			);
		}
		const { videoId, playbackId, shareUrl, embedUrl } = created.body;

		return c.json({
			data: {
				...issueUploadToken(appId, c.get("developerKeyId"), videoId, {
					corsOrigin,
					timeoutSeconds,
					maxBytes,
				}),
				playbackId,
				shareUrl,
				embedUrl,
			},
		});
	},
);

app.post(
	"/:id/token",
	developerZValidator("json", z.strictObject(tokenOptions)),
	async (c) => {
		const appId = c.get("developerAppId");
		const videoId = c.req.param("id");

		const upload = await openUpload(appId, videoId, c.get("developerKeyMode"));
		if (upload.status !== 200) return c.json(upload.body, upload.status);

		return c.json({
			data: issueUploadToken(
				appId,
				c.get("developerKeyId"),
				videoId,
				c.req.valid("json"),
			),
		});
	},
);
