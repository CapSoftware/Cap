import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { finishNativeWalk } from "./native-walk.mjs";

const { processChapter } = await import(
	new URL("../../../vendor/ux-walk/src/process.mjs", import.meta.url)
);

async function fixture(t) {
	const root = fs.realpathSync(
		fs.mkdtempSync(path.join(os.tmpdir(), "uxw-attribution-")),
	);
	t.after(() => fs.rmSync(root, { recursive: true, force: true }));
	const directory = path.join(root, "walk"),
		project = path.join(root, "source.cap");
	fs.mkdirSync(directory);
	fs.mkdirSync(project);
	const save = (file, value) => fs.writeFileSync(file, JSON.stringify(value));
	const video = path.join(project, "source.mp4");
	execFileSync("ffmpeg", [
		"-v",
		"error",
		"-f",
		"lavfi",
		"-i",
		"color=s=16x16:r=2:d=3",
		"-c:v",
		"libx264",
		"-threads",
		"1",
		video,
	]);
	save(path.join(project, "recording-meta.json"), {
		status: { status: "Complete" },
	});
	const file = path.join(directory, "native-walk.json"),
		journal = {
			schemaVersion: 1,
			state: "complete",
			startedAtMs: 1000,
			durationMs: 4000,
			sourceProject: project,
			request: {
				directory,
				topic: "Manual attribution",
				url: "",
				speakers: [],
			},
			events: [],
		};
	save(file, journal);
	fs.writeFileSync(
		path.join(directory, "meet.jsonl"),
		`${JSON.stringify({
			kind: "caption",
			t: 3500,
			name: "Automatic Meet Name",
			id: "turn",
		})}\n`,
	);
	const chapter = path.join(directory, "01-walkthrough");
	fs.mkdirSync(chapter);
	fs.mkdirSync(path.join(chapter, "shots"));
	fs.writeFileSync(path.join(chapter, "shots/skip.txt"), "fixture");
	const srt =
		"1\n00:00:00,500 --> 00:00:01,500\nSpeaker 1: Synthetic speech\n\n";
	fs.writeFileSync(path.join(chapter, "transcript.srt"), srt);
	let requests = 0;
	const before = global.fetch;
	global.fetch = async () => {
		requests++;
		throw new Error("Provider forbidden");
	};
	t.after(() => {
		global.fetch = before;
		assert.equal(requests, 0);
	});
	const cfg = {
		transcriber: "none",
		brief: false,
		sections: false,
		screenNames: false,
		glossary: "",
		me: "Local",
		sourceRoot: "",
	};
	const dependencies = {
		client: {
			export: async (_project, out) => {
				fs.copyFileSync(video, out);
				return { durationS: 3 };
			},
		},
		processChapter: (dir, config, options) =>
			processChapter(dir, config, { ...options, quiet: true, log: () => {} }),
	};
	await finishNativeWalk(file, cfg, dependencies);
	const chapterFile = path.join(chapter, "chapter.json"),
		manual = {
			...JSON.parse(fs.readFileSync(chapterFile)),
			speakerMap: { "Speaker 1": "Confirmed Alice" },
			speakers: ["Confirmed Alice", "Manual Bob"],
			speakerIdentity: "Confirmed by owner",
		};
	save(chapterFile, manual);
	await processChapter(chapter, cfg, { quiet: true, log: () => {} });
	assert.match(
		fs.readFileSync(path.join(chapter, "timeline.md"), "utf8"),
		/Confirmed Alice/,
	);
	return {
		root,
		directory,
		project,
		file,
		journal,
		chapter,
		chapterFile,
		manual,
		cfg,
		dependencies,
		save,
		srt,
	};
}

function archived(f) {
	const history = path.join(f.chapter, "speaker-attribution-history");
	assert.ok(
		fs.existsSync(history),
		"Confirmed attribution must be archived durably",
	);
	const entries = fs
		.readdirSync(history)
		.filter((name) => name.endsWith(".json"))
		.map((name) => JSON.parse(fs.readFileSync(path.join(history, name))));
	assert.ok(
		entries.some(
			(value) => value.metadata.speakerMap?.["Speaker 1"] === "Confirmed Alice",
		),
	);
	assert.ok(fs.readdirSync(history).some((name) => name.endsWith(".srt")));
}

test("ordinary regeneration keeps confirmed attribution over Meet inference and early/final duration differences", async (t) => {
	const f = await fixture(t);
	await finishNativeWalk(f.file, f.cfg, f.dependencies);
	const after = JSON.parse(fs.readFileSync(f.chapterFile));
	assert.deepEqual(after.speakerMap, f.manual.speakerMap);
	assert.deepEqual(after.speakers, f.manual.speakers);
	assert.equal(after.speakerIdentity, f.manual.speakerIdentity);
	const timeline = fs.readFileSync(path.join(f.chapter, "timeline.md"), "utf8");
	assert.match(timeline, /Confirmed Alice/);
	assert.doesNotMatch(timeline, /Automatic Meet Name/);
});

