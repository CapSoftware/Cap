// What a signed-out viewer downloads to watch an MP4 on /s/[videoId], read from
// the manifests of a finished build. Fails when it grows past the limits below.
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { gzipSync } from "node:zlib";

const LIMITS_KB = { js: 400, css: 57 };

const ROUTE = "/s/[videoId]";
// Only the MP4 player has this label, and it is split from the page's own files.
const PLAYER_MARKER = "Optimizing video";

const next = path.join(import.meta.dirname, "../.next");
const read = (file) => fs.readFileSync(path.join(next, file));
const json = (file) => JSON.parse(read(file).toString());
const clean = (file) =>
	decodeURI(file)
		.replace(/^\/?_next\//, "")
		.replace(/\?.*$/, "");

const sandbox = { globalThis: {} };
vm.runInNewContext(
	read(`server/app${ROUTE}/page_client-reference-manifest.js`).toString(),
	sandbox,
);
const [references] = Object.values(sandbox.globalThis.__RSC_MANIFEST);
const lazyParts = Object.values(
	json(`server/app${ROUTE}/page/react-loadable-manifest.json`),
);
const player = lazyParts.find(({ files }) =>
	files.some((file) => read(file).includes(PLAYER_MARKER)),
);
if (!player) {
	console.error(
		`No lazy part of ${ROUTE} contains "${PLAYER_MARKER}". If the player moved, update PLAYER_MARKER in this file.`,
	);
	process.exit(1);
}

const files = [
	...new Set(
		[
			...json("build-manifest.json").rootMainFiles,
			...Object.values(references.entryJSFiles).flat(),
			...Object.values(references.entryCSSFiles)
				.flat()
				.map((file) => file.path ?? file),
			...player.files,
		].map(clean),
	),
].map((file) => ({
	file,
	kind: path.extname(file).slice(1),
	kb: gzipSync(read(file), { level: 9 }).length / 1024,
}));

let failed = false;
for (const [kind, limit] of Object.entries(LIMITS_KB)) {
	const parts = files
		.filter((file) => file.kind === kind)
		.sort((a, b) => b.kb - a.kb);
	const total = parts.reduce((sum, { kb }) => sum + kb, 0);
	const over = total > limit;
	failed ||= over || parts.length === 0;
	console.log(
		`${over ? "OVER " : "ok   "}${kind}: ${total.toFixed(1)} KB gzip in ${parts.length} files, limit ${limit} KB`,
	);
	for (const { file, kb } of parts.slice(0, over ? undefined : 5))
		console.log(`     ${kb.toFixed(1).padStart(6)}  ${file}`);
}

if (failed) {
	console.error(
		"\nThe share page is the first thing most people see, so it has a size limit.\nLoad new code when it is needed (next/dynamic, import()) or, if every viewer needs it before the video plays, raise the limit in apps/web/scripts/share-page-size.mjs and say why in the pull request.",
	);
	process.exit(1);
}
