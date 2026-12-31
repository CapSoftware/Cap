import type { videos } from "@cap/database/schema";
import type { DbClient } from "@cap/web-backend";
import { User, Video } from "@cap/web-domain";
import { expect, it } from "vitest";
import { claimMobileManifest } from "@/lib/mobile-recording-manifest";

type Source = typeof videos.$inferSelect.source;

function recording(source: Source = { type: "desktopSegments" }) {
	const tx = {
		select: () => ({
			from: () => ({
				where: () => ({
					for: (lock: string) => {
						expect(lock).toBe("update");
						return [{ source }];
					},
				}),
			}),
		}),
		update: () => ({
			set: (values: { source: Source }) => ({
				where: () => {
					source = values.source;
				},
			}),
		}),
	};
	const db = {
		transaction: (run: (transaction: typeof tx) => Promise<string>) => run(tx),
	} as unknown as DbClient;
	return (manifest: string, existing?: string) =>
		claimMobileManifest(
			db,
			Video.VideoId.make("recording"),
			User.UserId.make("owner"),
			manifest,
			existing,
		);
}

const original = JSON.stringify({
	video_segments: [{ index: 1, duration: 2 }],
});
const changed = JSON.stringify({ video_segments: [{ index: 1, duration: 3 }] });

it("pins timings when two completions both read missing storage before the first job", async () => {
	const claim = recording();
	expect(await claim(original)).toBe("write");
	expect(await claim(changed)).toBe("conflict");
	expect(await claim(original)).toBe("write");
	expect(await claim(original, original)).toBe("existing");
});

it("protects an already playable manifest without a prior claim", async () => {
	const claim = recording();
	expect(await claim(changed, original)).toBe("conflict");
	expect(await claim(original, original)).toBe("existing");
});

it("skips storage writes if publication won the video lock", async () => {
	const claim = recording({ type: "desktopMP4" });
	expect(await claim(original)).toBe("published");
});
