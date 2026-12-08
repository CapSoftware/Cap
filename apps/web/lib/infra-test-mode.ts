import type { DeveloperKeyMode } from "@cap/database/types";

export const INFRA_TEST_VIDEOS_PER_DAY = 10;
export const INFRA_TEST_VIDEO_WINDOW_MS = 24 * 60 * 60 * 1000;
export const INFRA_TEST_VIDEO_MAX_DURATION_SECONDS = 2 * 60;
// Containers round a clip's length, so a two minute recording can measure a
// fraction over two minutes.
export const INFRA_TEST_VIDEO_DURATION_TOLERANCE_SECONDS = 0.5;
export const INFRA_TEST_VIDEO_LADDER_TIER = "720p" as const;
export const INFRA_TEST_VIDEO_LIFETIME_MS = 24 * 60 * 60 * 1000;
export const INFRA_TEST_TRANSCRIPTS_PER_VIDEO = 2;

export const developerVideoLadderCeiling = (video: { test: boolean }) =>
	video.test ? INFRA_TEST_VIDEO_LADDER_TIER : undefined;

export type DeveloperKeyType = "public" | "secret";

export const DEVELOPER_KEY_PREFIXES: Record<
	DeveloperKeyMode,
	Record<DeveloperKeyType, string>
> = {
	live: { public: "cpk_", secret: "csk_" },
	test: { public: "cpk_test_", secret: "csk_test_" },
};

// Live keys are the prefix plus lowercase letters and digits, so no live key
// can begin with a test prefix.
export function developerKeyMode(credential: string): DeveloperKeyMode {
	return credential.startsWith(DEVELOPER_KEY_PREFIXES.test.secret) ||
		credential.startsWith(DEVELOPER_KEY_PREFIXES.test.public)
		? "test"
		: "live";
}

export const isTestKeyMode = (mode: DeveloperKeyMode) => mode === "test";

export function testVideoTooLongMessage(seconds: number) {
	return `Test videos can be at most ${INFRA_TEST_VIDEO_MAX_DURATION_SECONDS / 60} minutes long, and this one is ${formatSeconds(seconds)}. Trim it, or upload it with a live key once the app has credit.`;
}

export const TEST_VIDEO_TOO_LONG_CODE = "test_video_too_long";
export const TEST_VIDEO_LIMIT_CODE = "test_video_limit";

export const TEST_VIDEO_LIMIT_MESSAGE = `Test keys can create ${INFRA_TEST_VIDEOS_PER_DAY} videos in any 24 hours across all of your apps. Wait for older test videos to age out, or use a live key with credit.`;

export const TEST_TRANSCRIPT_SOURCE_MESSAGE =
	"Test keys can only transcribe test videos. Send the videoId of a video created with a test key, or use a live key to transcribe files and URLs.";

export const TEST_TRANSCRIPT_LIMIT_MESSAGE = `A test video can be transcribed ${INFRA_TEST_TRANSCRIPTS_PER_VIDEO} times. Fetch an earlier transcript of it instead, or use a live key with credit.`;

export const TEST_VIDEO_NOTE = `Test videos are free, at most ${INFRA_TEST_VIDEO_MAX_DURATION_SECONDS / 60} minutes long, play at up to 720p and are deleted 24 hours after they are created.`;

function formatSeconds(seconds: number) {
	const whole = Math.ceil(seconds);
	const minutes = Math.floor(whole / 60);
	const rest = whole % 60;
	return `${minutes}:${String(rest).padStart(2, "0")}`;
}

export function testVideoIsTooLong(seconds: number | null | undefined) {
	return (
		typeof seconds === "number" &&
		Number.isFinite(seconds) &&
		seconds >
			INFRA_TEST_VIDEO_MAX_DURATION_SECONDS +
				INFRA_TEST_VIDEO_DURATION_TOLERANCE_SECONDS
	);
}