test("cached independent source and export keep confirmed names after original source deletion", async (t) => {
	const f = await fixture(t);
	fs.rmSync(f.project, { recursive: true });
	await finishNativeWalk(f.file, f.cfg, f.dependencies);
	const after = JSON.parse(fs.readFileSync(f.chapterFile));
	assert.deepEqual(after.speakerMap, f.manual.speakerMap);
	assert.deepEqual(after.speakers, f.manual.speakers);
	assert.equal(after.speakerIdentity, f.manual.speakerIdentity);
	assert.match(
		fs.readFileSync(path.join(f.chapter, "timeline.md"), "utf8"),
		/Confirmed Alice/,
	);
});

test("pre-upgrade confirmed names bind once to the unchanged cached chapter and transcript", async (t) => {
	const f = await fixture(t);
	const legacy = { ...f.manual };
	delete legacy.nativeCaptureIdentity;
	delete legacy.transcriptSourceIdentity;
	f.save(f.chapterFile, legacy);
	fs.rmSync(path.join(f.chapter, "speaker-attribution-history"), {
		recursive: true,
	});
	for (let attempt = 0; attempt < 2; attempt++) {
		await finishNativeWalk(f.file, f.cfg, f.dependencies);
		const after = JSON.parse(fs.readFileSync(f.chapterFile));
		assert.deepEqual(after.speakerMap, legacy.speakerMap);
		assert.deepEqual(after.speakers, legacy.speakers);
		assert.equal(after.speakerIdentity, legacy.speakerIdentity);
		assert.match(after.nativeCaptureIdentity, /^[a-f0-9]{64}$/);
		assert.match(after.transcriptSourceIdentity.srt, /^[a-f0-9]{64}$/);
	}
	archived(f);
	const history = fs
		.readdirSync(path.join(f.chapter, "speaker-attribution-history"))
		.filter((name) => name.endsWith(".json"))
		.map((name) =>
			JSON.parse(
				fs.readFileSync(
					path.join(f.chapter, "speaker-attribution-history", name),
				),
			),
		);
	assert.ok(
		history.some(
			(entry) =>
				entry.metadata.speakerMap?.["Speaker 1"] === "Confirmed Alice" &&
				!entry.metadata.nativeCaptureIdentity,
		),
	);
});

for (const change of ["source", "bounds", "raw labels"])
	test(`legacy confirmed names never adopt changed ${change}`, async (t) => {
		const f = await fixture(t),
			legacy = { ...f.manual };
		delete legacy.nativeCaptureIdentity;
		delete legacy.transcriptSourceIdentity;
		f.save(f.chapterFile, legacy);
		if (change === "source") {
			f.journal.sourceProject = path.join(f.root, "other.cap");
			fs.mkdirSync(f.journal.sourceProject);
			f.save(f.file, f.journal);
		} else if (change === "bounds") {
			f.journal.durationMs = 2500;
			f.save(f.file, f.journal);
		} else
			fs.writeFileSync(
				path.join(f.chapter, "transcript.srt"),
				f.srt.replace("Speaker 1:", "Speaker 2:"),
			);
		await finishNativeWalk(f.file, f.cfg, f.dependencies);
		assert.equal(
			JSON.parse(fs.readFileSync(f.chapterFile)).speakerMap,
			undefined,
		);
		archived(f);
	});

for (const change of ["source", "bounds", "transcript", "chapter"])
	test(`changed ${change} archives a confirmed mapping instead of applying it to another identity`, async (t) => {
		const f = await fixture(t);
		if (change === "source") {
			const next = path.join(f.root, "other.cap");
			fs.mkdirSync(next);
			f.journal.sourceProject = next;
			f.save(f.file, f.journal);
		} else if (change === "chapter") {
			const metadata = JSON.parse(fs.readFileSync(f.chapterFile));
			metadata.n = 42;
			metadata.name = "Different chapter";
			f.save(f.chapterFile, metadata);
		} else if (change === "bounds") {
			f.journal.durationMs = 2500;
			f.save(f.file, f.journal);
		} else
			fs.writeFileSync(
				path.join(f.chapter, "transcript.srt"),
				f.srt.replace("Synthetic speech", "Different source speech"),
			);
		await finishNativeWalk(f.file, f.cfg, f.dependencies);
		const after = JSON.parse(fs.readFileSync(f.chapterFile));
		assert.equal(after.speakerMap, undefined);
		assert.notEqual(after.speakerIdentity, "Confirmed by owner");
		archived(f);
	});

