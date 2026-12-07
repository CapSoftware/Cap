/**
 * Branch layout for the timeline band. Pure on purpose: no React, no DOM, no
 * imports beyond the geometry constants, so the collision rules can be unit
 * tested without a renderer.
 */

import {
	CLUSTER_MAX,
	MIN_NODE_GAP,
	NODE_SIZE,
	nodeWidth,
	usableWidth,
} from "./timeline-constants";
import type { TimelineWindow } from "./timeline-window";

/** Slack outside the window, as a share of its span, before a branch is culled. */
const CULL_MARGIN = 0.02;

/** The only fields the layout cares about. */
export interface LayoutComment {
	id: string;
	/** Stable key carried from a comment's optimistic entry onto its saved row. */
	clientKey?: string;
	timestamp: number | null;
	createdAt: Date | string | number;
}

/**
 * Node identity: the clientKey when present, so a just-uploaded comment keeps
 * the node (and any open hover card) its optimistic twin was mounted under.
 */
const keyOf = (comment: LayoutComment): string =>
	comment.clientKey ?? comment.id;

export type BranchLane = 0 | 1;

export type BranchNode<C extends LayoutComment = LayoutComment> =
	| { kind: "single"; id: string; t: number; lane: BranchLane; comment: C }
	| { kind: "cluster"; id: string; t: number; lane: BranchLane; comments: C[] };

const toMillis = (value: Date | string | number): number => {
	if (value instanceof Date) return value.getTime();
	const parsed = new Date(value).getTime();
	return Number.isFinite(parsed) ? parsed : 0;
};

const hasTime = <C extends LayoutComment>(
	comment: C,
): comment is C & { timestamp: number } =>
	typeof comment.timestamp === "number" && Number.isFinite(comment.timestamp);

/**
 * Place every timestamped comment visible in `window` on one of two lanes,
 * folding anything that still collides into the node before it.
 *
 * Greedy and single-pass: lane 0 if it clears the last lane-0 node, else lane 1
 * if it clears the last lane-1 node, else it joins the most recent node (which
 * becomes a cluster). Clusters stop growing at `CLUSTER_MAX` and a fresh one
 * takes over, so a hundred comments on the same second render as a handful of
 * stacks rather than one unbounded pile.
 *
 * Clearance is edge to edge: a cluster pill is wider than a single node, so
 * the next node in its lane has to clear the whole pill. A pill that grows
 * into its left-hand neighbour absorbs it in a second pass.
 *
 * Collision distances are measured against the window, not the video, so
 * zooming in genuinely separates comments that were stacked when zoomed out.
 */
