export type AnalyticsRange = "24h" | "7d" | "30d" | "lifetime";

export const NON_REACTION_COMMENT_TYPES = ["text", "video", "audio"] as const;

export interface BreakdownRow {
	name: string;
	subtitle?: string | null;
	views: number;
	percentage: number;
}

export interface OrgAnalyticsResponse {
	counts: {
		caps: number;
		views: number;
		comments: number;
		reactions: number;
	};
	chart: Array<{
		bucket: string;
		caps: number;
		views: number;
		comments: number;
		reactions: number;
	}>;
	breakdowns: {
		countries: BreakdownRow[];
		cities: BreakdownRow[];
		browsers: BreakdownRow[];
		operatingSystems: BreakdownRow[];
		devices: BreakdownRow[];
		topCaps: Array<BreakdownRow & { id: string }>;
	};
	capName?: string;
}
