import { type ComponentProps, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { CapPagination } from "@/app/(org)/dashboard/caps/components/CapPagination";

// next/link marks its anchors so the test can tell client navigation apart from
// a plain anchor, which reloads the whole dashboard on every page change.
vi.mock("next/link", () => ({
	default: ({ children, href, ...props }: ComponentProps<"a">) =>
		createElement("a", { "data-next-link": "true", href, ...props }, children),
}));

const links = (markup: string) => markup.match(/<a [^>]*>/g) ?? [];

describe("the dashboard's pagination", () => {
	it("navigates between pages with next/link", () => {
		const markup = renderToStaticMarkup(
			createElement(CapPagination, { currentPage: 2, totalPages: 5 }),
		);
		const anchors = links(markup);

		// Previous, 1, 2, 3, …, 5, Next
		expect(anchors.length).toBeGreaterThanOrEqual(4);
		for (const anchor of anchors) {
			expect(anchor).toContain('data-next-link="true"');
		}
	});

	it("keeps every page in the url it points at", () => {
		const markup = renderToStaticMarkup(
			createElement(CapPagination, {
				currentPage: 2,
				totalPages: 5,
				hrefForPage: (page: number) => `/dashboard/caps?page=${page}`,
			}),
		);

		expect(markup).toContain('href="/dashboard/caps?page=1"');
		expect(markup).toContain('href="/dashboard/caps?page=3"');
		expect(markup).toContain('aria-label="Go to next page"');
	});

	it("marks the current page for assistive tech", () => {
		const markup = renderToStaticMarkup(
			createElement(CapPagination, { currentPage: 3, totalPages: 5 }),
		);

		expect(markup).toContain('aria-current="page"');
	});
});
