import assert from "node:assert/strict";
import { test } from "node:test";
import { replyMachines } from "../scripts/questions.mjs";

const whoami = (json) => (args) => {
	assert.deepEqual(args, ["whoami", "--json"]);
	return { ok: true, output: JSON.stringify(json) };
};

test("a background job, where zm whoami names the person, still finds the machine", () => {
	const machines = replyMachines(
		whoami({
			as: "human:jacksoncantrell",
			kind: "human",
			machine: "jacksons-macbook-pro",
		}),
	);
	assert.deepEqual([...machines], ["jacksons-macbook-pro"]);
});

test("inside a zm session the machine comes from the same field", () => {
	const machines = replyMachines(
		whoami({ as: "mac/abc123", kind: "session", machine: "mac" }),
	);
	assert.deepEqual([...machines], ["mac"]);
});

test("no machine named is refused with the flag to pass", () => {
	assert.throws(() => replyMachines(whoami({ kind: "human" })), /--reply-from/);
});

test("--reply-from wins without asking zm", () => {
	const machines = replyMachines(() => assert.fail("zm called"), "a, b");
	assert.deepEqual([...machines], ["a", "b"]);
});
