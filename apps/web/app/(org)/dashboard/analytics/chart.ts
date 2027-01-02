type CountRow = { bucket: string; count: number };
type ViewRow = { bucket: string; views: number };

function indexSeries(rows: readonly (CountRow | ViewRow)[]) {
	const values = new Map<string, number>();
	let total = 0;
	for (const row of rows) {
		const value = "views" in row ? row.views : row.count;
		total += value;
		if (!values.has(row.bucket)) values.set(row.bucket, value);
	}
	return { values, total };
}

export function buildChart(
	buckets: readonly string[],
	caps: readonly CountRow[],
	views: readonly ViewRow[],
	comments: readonly CountRow[],
	reactions: readonly CountRow[],
) {
	const capSeries = indexSeries(caps);
	const viewSeries = indexSeries(views);
	const commentSeries = indexSeries(comments);
	const reactionSeries = indexSeries(reactions);
	return {
		counts: {
			caps: capSeries.total,
			views: viewSeries.total,
			comments: commentSeries.total,
			reactions: reactionSeries.total,
		},
		chart: buckets.map((bucket) => ({
			bucket,
			caps: capSeries.values.get(bucket) ?? 0,
			views: viewSeries.values.get(bucket) ?? 0,
			comments: commentSeries.values.get(bucket) ?? 0,
			reactions: reactionSeries.values.get(bucket) ?? 0,
		})),
	};
}
