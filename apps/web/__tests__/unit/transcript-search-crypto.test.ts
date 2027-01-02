import { describe, expect, it, vi } from "vitest";
import { buildTranscriptSearchDocument } from "@/lib/transcript-search";

vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		NEXTAUTH_SECRET: "test-secret-with-enough-entropy",
	}),
}));

vi.mock("server-only", () => ({}));

const document = buildTranscriptSearchDocument(`WEBVTT

00:00:05.000 --> 00:00:09.000
The private acquisition closes on Friday
`);

describe("transcript search storage", () => {
	it("stores word tokens that contain none of the transcript's words", async () => {
		const { transcriptSearchTokenColumn } = await import(
			"@/lib/transcript-search-crypto"
		);
		const column = transcriptSearchTokenColumn("org-1", document.content);

		expect(column).toMatch(/^ ([0-9a-f]{8} ){6}$/);
		for (const word of ["private", "acquisition", "friday"])
			expect(column).not.toContain(word);
	});

	it("hashes a query word to the token stored for that word in the same organization only", async () => {
		const { transcriptSearchTokenColumn, transcriptSearchTokens } =
			await import("@/lib/transcript-search-crypto");
		const column = transcriptSearchTokenColumn("org-1", document.content);
		const [token] = transcriptSearchTokens("org-1", ["acquisition"]);
		const [otherOrganization] = transcriptSearchTokens("org-2", [
			"acquisition",
		]);
		const [missing] = transcriptSearchTokens("org-1", ["kubernetes"]);

		expect(column).toContain(` ${token} `);
		expect(column).not.toContain(` ${otherOrganization} `);
		expect(column).not.toContain(` ${missing} `);
	});

	it("seals the transcript so only the same organization and video can open it", async () => {
		const { openTranscriptSearchDocument, sealTranscriptSearchDocument } =
			await import("@/lib/transcript-search-crypto");
		const sealed = sealTranscriptSearchDocument(document, "org-1", "video-1");

		expect(sealed).not.toContain("acquisition");
		expect(openTranscriptSearchDocument(sealed, "org-1", "video-1")).toEqual(
			document,
		);
		expect(openTranscriptSearchDocument(sealed, "org-2", "video-1")).toBeNull();
		expect(openTranscriptSearchDocument(sealed, "org-1", "video-2")).toBeNull();
		const parts = sealed.split(".");
		const ciphertext = parts[3] ?? "";
		parts[3] = `${ciphertext.startsWith("A") ? "B" : "A"}${ciphertext.slice(1)}`;
		expect(
			openTranscriptSearchDocument(parts.join("."), "org-1", "video-1"),
		).toBeNull();
	});
});
