import { ImageUploads } from "@cap/web-backend";
import type { ImageUpload } from "@cap/web-domain";
import { Effect } from "effect";

export function resolveImageUrlMap(
	keys: Iterable<ImageUpload.ImageUrlOrKey | null | undefined>,
	options?: { fallbackNullOnError?: boolean },
) {
	return Effect.gen(function* () {
		const uniqueKeys: ImageUpload.ImageUrlOrKey[] = [];
		const seen = new Set<ImageUpload.ImageUrlOrKey>();
		for (const key of keys) {
			if (key && !seen.has(key)) {
				seen.add(key);
				uniqueKeys.push(key);
			}
		}

		if (uniqueKeys.length === 0) {
			return new Map<ImageUpload.ImageUrlOrKey, ImageUpload.ImageUrl | null>();
		}

		const imageUploads = yield* ImageUploads;
		const entries = yield* Effect.forEach(
			uniqueKeys,
			(key) => {
				const resolved = imageUploads.resolveImageUrl(key);
				return (
					options?.fallbackNullOnError
						? resolved.pipe(Effect.catchAll(() => Effect.succeed(null)))
						: resolved
				).pipe(Effect.map((url) => [key, url] as const));
			},
			{ concurrency: 16 },
		);

		return new Map(entries);
	});
}
