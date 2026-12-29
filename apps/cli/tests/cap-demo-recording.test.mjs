import assert from "node:assert/strict";
import test from "node:test";
import { demoRecordingArgs } from "../skill/cap-demo/lib/recording.mjs";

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
