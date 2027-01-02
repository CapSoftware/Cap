import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	realpathSync,
	rmSync,
	utimesSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { seed } from "./seed-rust-target.mjs";

function write(root, files) {
	for (const [name, content] of Object.entries(files)) {
		const file = path.join(root, name);
		mkdirSync(path.dirname(file), { recursive: true });
		writeFileSync(file, content);
	}
}

const manifest = (name, rest = "") =>
	`[package]\nname = "${name}"\nversion = "0.1.0"\nedition = "2021"\n${rest}`;

function build(root) {
	const result = spawnSync("cargo", ["build", "--offline"], {
		cwd: root,
		encoding: "utf8",
		env: { ...process.env, CARGO_TERM_COLOR: "never" },
	});
	assert.equal(result.status, 0, result.stderr);
	return result.stderr;
}

const run = (root) =>
	execFileSync(path.join(root, "target/debug/app"), { encoding: "utf8" });

function checkout(root, name, message, dependency) {
	const directory = path.join(root, name);
	write(directory, {
		"Cargo.toml": manifest(
			"app",
			`[dependencies]\nlocal = { path = "local" }\nshared = { git = "file://${dependency}" }\n[workspace]\n`,
		),
		"src/main.rs":
			'fn main() { print!("{} {}", local::message(), shared::answer()); }',
		"local/Cargo.toml": manifest("local"),
		"local/build.rs":
			'fn main() { let cache = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("cache"); assert!(!cache.exists(), "OUT_DIR came from another checkout"); std::fs::write(cache, "").unwrap(); println!("cargo:rerun-if-changed=build.rs"); println!("cargo:rustc-env=ROOT={}", std::env::var("CARGO_MANIFEST_DIR").unwrap()); }',
		"local/src/lib.rs": `pub fn message() -> &'static str { concat!("${message} ", env!("ROOT")) }`,
	});
	return directory;
}

const canClone = (root) => {
	write(root, { probe: "x" });
	const flags = process.platform === "darwin" ? "-c" : "--reflink=always";
	return (
		spawnSync("cp", [flags, "probe", "probe-copy"], { cwd: root }).status === 0
	);
};

test("a seeded checkout reuses dependencies and compiles its own code", (t) => {
	const root = realpathSync(mkdtempSync(path.join(tmpdir(), "cap-seed-")));
	t.after(() => rmSync(root, { recursive: true, force: true }));
	if (!canClone(root))
		return t.skip("this filesystem has no copy-on-write clones");

	const dependency = path.join(root, "shared");
	write(dependency, {
		"Cargo.toml": manifest("shared"),
		"src/lib.rs": "pub fn answer() -> u32 { 42 }",
	});
	const git = (...args) => execFileSync("git", args, { cwd: dependency });
	git("init", "-q");
	git("add", ".");
	git(
		"-c",
		"user.name=Test",
		"-c",
		"user.email=test@example.com",
		"commit",
		"-qm",
		"shared",
	);

	const source = checkout(root, "source", "source", dependency);
	const fetched = spawnSync("cargo", ["generate-lockfile"], {
		cwd: source,
		encoding: "utf8",
	});
	assert.equal(fetched.status, 0, fetched.stderr);
	const destination = checkout(root, "destination", "destination", dependency);
	execFileSync("cp", ["Cargo.lock", "../destination/Cargo.lock"], {
		cwd: source,
	});
	build(source);

	// Older than the source's artifacts, so file times alone call them fresh.
	const old = new Date(Date.now() - 86_400_000);
	for (const file of [
		"src/main.rs",
		"local/src/lib.rs",
		"local/build.rs",
		"Cargo.toml",
		"local/Cargo.toml",
	])
		utimesSync(path.join(destination, file), old, old);

	assert.ok(seed(source, destination, ".").kept > 0);
	const log = build(destination);
	assert.doesNotMatch(log, /Compiling shared/);
	assert.match(log, /Compiling local/);
	assert.equal(
		run(destination),
		`destination ${path.join(destination, "local")} 42`,
	);
	assert.equal(run(source), `source ${path.join(source, "local")} 42`);

	assert.match(seed(source, destination, ".").skipped, /already has/);
	assert.ok(existsSync(path.join(destination, "target/debug/app")));
});
