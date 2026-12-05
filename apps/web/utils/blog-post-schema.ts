import { ogImageUrl } from "@/lib/og/url";
import { parseAuthors } from "@/utils/authors";
import type { BlogPost, PostMetadata } from "@/utils/blog";

const SITE_URL = "https://cap.so";

export const createBlogPostingSchema = (post: BlogPost) => {
	const { title, description, publishedAt, updatedAt, author, image } =
		post.metadata as Partial<PostMetadata>;
	const url = `${SITE_URL}/blog/${post.slug}`;
	const authors = parseAuthors(author ?? "").map(({ name }) => ({
		"@type": "Person",
		name,
	}));
	const imageUrl =
		image && image !== "/og.png"
			? `${SITE_URL}${image}`
			: title
				? `${SITE_URL}${ogImageUrl({ title, tag: "Blog" })}`
				: undefined;

	return {
		"@context": "https://schema.org",
		"@type": "BlogPosting",
		"@id": `${url}#article`,
		...(title && { headline: title }),
		...(description && { description }),
		...(publishedAt && { datePublished: publishedAt }),
		...(updatedAt && { dateModified: updatedAt }),
		...(authors.length > 0 && {
			author: authors.length === 1 ? authors[0] : authors,
		}),
		...(imageUrl && { image: imageUrl }),
		mainEntityOfPage: { "@type": "WebPage", "@id": url },
		url,
		publisher: {
			"@type": "Organization",
			"@id": `${SITE_URL}/#organization`,
			name: "Cap",
			url: SITE_URL,
		},
	};
};
