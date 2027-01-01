import { afterEach, describe, expect, it, vi } from "vitest";
import type { ChangelogEntry } from "@/utils/changelog";
import type { Doc } from "@/utils/docs";

vi.mock("server-only", () => ({}));

const entry = (
	overrides: Partial<ChangelogEntry> & { version?: string; date: string },
): ChangelogEntry => ({
	platform: overrides.platform ?? "desktop",
	slug: overrides.slug ?? overrides.date,
	metadata: {
		title: overrides.metadata?.title ?? `Release ${overrides.version ?? ""}`,
		publishedAt: overrides.date,
		version: overrides.version,
	},
	intro: overrides.intro ?? `Intro for ${overrides.version ?? overrides.date}`,
	details: overrides.details ?? "",
});

const doc = (slug: string, title: string, content: string): Doc => ({
	slug,
	metadata: { title, summary: "" },
	content,
});

const changelog: ChangelogEntry[] = [
	entry({
		version: "0.9.3",
		date: "2026-11-11",
		details:
			"## Features\n\n- **Edit by transcript** - Delete words to cut the video.\n- **Voice EQ** - Shape your microphone tone.\n\n## Fixes\n\n- **Linux** - Linux audio no longer drops.",
	}),
	entry({
		platform: "web",
		date: "2026-11-05",
		details: "- **Share page** - Faster share page on Linux browsers.",
	}),
	entry({
		version: "0.9.2",
		date: "2026-10-28",
		details: "- **Turbo export** - MP4 exports up to 2.8x faster.",
	}),
	entry({
		version: "0.9.1",
		date: "2026-10-20",
		details: "- **Native app** - The native app replaces the old one.",
	}),
	entry({
		version: "0.9.0",
		date: "2026-08-31",
		details: "- **Old feature** - Something from a while ago.",
	}),
];

const docs: Doc[] = [
	doc(
		"installation",
		"Install Cap",
		"Cap ships for macOS, Windows and Linux. The Linux build is a Debian package.",
	),
	doc("sharing/comments", "Comments", "Viewers can leave comments."),
];

