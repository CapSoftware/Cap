import { execFileSync } from "node:child_process";
import {
	existsSync,
	lstatSync,
	readdirSync,
	realpathSync,
	rmSync,
} from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

const TARGETS = ["target", "apps/desktop-gpui/target"];
// `target/native-deps` holds what scripts/setup.js downloaded, and other
// checkouts may link to it.
const CARGO_OUTPUT = ["debug", "release", "ci-verify", "perf-verify"];
const DAY = 86_400_000;

export function worktrees(repository) {
	return execFileSync("git", ["worktree", "list", "--porcelain", "-z"], {
		cwd: repository,
		encoding: "utf8",
	})
		.split("\0\0")
		.map((entry) => entry.split("\0"))
		.filter(([first]) => first?.startsWith("worktree "))
		.map((lines) => ({
			directory: lines[0].slice("worktree ".length),
			locked: lines.some((line) => /^locked\b/.test(line)),
		}))
		.filter(({ directory }) => existsSync(directory));
}

function isDirectory(directory) {
	const stats = lstatSync(directory, { throwIfNoEntry: false });
	return Boolean(stats?.isDirectory());
}

export function buildOutputs(worktree) {
	return TARGETS.map((target) => path.join(worktree, target))
		.filter(isDirectory)
		.flatMap((target) => [
			...CARGO_OUTPUT.map((name) => path.join(target, name)),
			...readdirSync(target)
				.filter((name) => /^[a-z0-9_]+-[a-z0-9]+-[a-z0-9-]+$/.test(name))
				.flatMap((triple) =>
					CARGO_OUTPUT.map((name) => path.join(target, triple, name)),
				),
		])
		.filter(isDirectory);
}

// Cargo touches these on every build, including one that compiles nothing.
export function lastBuilt(outputs) {
	return Math.max(
		...outputs.flatMap((output) =>
			["", ".cargo-lock", ".fingerprint", "deps", "incremental"].map(
				(name) =>
					lstatSync(path.join(output, name), { throwIfNoEntry: false })
						?.mtimeMs ?? 0,
			),
		),
	);
}

function size(directories) {
	return execFileSync("du", ["-sk", ...directories], { encoding: "utf8" })
		.trim()
		.split("\n")
		.reduce((total, line) => total + Number.parseInt(line, 10), 0);
}

function inUse(directory) {
	try {
		return execFileSync("lsof", ["-t", "+D", directory], {
			encoding: "utf8",
			stdio: ["ignore", "pipe", "ignore"],
		}).trim();
	} catch (error) {
		// lsof exits 1 both when nothing is open and when it cannot read a path.
		if (error.status === 1) return error.stdout.trim();
		throw error;
	}
}

export function plan(repository, idleDays, now = Date.now()) {
	const current = realpathSync(repository);
	return worktrees(repository).flatMap(({ directory, locked }) => {
		const outputs = buildOutputs(directory);
		if (outputs.length === 0) return [];
		const idle = Math.floor((now - lastBuilt(outputs)) / DAY);
		const keep =
			realpathSync(directory) === current
				? "current checkout"
				: locked
					? "locked"
					: idle < idleDays
						? "built recently"
						: undefined;
		return [{ directory, outputs, idle, keep }];
	});
}

export function prune(entry) {
	const busy = entry.outputs.filter((output) => inUse(output));
	if (busy.length > 0) return false;
	for (const output of entry.outputs) rmSync(output, { recursive: true });
	return true;
}

if (process.argv[1] && realpathSync(process.argv[1]) === import.meta.filename) {
	const { values } = parseArgs({
		options: {
			"idle-days": { type: "string", default: "7" },
			delete: { type: "boolean", default: false },
		},
	});
	const idleDays = Number(values["idle-days"]);
	if (!Number.isFinite(idleDays) || idleDays < 1) {
		console.error("--idle-days must be 1 or more");
		process.exit(2);
	}
	let total = 0;
	for (const entry of plan(process.cwd(), idleDays)) {
		const gigabytes = size(entry.outputs) / 1024 ** 2;
		let state = entry.keep ? `keep (${entry.keep})` : "would delete";
		if (!entry.keep && values.delete)
			state = prune(entry) ? "deleted" : "keep (in use)";
		if (!state.startsWith("keep")) total += gigabytes;
		console.log(
			`${gigabytes.toFixed(1).padStart(7)} GB  ${String(entry.idle).padStart(3)} days idle  ${state}  ${entry.directory}`,
		);
	}
	console.log(
		`${total.toFixed(1)} GB of Cargo output ${values.delete ? "deleted" : "can be deleted: run again with --delete"}`,
	);
}
