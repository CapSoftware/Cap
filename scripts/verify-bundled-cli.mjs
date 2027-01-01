import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const binary = path.resolve(process.argv[2]);
const resources = path.resolve(process.argv[3]);
const demo = fileURLToPath(
	new URL("../apps/cli/skill/cap-demo/", import.meta.url),
);
const music = "assets/music";
const editor = fileURLToPath(new URL("../apps/desktop-gpui/", import.meta.url));
const hash = (file) =>
	createHash("sha256").update(fs.readFileSync(file)).digest("hex");
for (const name of fs.readdirSync(path.join(editor, music))) {
	if (!name.endsWith(".mp3")) continue;
	assert.equal(
		hash(path.join(resources, music, name)),
		hash(path.join(editor, music, name)),
		name,
	);
}

const cli = fs.readFileSync(binary);
for (const name of fs.readdirSync(path.join(demo, music))) {
	if (!name.endsWith(".mp3")) continue;
	assert.ok(
		cli.includes(fs.readFileSync(path.join(demo, music, name))),
		`Missing embedded track: ${name}`,
	);
}

if (process.platform === "darwin") {
	const architectures = execFileSync("lipo", ["-archs", binary], {
		encoding: "utf8",
	});
	const host = process.arch === "arm64" ? "arm64" : "x86_64";
	if (!architectures.trim().split(/\s+/).includes(host)) {
		console.log(
			`Music verified. Skipping CLI execution on ${host} for ${architectures.trim()}.`,
		);
		process.exit(0);
	}
}

const work = fs.mkdtempSync(path.join(tmpdir(), "cap-demo-"));
try {
	const shim = process.platform === "win32" ? binary : path.join(work, "cap");
	if (shim !== binary) fs.symlinkSync(binary, shim);
	const codex = path.join(work, ".codex");
	const install = (...args) =>
		JSON.parse(
			execFileSync(
				shim,
				[
					"agents",
					"install",
					"--target",
					"codex",
					"--component",
					"all",
					"--yes",
					"--format",
					"json",
					...args,
				],
				{
					env: {
						...process.env,
						HOME: work,
						USERPROFILE: work,
						CODEX_HOME: codex,
						CAP_DISABLE_STORED_AUTH: "1",
					},
					encoding: "utf8",
					timeout: 30_000,
				},
			),
		);
	const preview = install("--dry-run");
	assert.equal(preview.dryRun, true);
	assert.equal(preview.applied, false);
	assert.equal(fs.existsSync(codex), false);
	assert.equal(install().applied, true);
	assert.ok(fs.statSync(path.join(codex, "config.toml")).isFile());
	const installed = path.join(codex, "skills/cap-demo");
	for (const file of fs.readdirSync(demo, { recursive: true })) {
		const source = path.join(demo, file);
		if (!fs.statSync(source).isFile()) continue;
		assert.equal(hash(path.join(installed, file)), hash(source), file);
	}
	console.log(
		"Verified music, CLI preview, offline demo installation and MCP setup.",
	);
} finally {
	fs.rmSync(work, { recursive: true, force: true });
}
