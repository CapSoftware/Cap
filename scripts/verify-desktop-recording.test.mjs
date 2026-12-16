import assert from "node:assert/strict";
import test from "node:test";
import { verifyDesktopRecording } from "./verify-desktop-recording.mjs";

const start = {
	confirmation: "confirmed",
	project: "/fixture/new.cap",
	receipt: "owned",
};

test("busy, missing or ambiguous Start never sends Stop", async () => {
	for (const output of [
		"no confirmation shown",
		"permission: denied",
		"ambiguous: copies",
		"",
		JSON.stringify({ ...start, confirmation: "unknown" }),
		JSON.stringify({ ...start, receipt: "" }),
		JSON.stringify({ ...start, project: null }),
	]) {
		const actions = [];
		await assert.rejects(
			verifyDesktopRecording(
				(action) => {
					actions.push(action);
					return output;
				},
				{},
				0,
			),
		);
		assert.deepEqual(actions, ["start"]);
	}
});

test("Stop uses only the owned Start receipt and needs positive confirmation", async () => {
	for (const outcome of [
		"confirmed\n",
		"no confirmation shown",
		"confirmed\nextra\n",
	]) {
		const actions = [];
		const result = verifyDesktopRecording(
			(action, payload) => {
				actions.push([action, payload]);
				return action === "start" ? JSON.stringify(start) : outcome;
			},
			{},
			0,
		);
		if (outcome === "confirmed\n") {
			assert.equal(await result, start.project);
		} else {
			await assert.rejects(result, /No verified desktop recording stop/);
		}
		assert.deepEqual(actions, [
			["start", "{}"],
			["stop", start.receipt],
		]);
	}
});
