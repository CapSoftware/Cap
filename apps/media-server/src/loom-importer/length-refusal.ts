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

function gaps(sum: number) {
	const seconds = Math.round(sum * 1e6) / 1e6;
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

function playlist() {
	return {
		long: 0,
		tail: false,
		elsewhere: false,
		small: 0,
		extra: 0,
		picture: false,
		sound: false,
		unreadable: 0,
		clock: 0,
		gap: 0,
	};
}

// Keep only running totals from the existing pass over the timestamps.
export class PartLengths {
	private remaining: number;
	private current = playlist();
	private complete: ReturnType<typeof playlist>[] = [];
	private unreadable = 0;
	private onlyLast = true;
	private picture = false;
	private sound = false;
	private previousSoundEnd: number | undefined;
	private overlap = false;
	private neighbours = false;
	private separate: boolean;
	private missing: boolean;
	private several: boolean;

	constructor(parts: { missing: boolean; clip: number }[][]) {
		this.separate = parts.length > 1;
		this.remaining = parts.reduce((sum, list) => sum + list.length, 0);
		this.missing = parts.some((list) => list.some((part) => part.missing));
		this.several = parts.some((list) => (list.at(-1)?.clip ?? 0) > 0);
	}

	missingPart() {
		this.remaining--;
		this.previousSoundEnd = undefined;
	}

	unreadablePart(last: boolean) {
		this.missingPart();
		this.current.unreadable++;
		this.unreadable++;
		this.onlyLast &&= last;
	}

	part(
		span: SegmentSpan,
		listed: number,
		tail: boolean,
		gap: number,
		sameClip: boolean,
	) {
		try {
			const list = this.current;
			list.picture ||= span.picture !== null;
			list.sound ||= span.sound !== null;
			if (gap > 0.2) list.gap += gap;
			if (span.sound && sameClip && this.previousSoundEnd !== undefined) {
				this.neighbours = true;
				if (after(span.sound.first, this.previousSoundEnd) < -1)
					this.overlap = true;
			}
			this.previousSoundEnd = span.sound?.end;
			if (span.seconds > listed + SEGMENT_TOLERANCE_SECONDS) {
				list.long++;
				list.tail ||= tail;
				list.elsewhere ||= !tail;
				this.picture ||=
					(span.picture ?? 0) > listed + SEGMENT_TOLERANCE_SECONDS;
				this.sound ||=
					(span.sound?.seconds ?? 0) > listed + SEGMENT_TOLERANCE_SECONDS;
			} else if (span.seconds >= listed + 0.2) {
				list.small++;
				list.extra += span.seconds - listed;
			}
			this.remaining--;
		} catch {
			this.unreadablePart(false);
		}
	}

	finishPlaylist(clock: number | null) {
		if (clock !== null && !this.current.unreadable) {
			this.current.clock = clock;
			this.complete.push(this.current);
		}
		this.current = playlist();
		this.previousSoundEnd = undefined;
	}

	summary() {
		const lists = this.complete.slice();
		if (
			!this.current.unreadable &&
			(this.current.picture || this.current.sound)
		)
			lists.push(this.current);
		const long = Math.max(...lists.map((list) => list.long));
		const small = Math.max(...lists.map((list) => list.small));
		const extra = Math.max(...lists.map((list) => list.extra));
		const leading = lists.filter((list) => Math.abs(list.extra - extra) < 1e-6);
		return {
			scan: this.remaining > 0 ? "through_refusal" : "all",
			longParts: lists.length ? numberOf(long) : UNKNOWN,
			where: positions(
				lists.some((list) => list.tail),
				lists.some((list) => list.elsewhere),
			),
			missing: flag(this.missing),
			severalClips: flag(this.several),
			longer: tracks(this.picture, this.sound),
			smallParts: lists.length ? numberOf(small, true) : UNKNOWN,
			smallExcess: lists.length ? smallSum(extra) : UNKNOWN,
			playlist: tracks(
				leading.some((list) => list.picture),
				leading.some((list) => list.sound),
			),
			unreadable:
				this.unreadable === 0 ? "none" : this.unreadable === 1 ? "one" : "more",
			onlyLast: flag(this.unreadable > 0 ? this.onlyLast : undefined),
		};
	}

	clock(limit: number, clock: number | null) {
		const shared = {
			soundOverlap: flag(
				this.overlap
					? true
					: this.neighbours && !this.unreadable
						? false
						: undefined,
			),
			clockFitsBoth: flag(clock === null ? undefined : clock <= limit),
		};
		if (this.separate) {
			const picture = this.complete.find((list) => list.picture);
			const sound = this.complete.find((list) => list.sound);
			return {
				...shared,
				pictureGaps: picture ? gaps(picture.gap) : UNKNOWN,
				pictureFitsWithoutGaps: flag(
					picture && picture.clock - picture.gap <= limit,
				),
				soundGaps: sound ? gaps(sound.gap) : UNKNOWN,
				soundFitsWithoutGaps: flag(sound && sound.clock - sound.gap <= limit),
			};
		}
		const list = clock === null ? undefined : this.complete[0];
		return {
			...shared,
			gaps: list ? gaps(list.gap) : UNKNOWN,
			fitsWithoutGaps: flag(list && list.clock - list.gap <= limit),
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
	const end = playlists ? last : sound;
	const checked = Math.min(playlists?.clockSeconds ?? last, last);
	const reference = Math.max(reported ?? 0, listed ?? picture ?? 0);
	const limit = reference + RECORDING_TOLERANCE_SECONDS;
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
		checkedExcess: excess(checked - reference),
		overLoom:
			reported === undefined || end === null ? UNKNOWN : excess(end - reported),
		overList: listed == null || end === null ? UNKNOWN : excess(end - listed),
		...(clock ?? {
			soundOverlap: UNKNOWN,
			clockFitsBoth: UNKNOWN,
			gaps: UNKNOWN,
			fitsWithoutGaps: UNKNOWN,
		}),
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
			scan: parts?.scan ?? UNKNOWN,
			playlist: parts?.playlist ?? UNKNOWN,
			unreadable: parts?.unreadable ?? UNKNOWN,
			onlyLast: parts?.onlyLast ?? UNKNOWN,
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
