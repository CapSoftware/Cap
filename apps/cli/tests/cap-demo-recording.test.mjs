import assert from "node:assert/strict";
import test from "node:test";
import { demoRecordingArgs } from "../skill/cap-demo/lib/recording.mjs";

test("the demo opts out of Studio automations and keyboard capture", () => {
	const args = demoRecordingArgs(42, "Example demo.cap");
	assert.ok(args.includes("--no-automations"));
	assert.ok(args.includes("--no-keyboard"));
});
