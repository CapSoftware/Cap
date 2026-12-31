import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

const appDir = join(process.cwd(), "app");

function readPage(routePath: string): string {
	return readFileSync(join(appDir, routePath), "utf-8");
}

const expectedCanonicals: Array<{ file: string; canonical: string }> = [
	{
		file: "(site)/(seo)/best-screen-recorder/page.tsx",
		canonical: "https://cap.so/best-screen-recorder",
	},
	{
		file: "(site)/(seo)/screen-recorder/page.tsx",
		canonical: "https://cap.so/screen-recorder",
	},
	{
		file: "(site)/(seo)/free-screen-recorder/page.tsx",
		canonical: "https://cap.so/free-screen-recorder",
	},
	{
		file: "(site)/(seo)/loom-alternative/page.tsx",
		canonical: "https://cap.so/loom-alternative",
	},
	{
		file: "(site)/(seo)/screen-recorder-mac/page.tsx",
		canonical: "https://cap.so/screen-recorder-mac",
	},
	{
		file: "(site)/(seo)/screen-recorder-windows/page.tsx",
		canonical: "https://cap.so/screen-recorder-windows",
	},
	{
		file: "(site)/(seo)/screen-recording/page.tsx",
		canonical: "https://cap.so/screen-recording",
	},
	{
		file: "(site)/(seo)/screen-recording-software/page.tsx",
		canonical: "https://cap.so/screen-recording-software",
	},
	{
		file: "(site)/(seo)/solutions/agencies/page.tsx",
		canonical: "https://cap.so/solutions/agencies",
	},
	{
		file: "(site)/(seo)/solutions/daily-standup-software/page.tsx",
		canonical: "https://cap.so/solutions/daily-standup-software",
	},
	{
		file: "(site)/(seo)/solutions/employee-onboarding-platform/page.tsx",
		canonical: "https://cap.so/solutions/employee-onboarding-platform",
	},
	{
		file: "(site)/(seo)/solutions/online-classroom-tools/page.tsx",
		canonical: "https://cap.so/solutions/online-classroom-tools",
	},
	{
		file: "(site)/(seo)/solutions/remote-team-collaboration/page.tsx",
		canonical: "https://cap.so/solutions/remote-team-collaboration",
	},
	{
		file: "(site)/tools/page.tsx",
		canonical: "https://cap.so/tools",
	},
	{
		file: "(site)/tools/convert/page.tsx",
		canonical: "https://cap.so/tools/convert",
	},
	{
		file: "(site)/tools/trim/metadata.ts",
		canonical: "https://cap.so/tools/trim",
	},
	{
		file: "(site)/tools/video-speed-controller/page.tsx",
		canonical: "https://cap.so/tools/video-speed-controller",
	},
	{
		file: "(site)/tools/video-compressor/page.tsx",
		canonical: "https://cap.so/tools/video-compressor",
	},
	{
		file: "(site)/tools/convert/webm-to-mp4/page.tsx",
		canonical: "https://cap.so/tools/convert/webm-to-mp4",
	},
	{
		file: "(site)/tools/convert/avi-to-mp4/page.tsx",
		canonical: "https://cap.so/tools/convert/avi-to-mp4",
	},
	{
		file: "(site)/tools/convert/mkv-to-mp4/page.tsx",
		canonical: "https://cap.so/tools/convert/mkv-to-mp4",
	},
	{
		file: "(site)/tools/convert/mov-to-mp4/page.tsx",
		canonical: "https://cap.so/tools/convert/mov-to-mp4",
	},
	{
		file: "(site)/tools/convert/mp4-to-gif/page.tsx",
		canonical: "https://cap.so/tools/convert/mp4-to-gif",
	},
	{
		file: "(site)/tools/convert/gif-to-mp4/page.tsx",
		canonical: "https://cap.so/tools/convert/gif-to-mp4",
	},
	{
		file: "(site)/tools/convert/mp4-to-mov/page.tsx",
		canonical: "https://cap.so/tools/convert/mp4-to-mov",
	},
	{
		file: "(site)/tools/convert/mp4-to-mp3/page.tsx",
		canonical: "https://cap.so/tools/convert/mp4-to-mp3",
	},
	{
		file: "(site)/tools/convert/mp4-to-webm/page.tsx",
		canonical: "https://cap.so/tools/convert/mp4-to-webm",
	},
	{
		file: "(site)/(seo)/hipaa-compliant-screen-recording/page.tsx",
		canonical: "https://cap.so/hipaa-compliant-screen-recording",
	},
	{
		file: "(site)/(seo)/google-chrome-screen-recorder/page.tsx",
		canonical: "https://cap.so/google-chrome-screen-recorder",
	},
	{
		file: "(site)/deactivate-license/page.tsx",
		canonical: "https://cap.so/deactivate-license",
	},
];

describe("Canonical URLs", () => {
	for (const { file, canonical } of expectedCanonicals) {
		it(`${file} contains canonical "${canonical}"`, () => {
			const content = readPage(file);
			// Pages either declare the absolute canonical directly or pass the
			// relative path to buildMarketingMetadata (resolved against
			// metadataBase at runtime — same output).
			const relativePath = canonical.replace("https://cap.so", "");
			const hasCanonical =
				content.includes(`canonical: "${canonical}"`) ||
				content.includes(`path: "${relativePath}"`);
			expect(hasCanonical).toBe(true);
		});
	}

	it("dynamic [conversionPath] route generates canonical from path param", () => {
		const content = readPage("(site)/tools/convert/[conversionPath]/page.tsx");
		expect(content).toContain(
			`canonical: \`https://cap.so/tools/convert/\${conversionPath}\``,
		);
	});

	it("blog post routes generate canonical from the post slug", () => {
		const metadata = readFileSync(
			join(process.cwd(), "utils/blog-post-metadata.ts"),
			"utf-8",
		);
		expect(metadata).toContain(
			`canonical: \`https://cap.so/blog/\${post.slug}\``,
		);
		for (const route of [
			"(site)/blog/[slug]/page.tsx",
			"(infra-post)/blog/introducing-cap-infra/page.tsx",
		]) {
			expect(readPage(route)).toContain("blogPostMetadata(");
		}
	});

	it("dynamic docs route generates canonical from the slug, with /docs as the docs home", () => {
		const content = readPage("(docs)/docs/[[...slug]]/page.tsx");
		expect(content).toContain(
			`const docPath = isDocsHome ? "/docs" : \`/docs/\${slug}\`;`,
		);
		expect(content).toContain(`canonical: \`https://cap.so\${docPath}\``);
	});
});
