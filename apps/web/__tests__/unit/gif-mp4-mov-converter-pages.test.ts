import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import sitemap from "@/app/sitemap";
import {
	CONVERSION_CONFIGS,
	getMimeType,
	parseFormats,
} from "@/components/tools/MediaFormatConverter";

const readApp = (path: string) =>
	readFileSync(join(process.cwd(), "app", path), "utf-8");

const pages = [
	{
		path: "gif-to-mp4",
		source: "gif",
		target: "mp4",
		inputType: "image/gif",
		outputType: "video/mp4",
	},
	{
		path: "mp4-to-mov",
		source: "mp4",
		target: "mov",
		inputType: "video/mp4",
		outputType: "video/quicktime",
	},
];

describe.each(pages)("$path converter", (page) => {
	const url = `https://cap.so/tools/convert/${page.path}`;
	const pageSource = readApp(`(site)/tools/convert/${page.path}/page.tsx`);

	it("is registered with the right formats", () => {
		const config = CONVERSION_CONFIGS[page.path];
		expect(config).toBeDefined();
		expect(config?.acceptType).toBe(page.inputType);
		expect(config?.outputType).toBe(page.outputType);
		expect(parseFormats(page.path)).toEqual({
			sourceFormat: page.source,
			targetFormat: page.target,
		});
		expect(getMimeType(page.source)).toBe(page.inputType);
	});

	it("renders the converter for its own path", () => {
		expect(pageSource).toContain(
			`<MediaFormatConverter initialConversionPath="${page.path}" />`,
		);
	});

	it("has its own canonical and Open Graph URL", () => {
		expect(pageSource).toContain(`canonical: "${url}"`);
		expect(pageSource).toContain(`url: "${url}"`);
		expect(pageSource).toContain("ogImageUrl(");
	});

	it("ships breadcrumb, FAQ and HowTo structured data", () => {
		expect(pageSource).toContain("createBreadcrumbSchema(");
		expect(pageSource).toContain(`url: "${url}"`);
		expect(pageSource).toContain('"@type": "FAQPage"');
		expect(pageSource).toContain('"@type": "HowTo"');
		expect(pageSource).toContain('"@type": "HowToStep"');
	});

	it("keeps em dashes out of the copy", () => {
		expect(pageSource).not.toContain("—");
	});

	it("is listed on the converters index and in the footer", () => {
		const href = `href: "/tools/convert/${page.path}"`;
		expect(readApp("(site)/tools/convert/page.tsx")).toContain(href);
		expect(readApp("(site)/Footer.tsx")).toContain(href);
	});

	it("is in the sitemap", async () => {
		const urls = (await sitemap()).map((entry) => entry.url);
		expect(urls).toContain(url);
	});
});
