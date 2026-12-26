import { execFileSync } from "node:child_process";
import {
	existsSync,
	mkdirSync,
	readdirSync,
	readFileSync,
	realpathSync,
	renameSync,
	rmSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const WORKSPACES = [".", "apps/desktop-gpui"];
// Fingerprints go first: Cargo writes one after its artifact, so every
// fingerprint copied from a target that is still building has its artifact.
const DIRECTORIES = [".fingerprint", "build", "deps"];

function localPackages(root) {
	const metadata = JSON.parse(
		execFileSync(
			"cargo",
			["metadata", "--format-version", "1", "--locked", "--offline"],
			{
				cwd: root,
				encoding: "utf8",
				maxBuffer: 1 << 30,
				stdio: ["ignore", "pipe", "inherit"],
			},
		),
	);
	return new Map(
		metadata.packages
			.filter((entry) => entry.source === null)
			.map((entry) => [entry.name, realpathSync(entry.manifest_path)]),
	);
}

function clone(source, destination) {
	const flags =
		process.platform === "darwin" ? ["-cRp"] : ["-a", "--reflink=always"];
	execFileSync("cp", [...flags, source, destination], {
		stdio: ["ignore", "ignore", "inherit"],
	});
}

const packageName = (unit) => unit.replace(/-[0-9a-f]{16}$/, "");

// Cargo moves OUT_DIR paths to the new target when it replays a build script,
// but not other paths, such as a link search path into the source checkout.
function packagesTiedToSource(profile, checkout) {
	const build = path.join(profile, "build");
	const tied = new Set();
	for (const unit of readdirSync(build)) {
		const output = path.join(build, unit, "output");
		const root = path.join(build, unit, "root-output");
		if (!existsSync(output)) continue;
		let text = readFileSync(output, "utf8");
		if (existsSync(root))
			text = text.replaceAll(readFileSync(root, "utf8"), "");
		if (text.includes(`${checkout}${path.sep}`)) tied.add(packageName(unit));
	}
	return tied;
}

export function seed(source, destination, workspace) {
	const from = path.join(source, workspace, "target/debug");
	const to = path.join(destination, workspace, "target/debug");
	if (!DIRECTORIES.every((name) => existsSync(path.join(from, name))))
		return { workspace, skipped: "the source has no debug build" };
	if (existsSync(to))
		return { workspace, skipped: "this checkout already has a debug build" };

	const theirs = localPackages(path.join(source, workspace));
	const ours = localPackages(path.join(destination, workspace));
	const stale = new Set(
		[...theirs.keys(), ...ours.keys()].filter(
			(name) => theirs.get(name) !== ours.get(name),
		),
	);

	const staging = `${to}.seed-${process.pid}`;
	mkdirSync(staging, { recursive: true });
	try {
		for (const name of DIRECTORIES)
			clone(path.join(from, name), path.join(staging, name));
		for (const name of packagesTiedToSource(staging, source)) stale.add(name);
		// Cargo compares a local crate's file times with the copied artifact and
		// would link the source checkout's code when this checkout is older.
		// Their build scripts also start clean, because some leave files that only
		// work at the old path, such as a Swift module cache.
		let kept = 0;
		for (const name of [".fingerprint", "build"]) {
			for (const unit of readdirSync(path.join(staging, name))) {
				if (stale.has(packageName(unit)))
					rmSync(path.join(staging, name, unit), { recursive: true });
				else if (name === ".fingerprint") kept += 1;
			}
		}
		renameSync(staging, to);
		return { workspace, kept };
	} catch (error) {
		rmSync(staging, { recursive: true, force: true });
		throw error;
	}
}

if (process.argv[1] && realpathSync(process.argv[1]) === import.meta.filename) {
	const destination = realpathSync(
		path.join(path.dirname(fileURLToPath(import.meta.url)), ".."),
	);
	const argument = process.argv[2];
	if (!argument) {
		console.error("Usage: node scripts/seed-rust-target.mjs <built checkout>");
		process.exit(2);
	}
	const source = realpathSync(argument);
	if (source === destination) {
		console.error("The source must be another checkout.");
		process.exit(2);
	}
	for (const workspace of WORKSPACES) {
		const result = seed(source, destination, workspace);
		console.log(
			result.skipped
				? `${workspace}: skipped, ${result.skipped}`
				: `${workspace}: ${result.kept} compiled dependency units ready`,
		);
	}
}
