import type { ImageUpload } from "@cap/web-domain";

export interface SeenByViewer {
	id: string;
	name: string;
	image: ImageUpload.ImageUrl | null;
	seenAt: Date;
}

export const SEEN_BY_LIMIT = 24;
