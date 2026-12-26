import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	realpathSync,
	rmSync,
	symlinkSync,
	utimesSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { plan, prune } from "./prune-worktree-targets.mjs";

const DAY = 86_400_000;

function fixture(t) {
	const root = realpathSync(mkdtempSync(path.join(tmpdir(), "cap-prune-")));
	t.after(() => rmSync(root, { recursive: true, force: true }));
	const repository = path.join(root, "main");
	mkdirSync(repository);
	const git = (...args) => execFileSync("git", args, { cwd: repository });
	git("init", "-q");
	git(
		"-c",
		"user.name=Test",
		"-c",
		"user.email=test@example.com",
		"commit",
		"-q",
		"--allow-empty",
		"-m",
		"first",
	);
	const add = (name) => {
		git("worktree", "add", "-q", "--detach", path.join(root, name));
		return path.join(root, name);
	};
	return { root, repository, git, add };
}

function output(worktree, name, idleDays) {
	const directory = path.join(worktree, name);
	mkdirSync(path.join(directory, "deps"), { recursive: true });
	writeFileSync(path.join(directory, "deps/lib.rlib"), "x");
	const time = new Date(Date.now() - idleDays * DAY);
	utimesSync(path.join(directory, "deps"), time, time);
	utimesSync(directory, time, time);
	return directory;
}

test("only idle worktrees lose their Cargo output", (t) => {
	const { repository, git, add } = fixture(t);
	const idle = add("idle");
	const recent = add("recent");
	const locked = add("locked");
	git("worktree", "lock", locked);
	output(repository, "target/debug", 30);
	output(recent, "target/debug", 1);
	output(locked, "target/debug", 30);
	const outputs = [
		output(idle, "target/debug", 30),
		output(idle, "apps/desktop-gpui/target/release", 30),
		output(idle, "target/aarch64-apple-darwin/debug", 30),
	];
	const nativeDependencies = output(idle, "target/native-deps", 30);

	const entries = plan(repository, 7);
	assert.deepEqual(
		Object.fromEntries(
			entries.map((entry) => [path.basename(entry.directory), entry.keep]),
		),
		{
			main: "current checkout",
			idle: undefined,
			recent: "built recently",
			locked: "locked",
		},
	);

	assert.equal(prune(entries.find((entry) => !entry.keep)), true);
	for (const directory of outputs) assert.equal(existsSync(directory), false);
	assert.equal(existsSync(nativeDependencies), true);
	assert.equal(existsSync(path.join(recent, "target/debug")), true);
	assert.equal(existsSync(path.join(locked, "target/debug")), true);
});

test("one recent build keeps every output of a worktree", (t) => {
	const { repository, add } = fixture(t);
	const worktree = add("mixed");
	output(worktree, "target/debug", 30);
	output(worktree, "apps/desktop-gpui/target/debug", 1);
	assert.equal(plan(repository, 7)[0].keep, "built recently");
});

test("a target linked to another checkout is left alone", (t) => {
	const { root, repository, add } = fixture(t);
	const worktree = add("linked");
	output(root, "shared/debug", 30);
	symlinkSync(path.join(root, "shared"), path.join(worktree, "target"));
	assert.deepEqual(plan(repository, 7), []);
});