describe("buildMessengerKnowledge", () => {
	it("always lists the three newest desktop releases with their highlights", async () => {
		const { buildMessengerKnowledge } = await import(
			"@/lib/messenger/knowledge"
		);

		const knowledge = buildMessengerKnowledge("hello", { docs, changelog });

		expect(knowledge).toContain("LATEST DESKTOP RELEASES");
		expect(knowledge).toContain("Cap Desktop 0.9.3, released 2026-11-11");
		expect(knowledge).toContain(
			"Highlights: Edit by transcript, Voice EQ, Linux.",
		);
		expect(knowledge).toContain("Cap Desktop 0.9.1");
		expect(knowledge).not.toContain("Cap Desktop 0.9.0");
		expect(knowledge.indexOf("0.9.3")).toBeLessThan(knowledge.indexOf("0.9.2"));
	});

	it("adds the release notes and docs pages that match the question", async () => {
		const { buildMessengerKnowledge } = await import(
			"@/lib/messenger/knowledge"
		);

		const knowledge = buildMessengerKnowledge("Does it work on Linux?", {
			docs,
			changelog,
		});

		expect(knowledge).toContain("RELEASE NOTES MATCHING THIS QUESTION");
		expect(knowledge).toContain(
			"- (Cap Desktop 0.9.3, released 2026-11-11) **Linux** - Linux audio no longer drops.",
		);
		expect(knowledge).toContain(
			"- (Cap web app, released 2026-11-05) **Share page**",
		);
		expect(knowledge).toContain("DOCS PAGES MATCHING THIS QUESTION");
		expect(knowledge).toContain(
			"Install Cap (https://cap.so/docs/installation)",
		);
		expect(knowledge).not.toContain("https://cap.so/docs/sharing/comments");
		expect(knowledge).not.toContain("Old feature");
	});

	it("keeps only the newest releases when nothing matches the question", async () => {
		const { buildMessengerKnowledge } = await import(
			"@/lib/messenger/knowledge"
		);

		const knowledge = buildMessengerKnowledge("zzzz qqqq", {
			docs,
			changelog,
		});

		expect(knowledge).toContain("LATEST DESKTOP RELEASES");
		expect(knowledge).not.toContain("MATCHING THIS QUESTION");
	});

	it("returns nothing without docs or release notes", async () => {
		const { buildMessengerKnowledge } = await import(
			"@/lib/messenger/knowledge"
		);

		expect(
			buildMessengerKnowledge("Does it work on Linux?", {
				docs: [],
				changelog: [],
			}),
		).toBe("");
	});

	it("ranks the page about the topic above pages full of common words", async () => {
		const { buildMessengerKnowledge } = await import(
			"@/lib/messenger/knowledge"
		);
		const wordyDocs = [
			doc(
				"api/rest-api",
				"REST API",
				"Requests work with any client. ".repeat(20),
			),
			doc(
				"agents/workflows",
				"Agent workflows",
				"Workflows work in the background. ".repeat(20),
			),
			...docs,
		];

		const knowledge = buildMessengerKnowledge(
			"Does Cap work on Linux? I need help",
			{ docs: wordyDocs, changelog: [] },
		);

		expect(knowledge).toContain(
			"Install Cap (https://cap.so/docs/installation)",
		);
		expect(knowledge).not.toContain("https://cap.so/docs/api/rest-api");
	});

	it("stays within its size budget and keeps the docs when notes overflow", async () => {
		const { buildMessengerKnowledge, MESSENGER_KNOWLEDGE_MAX_CHARS } =
			await import("@/lib/messenger/knowledge");
		const longDocs = Array.from({ length: 5 }, (_, index) =>
			doc(`linux-${index}`, `Linux ${index}`, "linux ".repeat(2000)),
		);
		const longChangelog = Array.from({ length: 20 }, (_, index) =>
			entry({
				version: `0.${index}.0`,
				date: `2026-01-${String(28 - index).padStart(2, "0")}`,
				intro: "x".repeat(2000),
				details: Array.from(
					{ length: 30 },
					(_, line) => `- **Linux ${line}** - ${"linux ".repeat(100)}`,
				).join("\n"),
			}),
		);

		const knowledge = buildMessengerKnowledge("linux", {
			docs: longDocs,
			changelog: longChangelog,
		});

		expect(MESSENGER_KNOWLEDGE_MAX_CHARS).toBeLessThanOrEqual(12600);
		expect(knowledge.length).toBeLessThanOrEqual(MESSENGER_KNOWLEDGE_MAX_CHARS);
		expect(knowledge).toContain("LATEST DESKTOP RELEASES");
		expect(knowledge).toContain("DOCS PAGES MATCHING THIS QUESTION");
		expect(knowledge).toContain("RELEASE NOTES MATCHING THIS QUESTION");
	});
});

describe("getMessengerKnowledgeSources", () => {
	afterEach(() => {
		vi.doUnmock("@/utils/changelog");
		vi.resetModules();
	});

	it("reads the docs and release notes shipped with the site", async () => {
		const { getMessengerKnowledgeSources, buildMessengerKnowledge } =
			await import("@/lib/messenger/knowledge");
		const { getChangelogEntries } = await import("@/utils/changelog");

		const sources = getMessengerKnowledgeSources();
		const newestDesktop = getChangelogEntries().find(
			(item) => item.platform === "desktop" && item.metadata.version,
		);

		expect(sources.docs.length).toBeGreaterThan(10);
		expect(sources.changelog.length).toBeGreaterThan(10);
		expect(newestDesktop?.metadata.version).toBeTruthy();

		const knowledge = buildMessengerKnowledge(
			"Does Cap work on Linux?",
			sources,
		);
		expect(knowledge).toContain(
			`Cap Desktop ${newestDesktop?.metadata.version}`,
		);
		expect(knowledge).toContain("https://cap.so/docs/installation");
	});

	it("falls back to empty release notes when they cannot be read", async () => {
		vi.resetModules();
		vi.doMock("@/utils/changelog", () => ({
			getChangelogEntries: () => {
				throw new Error("missing content");
			},
		}));
		const { getMessengerKnowledgeSources } = await import(
			"@/lib/messenger/knowledge"
		);

		const sources = getMessengerKnowledgeSources();

		expect(sources.changelog).toEqual([]);
		expect(sources.docs.length).toBeGreaterThan(10);
	});
});