test("explicit full ASR archives the old confirmed mapping and resets raw Speaker labels", async (t) => {
	const f = await fixture(t);
	let calls = 0;
	await finishNativeWalk(
		f.file,
		{ ...f.cfg, transcriber: "elevenlabs" },
		{
			...f.dependencies,
			fullTranscription: true,
			prepareAudio: async () => null,
			processChapter: async (directory) => {
				calls++;
				assert.equal(
					JSON.parse(fs.readFileSync(path.join(directory, "chapter.json")))
						.speakerMap,
					undefined,
				);
				fs.writeFileSync(
					path.join(directory, "transcript.srt"),
					f.srt.replace("Synthetic speech", "Fresh provider speech"),
				);
				return { transcript: true };
			},
		},
	);
	assert.equal(calls, 1);
	assert.equal(
		JSON.parse(fs.readFileSync(f.chapterFile)).speakerMap,
		undefined,
	);
	archived(f);
});

test("Meet assigns shared Whisper labels per cue and leaves sparse or competing evidence unnamed", async () => {
	const { captionSpans, nameMeetTurns } = await import(
		"../../../vendor/ux-walk/src/meet.mjs"
	);
	const spans = captionSpans(
		[
			{ t: 2200, id: 1, name: "You", localSpeaker: true },
			{ t: 4200, id: 1, name: "Guest" },
			{ t: 6200, id: 2, name: "Guest" },
			{ t: 6200, id: 3, name: "Other" },
			{ t: 8200, id: 4, name: "Guest" },
		],
		0,
	);
	const cues = [0, 2, 4, 6].map((start) => ({
		start,
		end: start + (start === 6 ? 8 : 1),
		speaker: "Speaker 1",
	}));
	assert.equal(nameMeetTurns(cues, spans, "Me"), 2);
	assert.deepEqual(
		cues.map((c) => c.speaker),
		["Me", "Guest", "Speaker 1", "Speaker 1"],
	);
});

test("chapter timeline uses Meet on unlabelled audio without changing source subtitles", async (t) => {
	const f = await fixture(t);
	const { speakerMap, speakerIdentity, ...chapter } = f.manual;
	assert.ok(speakerMap && speakerIdentity);
	f.save(f.chapterFile, { ...chapter, speakers: [] });
	const srt = "1\n00:00:00,500 --> 00:00:01,500\nSynthetic speech\n\n";
	fs.writeFileSync(path.join(f.chapter, "transcript.srt"), srt);
	const summary = await processChapter(f.chapter, f.cfg, {
		speakers: [],
		quiet: true,
		log: () => {},
	});
	assert.equal(summary.voices, "meet");
	assert.match(
		fs.readFileSync(path.join(f.chapter, "timeline.md"), "utf8"),
		/Automatic Meet Name/,
	);
	assert.equal(
		fs.readFileSync(path.join(f.chapter, "transcript.srt"), "utf8"),
		srt,
	);
});

test("Meet preserves stable voice votes and never assigns a mic name to the call or a caller to the mic", async (t) => {
	const { meetLabels, nameMeetTurns } = await import(
		"../../../vendor/ux-walk/src/meet.mjs"
	);
	const root = fs.mkdtempSync(path.join(os.tmpdir(), "worm-meet-source-"));
	t.after(() => fs.rmSync(root, { recursive: true, force: true }));
	const spans = [
		{ name: "You", start: 0, end: 1 },
		{ name: "Remote", start: 2, end: 3 },
	];
	const cues = [0, 2, 4, 6].map((start, i) => ({
		start,
		end: start + 1,
		speaker: `Speaker ${(i % 2) + 1}`,
	}));
	const original = structuredClone(cues);
	fs.writeFileSync(
		path.join(root, "transcript-sources.json"),
		JSON.stringify({
			words: [
				{
					speaker: "mic:known",
					text: "hello",
					start: 0,
					source: "segment-0:microphone",
				},
				{
					speaker: "remote:known",
					text: "there",
					start: 2,
					source: "segment-0:systemAudio",
				},
			],
		}),
	);
	const labels = meetLabels(root, null);
	assert.equal(nameMeetTurns(cues, spans, "Local", original, labels), 4);
	assert.deepEqual(
		cues.map((c) => c.speaker),
		["Local", "Remote", "Local", "Remote"],
	);
	const swapped = spans.map((s) => ({
		...s,
		name: s.name === "You" ? "Remote" : "You",
	}));
	assert.equal(nameMeetTurns(cues, swapped, "Local", original, labels), 0);
	const split = meetLabels(`${root}-missing`, {
		split: true,
		mic: ["Speaker 1"],
		call: ["Speaker 2"],
	});
	assert.equal(nameMeetTurns(cues, swapped, "Local", original, split), 0);
	assert.equal(nameMeetTurns(cues, spans, "Local", original, split), 2);
});
