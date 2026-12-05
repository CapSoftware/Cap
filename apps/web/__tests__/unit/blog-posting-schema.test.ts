import { describe, expect, it } from "vitest";
import { getBlogPosts } from "@/utils/blog";
import { createBlogPostingSchema } from "@/utils/blog-post-schema";

const findPost = (slug: string) => {
	const post = getBlogPosts().find((post) => post.slug === slug);
	if (!post) throw new Error(`Missing blog post: ${slug}`);
	return post;
};

describe("createBlogPostingSchema", () => {
	it("builds parseable BlogPosting JSON-LD for a real post", () => {
		const schema = JSON.parse(
			JSON.stringify(createBlogPostingSchema(findPost("cap-v06"))),
		);

		expect(schema["@type"]).toBe("BlogPosting");
		expect(schema.headline).toBe("Cap v0.6 is here");
		expect(schema.datePublished).toBe("2026-09-15");
		expect(schema).not.toHaveProperty("dateModified");
		expect(schema.author).toEqual({
			"@type": "Person",
			name: "Richie McIlroy",
		});
		expect(schema.image).toBe("https://cap.so/blog/cap-v06.jpg");
		expect(schema.mainEntityOfPage["@id"]).toBe("https://cap.so/blog/cap-v06");
		expect(schema.publisher).toEqual({
			"@type": "Organization",
			"@id": "https://cap.so/#organization",
			name: "Cap",
			url: "https://cap.so",
		});
	});

	it("lists every author on a post with more than one", () => {
		const schema = createBlogPostingSchema(
			findPost("september-23-outage-deep-dive"),
		);

		expect(schema.author).toEqual([
			{ "@type": "Person", name: "Richie McIlroy" },
			{ "@type": "Person", name: "Brendan Allan" },
		]);
	});

	it("adds dateModified only when the post has updatedAt", () => {
		const schema = createBlogPostingSchema(
			findPost("record-screen-mac-system-audio"),
		);

		expect(schema.datePublished).toBe("2025-04-22");
		expect(schema.dateModified).toBe("2026-06-26");
	});
});
