import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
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
const cli = fs.readFileSync(binary);
for (const name of fs.readdirSync(path.join(demo, music))) {
	if (!name.endsWith(".mp3")) continue;
	const track = fs.readFileSync(path.join(demo, music, name));
	const resource = path.join(resources, music, name);
	const shared =
		fs.existsSync(resource) && fs.readFileSync(resource).equals(track);
	assert.notEqual(cli.includes(track), shared, `Expected one copy of ${name}`);
}

if (process.platform === "darwin") {
	const architectures = execFileSync("lipo", ["-archs", binary], {
		encoding: "utf8",
	});
	const host = process.arch === "arm64" ? "arm64" : "x86_64";
	if (!architectures.trim().split(/\s+/).includes(host)) process.exit(0);
}

const work = fs.mkdtempSync(path.join(tmpdir(), "cap-demo-"));
try {
	const shim = process.platform === "win32" ? binary : path.join(work, "cap");
	if (shim !== binary) fs.symlinkSync(binary, shim);
	execFileSync(
		shim,
		[
			"agents",
			"install",
			"--target",
			"codex",
			"--component",
			"skill",
			"--yes",
			"--format",
			"json",
		],
		{ env: { ...process.env, HOME: work, CODEX_HOME: work }, timeout: 30_000 },
	);
	const installed = path.join(work, "skills/cap-demo");
	for (const file of fs.readdirSync(demo, { recursive: true })) {
		const source = path.join(demo, file);
		if (!fs.statSync(source).isFile()) continue;
		assert.ok(
			fs
				.readFileSync(source)
				.equals(fs.readFileSync(path.join(installed, file))),
			file,
		);
	}
} finally {
	fs.rmSync(work, { recursive: true, force: true });
}
