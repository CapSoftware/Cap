import { VIDEOS_KIND_LIST_INDEX, videos } from "@cap/database/schema";
import { and, eq } from "drizzle-orm";
import { getTableConfig, QueryBuilder } from "drizzle-orm/mysql-core";
import { describe, expect, it } from "vitest";
import { CAP_KINDS } from "@/lib/cap-kind";
import { capKindCondition, capKindIndexHint } from "@/lib/cap-kind-query";

const listQuery = (kind: (typeof CAP_KINDS)[number]) =>
	new QueryBuilder()
		.select({ id: videos.id })
		.from(videos, capKindIndexHint)
		.where(and(eq(videos.ownerId, "user-1" as never), capKindCondition(kind)))
		.toSQL();

describe("cap kind queries", () => {
	it("pins a kind list to an index the videos table defines", () => {
		const index = getTableConfig(videos).indexes.find(
			(each) => each.config.name === VIDEOS_KIND_LIST_INDEX,
		);

		expect(
			index?.config.columns.map((column) => "name" in column && column.name),
		).toEqual([
			"orgId",
			"ownerId",
			"folderId",
			"archivedAt",
			"isNote",
			"isScreenshot",
			"effectiveCreatedAt",
		]);
		expect(listQuery("videos").sql).toContain(
			`from \`videos\` FORCE INDEX (${VIDEOS_KIND_LIST_INDEX})`,
		);
	});

	it("filters every kind on both flags so each kind is one index range", () => {
		expect(
			Object.fromEntries(
				CAP_KINDS.map((kind) => [kind, listQuery(kind).params.slice(1)]),
			),
		).toEqual({
			videos: [false, false],
			images: [false, true],
			notes: [true, false],
		});
		for (const kind of CAP_KINDS)
			expect(listQuery(kind).sql).toContain(
				"`videos`.`isNote` = ? and `videos`.`isScreenshot` = ?",
			);
	});
});