export function layoutBranches<C extends LayoutComment>(
	comments: readonly C[],
	window: TimelineWindow,
	trackWidth: number,
	minNodeGap: number = MIN_NODE_GAP,
): BranchNode<C>[] {
	if (!comments.length) return [];
	const span = window.end - window.start;
	if (!Number.isFinite(span) || span <= 0) return [];

	const margin = span * CULL_MARGIN;
	const from = window.start - margin;
	const to = window.end + margin;

	const placed = comments
		.filter(hasTime)
		.filter((comment) => comment.timestamp >= from && comment.timestamp <= to)
		.sort((a, b) => {
			if (a.timestamp !== b.timestamp) return a.timestamp - b.timestamp;
			return toMillis(a.createdAt) - toMillis(b.createdAt);
		});
	if (!placed.length) return [];

	const usable = usableWidth(trackWidth);
	// Before the band has been measured there is no collision to resolve, so
	// everything lands on lane 0 and re-lays out once the observer fires.
	const pxToT = usable > 0 ? span / usable : 0;
	// Air between two nodes' edges; two singles end up `minNodeGap` apart.
	const spacingT = Math.max(0, minNodeGap - NODE_SIZE) * pxToT;
	const halfT = (count: number) => (nodeWidth(count) / 2) * pxToT;
	const singleHalfT = halfT(1);

	const nodes: BranchNode<C>[] = [];
	/** Right edge of the last node in each lane, in seconds. */
	const laneEnd: [number, number] = [
		Number.NEGATIVE_INFINITY,
		Number.NEGATIVE_INFINITY,
	];
	const fits = (t: number, lane: BranchLane) =>
		t - singleHalfT - spacingT >= laneEnd[lane];

	const push = (comment: C & { timestamp: number }, lane: BranchLane) => {
		nodes.push({
			kind: "single",
			id: keyOf(comment),
			t: comment.timestamp,
			lane,
			comment,
		});
		laneEnd[lane] = comment.timestamp + singleHalfT;
	};

	for (const comment of placed) {
		const t = comment.timestamp;

		if (pxToT === 0 || fits(t, 0)) {
			push(comment, 0);
			continue;
		}
		if (fits(t, 1)) {
			push(comment, 1);
			continue;
		}

		// Comments are sorted ascending and every node keeps its first comment's
		// time, so the last node pushed is always the nearest one to fold into.
		const last = nodes[nodes.length - 1];
		if (!last) {
			push(comment, 0);
			continue;
		}

		if (last.kind === "single") {
			nodes[nodes.length - 1] = {
				kind: "cluster",
				id: last.id,
				t: last.t,
				lane: last.lane,
				comments: [last.comment, comment],
			};
			laneEnd[last.lane] = Math.max(laneEnd[last.lane], last.t + halfT(2));
			continue;
		}

		if (last.comments.length < CLUSTER_MAX) {
			last.comments.push(comment);
			laneEnd[last.lane] = Math.max(
				laneEnd[last.lane],
				last.t + halfT(last.comments.length),
			);
			continue;
		}

		// Full: start a new stack in the same lane and measure future gaps from it.
		nodes.push({
			kind: "cluster",
			id: keyOf(comment),
			t,
			lane: last.lane,
			comments: [comment],
		});
		laneEnd[last.lane] = t + singleHalfT;
	}

	return pxToT > 0 ? absorbOverlaps(nodes, halfT, spacingT) : nodes;
}

/**
 * A cluster widens both ways as it grows, so it can reach back over the node
 * before it in its lane. Fold such neighbours together while the result stays
 * within `CLUSTER_MAX`; anything still overlapping after that is a full stack
 * and keeps its place.
 */
function absorbOverlaps<C extends LayoutComment>(
	nodes: BranchNode<C>[],
	halfT: (count: number) => number,
	spacingT: number,
): BranchNode<C>[] {
	const count = (node: BranchNode<C>) =>
		node.kind === "single" ? 1 : node.comments.length;
	const overlaps = (left: BranchNode<C>, right: BranchNode<C>) =>
		right.t - halfT(count(right)) - spacingT < left.t + halfT(count(left));

	const lanes: [BranchNode<C>[], BranchNode<C>[]] = [[], []];
	let changed = false;

	for (const node of nodes) {
		const stack = lanes[node.lane];
		let current = node;
		for (;;) {
			const previous = stack[stack.length - 1];
			if (
				!previous ||
				!overlaps(previous, current) ||
				count(previous) + count(current) > CLUSTER_MAX
			) {
				break;
			}
			stack.pop();
			changed = true;
			current = {
				kind: "cluster",
				id: previous.id,
				t: previous.t,
				lane: previous.lane,
				comments: [...branchComments(previous), ...branchComments(current)],
			};
		}
		stack.push(current);
	}

	if (!changed) return nodes;
	// Stable sort: on a tie, lane 0 still comes first, as in the first pass.
	return [...lanes[0], ...lanes[1]].sort((a, b) => a.t - b.t);
}

/** Every comment a node stands for, single or cluster. */
export const branchComments = <C extends LayoutComment>(
	node: BranchNode<C>,
): C[] => (node.kind === "single" ? [node.comment] : node.comments);
