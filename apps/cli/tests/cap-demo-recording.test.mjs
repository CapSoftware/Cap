import assert from "node:assert/strict";
import test from "node:test";
import {
	demoRecordingArgs,
	requireDemoRecordingSupport,
} from "../skill/cap-demo/lib/recording.mjs";

test("the demo opts out of Studio automations and keyboard capture", () => {
	const project = "/tmp/Example demo.cap";
	assert.deepEqual(demoRecordingArgs(42, project), [
		"record",
		"start",
		"--detach",
		"--no-automations",
		"--no-keyboard",
		"--window",
		"42",
		"--fps",
		"60",
		"--path",
		project,
	]);
});

test("probe the selected CLI without starting a recording", () => {
	const cap = "/path with spaces/cap";
	requireDemoRecordingSupport(cap, (bin, args) => {
		assert.equal(bin, cap);
		assert.deepEqual(args, ["record", "start", "--help"]);
		return "Options:\n      --no-automations  Skip rules\n      --no-keyboard  Skip keyboard events\n";
	});
});

test("reject a CLI missing either safeguard, including lookalike options", () => {
	for (const [help, missing] of [
		["      --detach", "--no-automations, --no-keyboard"],
		["      --no-keyboard", "--no-automations"],
		["      --no-automations\n      --no-keyboard-extra", "--no-keyboard"],
	]) {
		assert.throws(() => requireDemoRecordingSupport("cap", () => help), {
			message: `Missing recording options: ${missing}. Update Cap or set CAP_BIN to a compatible Cap CLI.`,
		});
	}
});

test("fail closed when the help command fails", () => {
	const failure = new Error("cannot execute");
	assert.throws(
		() =>
			requireDemoRecordingSupport("cap", () => {
				throw failure;
			}),
		{ message: /Update Cap or set CAP_BIN/, cause: failure },
	);
});
