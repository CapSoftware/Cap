import fs from "node:fs";
import path from "node:path";

// Caption events in a chapter's time range (epoch ms).
export function readMeet(sessionDir, startMs, endMs) {
	let text = "";
	try {
		text = fs.readFileSync(path.join(sessionDir, "meet.jsonl"), "utf8");
	} catch {
		return [];
	}
	return text
		.split("\n")
		.filter(Boolean)
		.map((l) => {
			try {
				return JSON.parse(l);
			} catch {
				return null;
			}
		})
		.filter(
			(e) =>
				e &&
				e.kind === "caption" &&
				typeof e.name === "string" &&
				e.name.trim() &&
				Number.isFinite(e.t) &&
				!e.timingUncertain &&
				e.t >= startMs - 5000 &&
				e.t <= endMs + 5000,
		);
}

// A caption block is updated in place as the words come: one span per block, from its first sighting to its last
// update, in seconds from the chapter start. Captions trail speech by about a second, so spans shift back by LAG.
const LAG = 1.2;
export function captionSpans(events, startMs) {
	const blocks = new Map();
	for (const e of events) {
		const k = JSON.stringify([e.id ?? e.t, e.name, e.localSpeaker === true]);
		const b = blocks.get(k) || {
			name: e.name,
			first: e.t,
			last: e.t,
			localSpeaker: e.localSpeaker === true,
		};
		b.first = Math.min(b.first, e.t);
		b.last = Math.max(b.last, e.t);
		blocks.set(k, b);
	}
	return [...blocks.values()].map((b) => ({
		name: b.name,
		localSpeaker: b.localSpeaker,
		start: (b.first - startMs) / 1000 - LAG - 1,
		end: (b.last - startMs) / 1000 - LAG + 0.3,
	}));
}

export function namesFromMeet(cues, spans, me) {
	const score = new Map();
	const scopes = new Map();
	for (const c of cues) {
		if (!c.speaker) continue;
		const scope = `${c.source || ""}:${c.jobId || ""}`;
		if (!scopes.has(c.speaker)) scopes.set(c.speaker, new Set());
		scopes.get(c.speaker).add(scope);
		for (const s of spans) {
			const o = Math.min(c.end, s.end) - Math.max(c.start, s.start);
			if (o <= 0) continue;
			const name = localCaption(s) ? me : s.name.trim();
			if (!name) continue;
			const m = score.get(c.speaker) || new Map();
			m.set(name, (m.get(name) || 0) + o);
			score.set(c.speaker, m);
		}
	}
	const out = {};
	for (const [label, m] of score) {
		if (scopes.get(label).size > 1) continue;
		const total = [...m.values()].reduce((a, b) => a + b, 0);
		const sorted = [...m].sort((a, b) => b[1] - a[1]),
			[name, best] = sorted[0],
			second = sorted[1]?.[1] || 0;
		if (
			best >= 0.35 &&
			total > 0 &&
			best / total >= 0.65 &&
			(best - second) / total >= 0.25
		)
			out[label] = name;
	}
	return out;
}

function localCaption(span) {
	return span.localSpeaker || /^you$/i.test(span.name.trim());
}

export function meetLabels(dir, split) {
	const file = path.join(dir, "transcript-sources.json");
	const labels = new Map();
	try {
		if (fs.existsSync(file)) {
			const { words } = JSON.parse(fs.readFileSync(file, "utf8"));
			const order = new Map();
			const voiced = words.some((word) => word.voice);
			for (const word of words) {
				if (!word.text?.trim() || word.start == null) continue;
				if (!order.has(word.speaker)) order.set(word.speaker, order.size + 1);
				const number = voiced
					? /^voice-(\d+)$/.exec(word.voice)?.[1]
					: order.get(word.speaker);
				if (!number) return new Map();
				const label = `Speaker ${number}`;
				const local = word.source?.endsWith(":microphone")
					? true
					: word.source?.endsWith(":systemAudio")
						? false
						: null;
				const old = labels.get(label);
				labels.set(label, {
					local: old && old.local !== local ? null : local,
					stable: !word.speaker.endsWith(":unknown") && old?.stable !== false,
				});
			}
			return labels;
		}
		if (!split?.split) return null;
		const provider = path.join(dir, "transcriber");
		const stable =
			fs.existsSync(provider) &&
			!/cloudflare|whisper/i.test(fs.readFileSync(provider, "utf8"));
		for (const label of split.mic) labels.set(label, { local: true, stable });
		for (const label of split.call) labels.set(label, { local: false, stable });
		return labels;
	} catch {
		return new Map();
	}
}

export function nameMeetTurns(
	cues,
	spans,
	me,
	raw = cues,
	labels = null,
	numbered = false,
) {
	if (raw.length !== cues.length) return 0;
	const sides = [true, false].map((local) =>
		spans.filter((span) => localCaption(span) === local),
	);
	const evidence = (label) => {
		if (!labels) return spans;
		const local = labels.get(label)?.local;
		return local == null ? [] : sides[local ? 0 : 1];
	};
	const stable = (label) => (labels ? labels.get(label)?.stable : numbered);
	const grouped = new Map();
	for (const cue of raw) {
		if (!stable(cue.speaker)) continue;
		if (!grouped.has(cue.speaker)) grouped.set(cue.speaker, []);
		grouped.get(cue.speaker).push(cue);
	}
	const names = new Map();
	for (const [label, group] of grouped) {
		const name = namesFromMeet(group, evidence(label), me)[label];
		if (name) names.set(label, name);
	}
	let count = 0;
	for (const [index, cue] of cues.entries()) {
		const label = raw[index].speaker;
		if (stable(label)) {
			if (names.has(label)) {
				cue.speaker = names.get(label);
				count++;
			}
			continue;
		}
		const nearby = evidence(label).filter(
			(span) => span.start < cue.end && span.end > cue.start,
		);
		if (!nearby.length) continue;
		const { turn } = namesFromMeet([{ ...cue, speaker: "turn" }], nearby, me);
		if (!turn) continue;
		const windows = nearby
			.filter((span) => (localCaption(span) ? me : span.name.trim()) === turn)
			.sort((a, b) => a.start - b.start);
		let end = cue.start,
			covered = 0;
		for (const span of windows) {
			covered += Math.max(
				0,
				Math.min(cue.end, span.end) - Math.max(end, span.start),
			);
			end = Math.max(end, span.end);
		}
		if (covered < (cue.end - cue.start) * 0.6) continue;
		cue.speaker = turn;
		count++;
	}
	return count;
}
