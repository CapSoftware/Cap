import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { compileMDX } from "next-mdx-remote/rsc";
import { describe, expect, it } from "vitest";
import { developerOpenApiSpec } from "@/lib/developer-openapi";
import { INFRA_DOC_SLUGS } from "@/lib/infra-markdown";
import { extractHeadings, getDocBySlug } from "@/utils/docs";
import { docsConfig } from "../../app/(docs)/docs/docs-config";

const EXAMPLE_DIR = path.join(process.cwd(), "../../examples/infra-nextjs");
const page = getDocBySlug("api/nextjs");
const content = page?.content ?? "";

const exampleFiles = () =>
	execFileSync(
		"git",
		["ls-files", "--cached", "--others", "--exclude-standard", "-z", "."],
		{ cwd: EXAMPLE_DIR, encoding: "utf8" },
	)
		.split("\0")
		.filter(Boolean)
		.map((file) => path.join(EXAMPLE_DIR, file));

const readExample = (file: string) =>
	fs.readFileSync(path.join(EXAMPLE_DIR, file), "utf8");

describe("the Next.js example page", () => {
	it("sits in the API sidebar and the Infra Markdown, and Get Started links to it", () => {
		const group = docsConfig.sidebar.find(
			(section) => section.title === "API & Developers",
		);
		expect(group?.items).toContainEqual({
			title: "Next.js Example",
			slug: "api/nextjs",
		});
		expect(INFRA_DOC_SLUGS).toContain("api/nextjs");
		expect(page?.metadata.summary).toBeTruthy();
		expect(getDocBySlug("api/get-started")?.content).toContain(
			"](/docs/api/nextjs)",
		);
	});

	it("compiles as MDX and links only to pages and headings that exist", async () => {
		await expect(
			compileMDX({ source: content, components: {} }),
		).resolves.toBeDefined();

		const links = [
			...content.matchAll(/\]\(\/docs\/([^#)\s]+)(?:#([\w-]+))?\)/g),
		];
		expect(links.length).toBeGreaterThan(5);
		for (const [, slug, anchor] of links) {
			const target = getDocBySlug(slug ?? "");
			expect(target, `missing page ${slug}`).toBeDefined();
			if (!anchor) continue;
			expect(
				extractHeadings(target?.content ?? "").map((heading) => heading.slug),
				`${slug}#${anchor}`,
			).toContain(anchor);
		}
	});

	it("quotes the example's routes exactly as they are in the repo", () => {
		const blocks = [...content.matchAll(/^```ts\n([\s\S]*?)\n```$/gm)].map(
			(match) => match[1] ?? "",
		);
		expect(blocks).toEqual([
			readExample("app/api/uploads/route.ts").trimEnd(),
			readExample("app/api/webhooks/cap/route.ts").trimEnd(),
		]);
	});

	it("names env vars the example reads and a deploy link to the example folder", () => {
		const sources = exampleFiles()
			.filter((file) => /\.(ts|tsx|mjs)$/.test(file))
			.map((file) => fs.readFileSync(file, "utf8"))
			.join("\n");
		for (const name of ["CAP_SECRET_KEY", "CAP_WEBHOOK_SECRET"]) {
			expect(sources).toContain(`process.env.${name}`);
			expect(content).toContain(`\`${name}\``);
			expect(readExample(".env.example")).toContain(`${name}=`);
		}
		expect(sources).not.toContain("NEXT_PUBLIC_");

		const repoUrl = encodeURIComponent(
			"https://github.com/CapSoftware/Cap/tree/main/examples/infra-nextjs",
		);
		for (const text of [content, readExample("README.md")]) {
			expect(text).toContain(
				`https://vercel.com/new/clone?repository-url=${repoUrl}&`,
			);
			expect(text).toContain("env=CAP_SECRET_KEY&");
		}
	});

	it("calls only paths the API serves", () => {
		const served = Object.keys(developerOpenApiSpec("https://cap.so").paths);
		const matches = (apiPath: string) =>
			served.some((pattern) =>
				new RegExp(`^${pattern.replace(/\{[^}]+\}/g, "[^/]+")}$`).test(apiPath),
			);

		const sources = exampleFiles()
			.filter((file) => /\.(ts|tsx|mjs)$/.test(file))
			.map((file) => fs.readFileSync(file, "utf8"))
			.join("\n");
		expect(readExample("lib/cap.ts")).toContain("/api/developer/v1${path}");
		const called = [
			...sources.matchAll(
				/(?:["`]|\/api\/developer\/v1)(\/(?:uploads|videos|webhooks)[^"`?\s]*)/g,
			),
		].map(
			(match) =>
				`/api/developer/v1${(match[1] ?? "").replace(/(\$\{[^}]+\})+/g, "x")}`,
		);
		expect(sources).toContain('videoPath(videoId, userId, "/status")');
		called.push("/api/developer/v1/videos/x/status");
		expect(new Set(called)).toEqual(
			new Set([
				"/api/developer/v1/uploads",
				"/api/developer/v1/uploads/x/token",
				"/api/developer/v1/videos",
				"/api/developer/v1/videos/x",
				"/api/developer/v1/videos/x/status",
				"/api/developer/v1/webhooks",
			]),
		);
		for (const apiPath of called) expect(matches(apiPath), apiPath).toBe(true);

		const upload = readExample("lib/upload.ts");
		for (const step of ["initiate", "presign-part", "complete"]) {
			expect(matches(`/api/developer/sdk/v1/upload/multipart/${step}`)).toBe(
				true,
			);
			expect(upload).toContain(`"${step}"`);
		}
	});

	it("commits no keys, secrets or tokens", () => {
		for (const file of exampleFiles()) {
			const text = fs.readFileSync(file, "utf8");
			const found =
				text.match(/\b(?:csk|cpk|cut|cws)_[A-Za-z0-9._-]{12,}/g) ?? [];
			expect(
				found.filter(
					(value) =>
						!/^(csk_test_your_test_key|cws_your_signing_secret)$/.test(value),
				),
				file,
			).toEqual([]);
		}
	});
});
