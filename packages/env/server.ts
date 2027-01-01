import { createEnv } from "@t3-oss/env-nextjs";
import { z } from "zod";

const boolString = (_default = false) =>
	z
		.string()
		.optional()
		.default(_default ? "true" : "false")
		.transform((v) => v === "true")
		.pipe(z.boolean());

const mergeCommaLists = (...lists: Array<string | undefined>) =>
	lists.filter((list) => list?.trim()).join(",") || undefined;

function createServerEnv() {
	return createEnv({
		server: {
			/// General configuration
			DATABASE_URL: z.string().describe("MySQL database URL"),
			WEB_URL: z
				.string()
				.describe("Public URL of the server eg. https://cap.so"),
			NEXTAUTH_SECRET: z.string().describe("32 byte base64 string"),
			NEXTAUTH_URL: z.string().describe("Should be the same as WEB_URL"),
			DATABASE_ENCRYPTION_KEY: z
				.string()
				.optional()
				.refine(
					(key) => !key || [16, 32].includes(Buffer.from(key, "hex").length),
					"Must be 32 or 64 hex characters, e.g. from `openssl rand -hex 32`",
				)
				.describe(
					"32 byte hex string for encrypting values like AWS access keys",
				),

			// Push notifications for the iOS app. Push is off when any of these are unset.
			APNS_KEY_ID: z.string().optional(),
			APNS_TEAM_ID: z.string().optional(),
			APNS_PRIVATE_KEY: z.string().optional(),

			// Cap uses Resend for email sending, including sending login code emails
			RESEND_API_KEY: z.string().optional(),
			RESEND_FROM_DOMAIN: z.string().optional(),
			OPENAI_APPS_CHALLENGE: z
				.string()
				.optional()
				.describe(
					"Domain verification token served at /.well-known/openai-apps-challenge",
				),
			CAP_INFRA_BILLING_EMAILS: boolString(false).describe(
				"Sends the Cap Infra out of credit and failed auto top-up emails when set to 'true'",
			),
			CHECKOUT_RECOVERY_EMAILS: boolString(false).describe(
				"Sends the Loops checkout recovery event after an expired Cap Pro checkout when set to 'true'",
			),
			CAP_PAYMENT_RECOVERY: boolString(false).describe(
				"Sends the failed payment email sequence with a one-click card update and shows the past due banner when set to 'true'",
			),

			/// S3 configuration
			// Though they are prefixed with `CAP_AWS`, these don't have to be
			// for AWS, and can instead be for any S3-compatible service
			CAP_AWS_BUCKET: z.string(),
			CAP_AWS_REGION: z.string(),
			CAP_AWS_ACCESS_KEY: z.string().optional(),
			CAP_AWS_SECRET_KEY: z.string().optional(),
			S3_PUBLIC_ENDPOINT: z
				.string()
				.optional()
				.describe("Public endpoint for accessing S3"),
			S3_INTERNAL_ENDPOINT: z
				.string()
				.optional()
				.describe(
					"Internal endpoint for accessing S3. This is useful if accessing S3 over public internet is more expensive than via your hosting environment's local network.",
				),
			S3_PATH_STYLE: boolString(true).describe(
				"Whether the bucket should be accessed using path-style URLs (common for non-AWS providers, eg. '/{bucket}/{key}') or virtual-hosted-style URLs (eg. '{bucket}.s3.amazonaws.com/{key}').",
			),

			/// CloudFront configuration
			// Configure these if you'd like to serve assets from the default bucket via CloudFront
			// In this case, CAP_AWS_BUCKET_URL should be your CloudFront distribution's URL
			CAP_AWS_BUCKET_URL: z
				.string()
				.optional()
				.describe("Public URL of the S3 bucket"),
			CAP_CLOUDFRONT_DISTRIBUTION_ID: z.string().optional(),
			CAP_FREE_PLAN_DESKTOP_LIMIT_FROM: z.string().datetime().optional(),
			CAP_FREE_PLAN_DESKTOP_LIMIT_ALL_BUILDS_FROM: z
				.string()
				.datetime()
				.optional(),
			CLOUDFRONT_KEYPAIR_ID: z.string().optional(),
			CLOUDFRONT_KEYPAIR_PRIVATE_KEY: z.string().optional(),

			/// Google Auth
			// Provide these to allow Google login
			GOOGLE_CLIENT_ID: z.string().optional(),
			GOOGLE_CLIENT_SECRET: z.string().optional(),

			APPLE_CLIENT_ID: z.string().optional(),
			APPLE_CLIENT_SECRET: z.string().optional(),

			/// WorkOS SSO
			// Provide these to use WorkOS for enterprise SSO
			WORKOS_CLIENT_ID: z.string().optional(),
			WORKOS_API_KEY: z.string().optional(),
			WORKOS_WEBHOOK_SECRET: z.string().optional(),

			/// Generic OIDC
			OIDC_ISSUER: z.string().optional(),
			OIDC_CLIENT_ID: z.string().optional(),
			OIDC_CLIENT_SECRET: z.string().optional(),
			OIDC_NAME: z.string().optional(),

			/// Reverse-proxy (trusted header) auth
			// Sign in via an authenticating reverse proxy (e.g. OpenHost). Set all
			// three values to enable. SECURITY: keep the origin private; the proxy
			// must strip client-sent trust/secret headers and set both only after auth.
			TRUSTED_PROXY_AUTH_HEADER: z
				.string()
				.optional()
				.describe(
					"Header an authenticating reverse proxy sets to 'true' on owner-authenticated requests (e.g. 'x-openhost-is-owner'). Unset disables the provider.",
				),
			TRUSTED_PROXY_AUTH_EMAIL: z
				.string()
				.email()
				.optional()
				.describe(
					"Email of the Cap account to sign in when the trusted header is present.",
				),
			TRUSTED_PROXY_AUTH_SECRET: z
				.string()
				.optional()
				.describe(
					"Required to enable trusted-proxy auth: a non-blank shared secret the proxy must send as 'x-trusted-proxy-secret'. Unset or blank disables the provider. Keep this server-side, never in browser code.",
				),

			/// Settings
			CAP_VIDEOS_DEFAULT_PUBLIC: boolString(true).describe(
				"Should videos be public or private by default",
			),
			CAP_TEAM_PATH_CARD: boolString(false).describe(
				"Show the shared workspace card to people whose work domain already has other Cap users",
			),
			CAP_ENCRYPT_ACCOUNT_TOKENS: boolString(false).describe(
				"Encrypt OAuth access, refresh and ID tokens with DATABASE_ENCRYPTION_KEY when an account is linked",
			),
			CAP_WORKSPACE_DISCOVERY: boolString(false).describe(
				"Let admins make a workspace findable by people with a verified email on its domain",
			),
			CAP_DERIVED_SERVER_SECRETS: boolString(false).describe(
				"Sign and encrypt new tokens with per-purpose keys derived from NEXTAUTH_SECRET",
			),
			CAP_WORKSPACE_DISCOVERY_EMAILS: boolString(false).describe(
				"Email workspace admins when someone asks to join through discovery",
			),
			CAP_HASH_AUTH_API_KEYS: boolString(false).describe(
				"Store new desktop, mobile and extension API keys as SHA-256 row ids",
			),
			CAP_SEAT_REQUESTS: boolString(false).describe(
				"Let members without a Pro seat ask their workspace admins for one, and email admins about it",
			),
			CAP_CANCEL_FLOW: boolString(false).describe(
				"Ask why before a Cap Pro owner cancels, offer a pause, discount, yearly switch or help, and email help requests to the team",
			),
			CAP_STRONGER_PASSWORD_HASHES: boolString(false).describe(
				"Hash newly set share passwords with PBKDF2-SHA256 at 600,000 iterations",
			),
			CAP_PAUSE_REMINDER_EMAILS: boolString(false).describe(
				"Email paused Cap Pro owners three days before their plan resumes",
			),
			CAP_TEAM_PATH_EXCLUDED_DOMAINS: z
				.string()
				.optional()
				.describe(
					"Comma-separated email domains that never get team suggestions or workspace discovery",
				),
			CAP_CHROME_EXTENSION_ID: z
				.string()
				.optional()
				.describe("Chrome Web Store extension id allowed to receive auth keys"),
			CAP_ALLOWED_SIGNUP_DOMAINS: z
				.string()
				.optional()
				.describe("Comma-separated list of permitted signup domains"),
			CAP_BLOCKED_SIGNUP_DOMAINS: z
				.string()
				.optional()
				.describe(
					"Comma-separated domains or full email addresses refused at sign-in",
				),
			CAP_BLOCKED_ACCOUNT_EMAILS: z
				.string()
				.optional()
				.describe("Exact email addresses denied sign-in and account access"),
			CAP_BLOCKED_SIGNUP_DOMAINS_EXTRA: z
				.string()
				.optional()
				.describe(
					"More entries for CAP_BLOCKED_SIGNUP_DOMAINS, merged with it",
				),
			CAP_TOR_EXIT_GATE: z
				.string()
				.optional()
				.describe(
					"off, log or deny: how sign-in and key creation treat Tor exit addresses. Defaults to log on cap.so and off elsewhere",
				),
			CAP_IP_REPUTATION_LOG: z
				.string()
				.optional()
				.describe(
					"off or log: whether new accounts from listed datacenter or VPN ranges are logged. Defaults to log on cap.so and off elsewhere",
				),

			/// AI providers
			ASSEMBLY_API_KEY: z.string().optional().describe("Audio transcription"),
			ASSEMBLY_BASE_URL: z
				.string()
				.optional()
				.describe(
					"Transcription API base URL (eg. https://api.eu.assemblyai.com)",
				),
			LIVE_TRANSCRIBE_CONTEXT_SECONDS: z
				.string()
				.optional()
				.describe(
					"Seconds of earlier audio sent with each instant-mode live transcription chunk (more accurate, more audio billed; default 0)",
				),
			LIVE_TRANSCRIBE_RUNNER: z
				.string()
				.optional()
				.describe(
					"Set to media-server to run instant-mode live transcription on the media server instead of a workflow (falls back to the workflow)",
				),
			ANTHROPIC_API_KEY: z.string().optional().describe("AI chat"),
			OPENAI_API_KEY: z.string().optional().describe("AI summaries"),
			GROQ_API_KEY: z.string().optional().describe("AI summaries"),
			AI_PROVIDER: z
				.union([
					z.literal("assemblyai"),
					z.literal("openai"),
					z.literal("anthropic"),
					z.literal("groq"),
					z.literal("openai-compatible"),
				])
				.optional()
				.describe(
					"Preferred LLM provider. When unset, providers are auto-detected from the API keys above ('assemblyai' is never auto-detected and must be opted into explicitly).",
				),
			AI_MODEL: z
				.string()
				.optional()
				.describe(
					"Model for AI generation (titles, summaries, chapters, transcript translation). Required for 'openai-compatible'; overrides the provider default otherwise.",
				),
			AI_CHAT_MODEL: z
				.string()
				.optional()
				.describe("Model for AI chat (the support messenger)"),
			AI_STREAM_MODEL: z
				.string()
				.optional()
				.describe("Model for streaming AI chat (docs Ask AI)"),
			AI_BASE_URL: z
				.string()
				.optional()
				.describe(
					"Base URL for the 'openai-compatible' provider (eg. Ollama, OpenRouter, LM Studio), or an alternative AssemblyAI LLM gateway (eg. the EU gateway)",
				),
			AI_API_KEY: z
				.string()
				.optional()
				.describe("API key for the 'openai-compatible' provider"),
			AI_GATEWAY_API_KEY: z
				.string()
				.optional()
				.describe(
					"Vercel AI Gateway key. Not needed on Vercel deployments, which authenticate to the gateway with their OIDC token.",
				),
			MEETINGS_AI_CONFIG: z
				.string()
				.optional()
				.describe(
					"JSON overrides for desktop meeting AI (models, limits, kill switches). An Edge Config item named meetingsAi, when EDGE_CONFIG is set, takes precedence and applies without a redeploy.",
				),
			EDGE_CONFIG: z
				.string()
				.optional()
				.describe("Vercel Edge Config connection string"),
			REPLICATE_API_TOKEN: z
				.string()
				.optional()
				.describe("Replicate API token for audio enhancement"),
			SUPERMEMORY_API_KEY: z.string().optional(),
			SUPERMEMORY_KNOWLEDGE_TAG: z.string().optional(),

			/// Cap Cloud
			// These are only needed for Cap Cloud (https://cap.so)
			STRIPE_SECRET_KEY: z.string().optional(),
			STRIPE_PUBLISHABLE_KEY: z
				.string()
				.optional()
				.describe(
					"Enables the in-app Cap Pro checkout; hosted Stripe Checkout is used without it",
				),
			STRIPE_SAML_SSO_PRICE_ID: z.string().optional(),
			STRIPE_SCIM_PRICE_ID: z.string().optional(),
			STRIPE_WEBHOOK_SECRET: z.string().optional(),
			DISCORD_FEEDBACK_WEBHOOK_URL: z.string().optional(),
			DISCORD_LOGS_WEBHOOK_URL: z.string().optional(),
			SLACK_CLIENT_ID: z.string().optional(),
			SLACK_CLIENT_SECRET: z.string().optional(),
			SLACK_SIGNING_SECRET: z.string().optional(),

			/// Tinybird analytics
			TINYBIRD_HOST: z.string().optional(),
			TINYBIRD_TOKEN: z.string().optional(),
			CAP_GEOIP_DATABASE_PATH: z
				.string()
				.optional()
				.describe(
					"Path to a GeoIP2/GeoLite2 City .mmdb file. Fills the country and city of views when the host does not send Vercel's location headers",
				),
			VERCEL_ENV: z
				.union([
					z.literal("production"),
					z.literal("preview"),
					z.literal("development"),
				])
				.optional(),
			VERCEL_TEAM_ID: z.string().optional(),
			VERCEL_PROJECT_ID: z.string().optional(),
			VERCEL_AUTH_TOKEN: z.string().optional(),
			VERCEL_URL_HOST: z.string().optional(),
			VERCEL_BRANCH_URL_HOST: z.string().optional(),
			VERCEL_PROJECT_PRODUCTION_URL_HOST: z.string().optional(),
			VERCEL_AWS_ROLE_ARN: z.string().optional(),
			OPENPANEL_CLIENT_SECRET: z.string().optional(),
			DUB_API_KEY: z.string().optional(),

			/// Media Server
			MEDIA_SERVER_URL: z
				.string()
				.optional()
				.describe("URL of the media server for FFmpeg processing"),
			MEDIA_SERVER_WEBHOOK_SECRET: z
				.string()
				.optional()
				.describe("Secret for authenticating media server webhook callbacks"),
			CAP_PROGRESSIVE_PROCESSING_PERCENT: z
				.string()
				.optional()
				.describe(
					"Percent of browser recordings the media server encodes while they upload",
				),
			MEDIA_SERVER_WEBHOOK_URL: z
				.string()
				.optional()
				.describe(
					"Base URL for media server webhooks (use host.docker.internal for Docker setups)",
				),
			INFRA_PLAYBACK_URL: z
				.string()
				.optional()
				.describe(
					"Base URL for developer video playback links. Defaults to WEB_URL/api/developer/playback; set it to a hostname that forwards to that path",
				),
			INFRA_SLICED_HLS: z
				.string()
				.optional()
				.describe(
					"Set to off to encode every developer video's adaptive stream as one job instead of in slices",
				),
			LOOM_IMPORTER_URL: z
				.string()
				.optional()
				.describe(
					"URL of the dedicated Loom importer; Loom downloads use the media server when unset",
				),

			/// Ignore
			NODE_ENV: z.string(),
		},
		experimental__runtimeEnv: {
			S3_PUBLIC_ENDPOINT: process.env.CAP_AWS_ENDPOINT,
			S3_INTERNAL_ENDPOINT: process.env.CAP_AWS_ENDPOINT,
			...process.env,
			CAP_BLOCKED_SIGNUP_DOMAINS: mergeCommaLists(
				process.env.CAP_BLOCKED_SIGNUP_DOMAINS,
				process.env.CAP_BLOCKED_SIGNUP_DOMAINS_EXTRA,
				process.env.CAP_BLOCKED_ACCOUNT_EMAILS?.split(",")
					.map((entry) => entry.normalize("NFKC").trim())
					.filter((entry) => entry.includes("@") && !entry.includes(","))
					.join(","),
			),
			NODE_ENV: process.env.NODE_ENV ?? "production",
			VERCEL_URL_HOST: process.env.VERCEL_URL,
			VERCEL_BRANCH_URL_HOST: process.env.VERCEL_BRANCH_URL,
			VERCEL_PROJECT_PRODUCTION_URL_HOST:
				process.env.VERCEL_PROJECT_PRODUCTION_URL,
		},
	});
}

let _cached: ReturnType<typeof createServerEnv> | undefined;
export const serverEnv = () => {
	if (_cached) return _cached;
	_cached = createServerEnv();
	return _cached;
};
