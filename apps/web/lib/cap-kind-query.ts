import { VIDEOS_KIND_LIST_INDEX, videos } from "@cap/database/schema";
import { and, eq } from "drizzle-orm";
import type { CapKind } from "./cap-kind";

export const capKindCondition = (kind: CapKind) =>
	and(
		eq(videos.isNote, kind === "notes"),
		eq(videos.isScreenshot, kind === "images"),
	);

// Left to the optimizer, a kind list can be served from an index that is not
// in date order for that kind, which sorts or walks far more rows than a page.
export const capKindIndexHint = { forceIndex: VIDEOS_KIND_LIST_INDEX };
