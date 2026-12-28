import { after } from "./join-clips";
import type { SegmentSpan } from "./segment-length";

export const SEGMENT_TOLERANCE_SECONDS = 1;
export const RECORDING_TOLERANCE_SECONDS = 2;

const UNKNOWN = "unknown";
const flag = (value: boolean | undefined) =>
	value === undefined ? UNKNOWN : value ? "yes" : "no";

function excess(seconds?: number) {
	if (seconds === undefined || !Number.isFinite(seconds) || seconds <= 0)
		return UNKNOWN;
	if (seconds <= 1.5) return "up_to_1_5";
	if (seconds <= 2) return "1_5_to_2";
	if (seconds <= 3) return "2_to_3";
	if (seconds <= 10) return "3_to_10";
	if (seconds <= 60) return "10_to_60";
	return "over_60";
}

function gaps(seconds: number) {
	if (!Number.isFinite(seconds)) return UNKNOWN;
	if (!seconds) return "none";
	if (seconds <= 1) return "up_to_1";
	if (seconds <= 2) return "1_to_2";
	if (seconds <= 3) return "2_to_3";
	if (seconds <= 10) return "3_to_10";
	return "over_10";
}

function tracks(picture: boolean, sound: boolean) {
	if (picture && sound) return "both";
	if (picture) return "picture";
	if (sound) return "sound";
	return UNKNOWN;
}

function numberOf(count: number, small = false) {
	if (!count) return "none";
	if (count === 1) return "one";
	if (small) return count <= 5 ? "two_to_five" : "more";
	return count <= 3 ? "two_to_three" : "four_or_more";
}

function positions(tail: boolean, elsewhere: boolean) {
	if (tail && elsewhere) return "both";
	if (tail) return "last_two";
	return elsewhere ? "elsewhere" : UNKNOWN;
}

function smallSum(sum: number) {
	const seconds = Math.round(sum * 1e6) / 1e6;
	if (seconds < 1) return "under_1";
	if (seconds <= 2) return "1_to_2";
	if (seconds <= 3) return "2_to_3";
	return "more";
}

// Keep only running totals from the existing pass over the timestamps.
export class PartLengths {
	private long = 0;
	private tail = false;
	private elsewhere = false;
	private picture = false;
	private sound = false;
	private small = 0;
	private extra = 0;
	private previousSoundEnd: number | undefined;
	private overlap = false;
	private neighbours = false;
	private gap = 0;
	private largestGapSum = 0;
	private withoutGaps = 0;
	private unreadable = false;
	private missing: boolean;
	private several: boolean;

	constructor(parts: { missing: boolean; clip: number }[][]) {
		this.missing = parts.some((list) => list.some((part) => part.missing));
		this.several = parts.some((list) => (list.at(-1)?.clip ?? 0) > 0);
	}

	part(
		span: SegmentSpan | null,
		listed: number,
		tail: boolean,
		gap: number,
		sameClip: boolean,
	) {
		try {
			if (!span || !(listed > 0)) {
				this.unreadable = true;
				this.previousSoundEnd = undefined;
				return;
			}
			if (gap > 0.2) this.gap += gap;
			if (span.sound && sameClip && this.previousSoundEnd !== undefined) {
				this.neighbours = true;
				if (after(span.sound.first, this.previousSoundEnd) < -1)
					this.overlap = true;
			}
			this.previousSoundEnd = span.sound?.end;
			if (span.seconds > listed + SEGMENT_TOLERANCE_SECONDS) {
				this.long++;
				this.tail ||= tail;
				this.elsewhere ||= !tail;
				this.picture ||=
					(span.picture ?? 0) > listed + SEGMENT_TOLERANCE_SECONDS;
				this.sound ||=
					(span.sound?.seconds ?? 0) > listed + SEGMENT_TOLERANCE_SECONDS;
			} else if (span.seconds >= listed + 0.2) {
				this.small++;
				this.extra += span.seconds - listed;
			}
		} catch {
			this.unreadable = true;
		}
	}

