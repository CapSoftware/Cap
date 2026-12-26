const LOOM_LINK_SLUG = /(?:^|-)([0-9a-f]{32})$/i;
const LOOM_LINK_PATH = /^\/(?:share|embed)\/([^/]+)\/?$/;

export const parseLoomLinkSlug = (slug: string) =>
	LOOM_LINK_SLUG.exec(slug)?.[1]?.toLowerCase() ?? null;

export const isLoomLinkPath = (path: string) => {
	const slug = LOOM_LINK_PATH.exec(path)?.[1];
	return slug !== undefined && parseLoomLinkSlug(slug) !== null;
};