	finishPlaylist(clock: number | null) {
		this.largestGapSum = Math.max(this.largestGapSum, this.gap);
		if (clock !== null)
			this.withoutGaps = Math.max(this.withoutGaps, clock - this.gap);
		this.gap = 0;
		this.previousSoundEnd = undefined;
	}

	summary() {
		return {
			longParts: this.unreadable ? UNKNOWN : numberOf(this.long),
			where: this.unreadable ? UNKNOWN : positions(this.tail, this.elsewhere),
			missing: flag(this.missing),
			severalClips: flag(this.several),
			longer: tracks(this.picture, this.sound),
			smallParts: this.unreadable ? UNKNOWN : numberOf(this.small, true),
			smallExcess: this.unreadable ? UNKNOWN : smallSum(this.extra),
		};
	}

	clock(limit: number, clock: number | null) {
		return {
			soundOverlap: flag(
				this.overlap
					? true
					: this.neighbours && !this.unreadable
						? false
						: undefined,
			),
			clockFitsBoth: flag(clock === null ? undefined : clock <= limit),
			gaps: clock === null ? UNKNOWN : gaps(this.largestGapSum),
			fitsWithoutGaps: flag(
				clock === null ? undefined : this.withoutGaps <= limit,
			),
		};
	}
}

type Refusal =
	| { rule: "backwards" | "clip"; lengths: PartLengths; seconds: number }
	| {
			rule: "recording";
			ends: { picture: number | null; sound: number | null; last: number };
			reported: number | undefined;
			playlists: {
				lengths: PartLengths;
				listedSeconds: number | null;
				clockSeconds: number | null;
			} | null;
	  };

function recordingFields({
	ends: { picture, sound, last },
	reported,
	playlists,
}: Extract<Refusal, { rule: "recording" }>) {
	const listed = playlists?.listedSeconds;
	const limit =
		Math.max(reported ?? 0, listed ?? 0) + RECORDING_TOLERANCE_SECONDS;
	const end = playlists ? last : sound;
	const clock =
		playlists && reported !== undefined && listed != null
			? playlists.lengths.clock(
					Math.min(reported, listed) + RECORDING_TOLERANCE_SECONDS,
					playlists.clockSeconds,
				)
			: null;
	return {
		longer: playlists
			? tracks(
					picture !== null && picture > limit,
					sound !== null && sound > limit,
				)
			: "sound",
		overLoom:
			reported === undefined || end === null ? UNKNOWN : excess(end - reported),
		overList: listed == null || end === null ? UNKNOWN : excess(end - listed),
		soundOverlap: clock?.soundOverlap ?? UNKNOWN,
		clockFitsBoth: clock?.clockFitsBoth ?? UNKNOWN,
		gaps: clock?.gaps ?? UNKNOWN,
		fitsWithoutGaps: clock?.fitsWithoutGaps ?? UNKNOWN,
	};
}

export function lengthRefusalLine(reason: Refusal) {
	const event = "loom_import_length_refused";
	const rule = reason.rule;
	try {
		const parts = (
			reason.rule === "recording" ? reason.playlists?.lengths : reason.lengths
		)?.summary();
		return JSON.stringify({
			event,
			rule,
			longParts: parts?.longParts ?? UNKNOWN,
			where: parts?.where ?? UNKNOWN,
			missing: parts?.missing ?? UNKNOWN,
			severalClips: parts?.severalClips ?? UNKNOWN,
			smallParts: parts?.smallParts ?? UNKNOWN,
			smallExcess: parts?.smallExcess ?? UNKNOWN,
			...(reason.rule === "recording"
				? recordingFields(reason)
				: { longer: parts?.longer ?? UNKNOWN, excess: excess(reason.seconds) }),
		});
	} catch {
		return JSON.stringify({ event, rule, details: UNKNOWN });
	}
}

export function logLengthRefusal(reason: Refusal) {
	try {
		const line = lengthRefusalLine(reason);
		setImmediate(() => {
			try {
				console.log(line);
			} catch {
				// A log write cannot replace the refusal.
			}
		});
	} catch {
		// Serialization or scheduling can fail too.
	}
}
