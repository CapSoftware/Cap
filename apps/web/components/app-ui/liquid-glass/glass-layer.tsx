"use client";

// GlassLayer — turns any positioned element (a button, a link, a pill) into liquid glass.
// Put it as the FIRST child of the host and mark the host with `data-glass-host`:
//
//   <a data-glass-host href="/start" className="… rounded-full px-6 h-12">
//     <GlassLayer material="clear" />
//     Get started <ArrowRight />
//   </a>
//
// The host keeps its own CSS look until the first glass frame is drawn, then the layer
// sets `data-glass-ready` and the host drops its background, border and shadow (the
// glass now draws them). Without WebGL2 nothing changes: the CSS look stays. Clear glass
// also sets `data-glass-tone="light" | "dark"` from the colour it ends up, for the text.
//
// Hover swells the glass with wobbly springs and press grows it (the host scales with it);
// `swell={false}` keeps it still, as a card's glass is. `blur` frosts what clear glass shows.
// The gooey droplet (used only by GlassActionButton): the host's direct child marked
// `data-glass-drop` sits at the end, and the glass separates around it (`apart`) or melts
// back into one body (`merged`). Switching between the two animates, and the glass swells
// once as it does under the pointer. With more than one such child (GlassSearch's layers) they
// bud off the body's end as a chain instead, each to the place its own element has (BUD in
// engine.ts). Each of those elements then carries `--glass-drop-x` (how far its droplet is from
// that place, px), `--glass-drop-size` (the droplet's size, × its own) and `--glass-drop-out`
// (how far out it is, 0–1): put them on its `translate`, `scale` and what fades in, and its
// content rides with the glass.
// Resize the host yourself, frame by frame (a spring on its height), and dispatch a
// `glass-measure` event on it each time: the glass measures again on its very next frame
// instead of waiting to be told the size changed.
// `pulse`: change it and the glass answers once, as if hovered and pressed for a moment
// (GlassActionButton does it when its action succeeds). While it does, the host carries `--glass-bend` (two numbers): put `scale: var(--glass-bend, 1)` on the
// content that should stretch with the glass. `pulseHold` (seconds) keeps it swollen longer
// before it lets go.
// Hold the glass and drag away, and it comes after the pointer a little way, stretched along the
// pull, then swings back like gel when let go (PULL in engine.ts): that is for buttons, which all
// stand on this layer. `pull={false}` keeps one in its place. The host is stretched with CSS, label
// included; the glass undoes that on its canvas and draws the stretch itself, so it stays a pill
// and bends what really lies behind it. COPY VERBATIM.
// MIT — https://github.com/bilalgursen/liquid-glass

import { useEffect, useRef } from "react";

import { drawAround, drawDom } from "./dom-snapshot";
import {
	BUD,
	clamp,
	cohesionSoftness,
	DESIGN_HEIGHT,
	type GlassView,
	getGlassEngine,
	lerp,
	mixRgb,
	PULL,
	type Rgb,
	rgbCss,
	SPRINGS,
	type Spring,
	smooth,
	stepSpring,
	surfaceColorOf,
	TEMPO_CSS,
} from "./engine";

export type GlassMaterial = "clear" | "tinted";
export type GlassDroplet = "none" | "apart" | "merged";

/**
 * Fine-tuning of the glass. Read on every frame: changing a value redraws the glass without
 * rebuilding it, so it can follow a slider. Colours and frost apply to clear glass.
 */
export type GlassOptics = {
	/** Tint colour, any CSS colour. Default: white on a light page, black on a dark one. */
	tintColor?: string;
	/** A line just inside the rim: its colour, opacity (0–1, default 0: none) and width in px (default 1). */
	borderColor?: string;
	borderAlpha?: number;
	borderWidth?: number;
	/** An outline on the very edge of clear glass, outside that line: its colour (default black), opacity (0–1, default 0: none) and width in px (default 1). */
	outlineColor?: string;
	outlineAlpha?: number;
	outlineWidth?: number;
	/** With `blur`: how much of the frost shows over the sharp bend (0–1, default 1). */
	frostMix?: number;
	/** With `blur`: × the frost at the rim, where the glass bends (default 1). */
	frostEdge?: number;
	/** Saturation of what shows through the glass (default 1; 1.5 = more vivid, 0 = grey). */
	saturation?: number;
	/** Without frost: blur of the clear glass in its middle and at its rim, in mip levels (default 0.35 and 2.2). */
	clearBlur?: number;
	clearBlurEdge?: number;
	/** The bend at the rim, × the kit's own (default 1). */
	refraction?: number;
	/**
	 * How the rim bends. `edge` (default): along the rim, as deep as the bevel. `radial`: towards
	 * the centre, by 6.5% of the viewport × `refraction`, fading over half the glass (`bendCurve`
	 * sets how fast, `bendDepth` how far), and the frost blurs the bent picture: the SVG card's rim.
	 * `bezel`: straight in from the rim, as light bends through a rounded bezel (Glisse's glass,
	 * github.com/0kzh/glisse, MIT). `bendDepth` is then the bevel's width as a share of half the
	 * glass's shorter side (0–1; 1 is a dome: a lens; left out: 0.3 of the shorter side, 36px at
	 * most), `refraction` how far the rim bends as a share of that width (default 2; half of it is
	 * the pull at the very edge; below 0 it bends the other way), `dispersion` how far the colours
	 * split (default 0.6) and `zoom` how much the middle magnifies. `bendCurve` and `magnify` are unused.
	 */
	bendMode?: "edge" | "radial" | "bezel";
	/** × how far in from the rim the bend reaches (default 1). */
	bendDepth?: number;
	/** How sharply the bend falls off from the rim inwards, an exponent (default 1.6; higher = tighter to the rim). */
	bendCurve?: number;
	/** Colour split at the rim (default 0.12). */
	dispersion?: number;
	/** Magnification of the middle (default 0). */
	magnify?: number;
	/** With `bendMode: 'bezel'`: how many times larger the glass shows what is behind it, about its centre (default 1). */
	zoom?: number;
	/** With `bendMode: 'bezel'`: the light on the rim, 0–1 (default 0): a white line 1.2px wide, lit from the upper left and, as its echo, the lower right. */
	rimShine?: number;
	/** Light on the glass, all of it (default 1). */
	light?: number;
	/** × the rim light (default 1) and × its line's thickness (default 1). */
	rim?: number;
	rimWidth?: number;
	/** × the width of the bevel that shades the rim (default 1). */
	bevel?: number;
	/** × the fresnel glow, inner shading, top reflection and warm caustic (each default 1). */
	fresnel?: number;
	inner?: number;
	reflection?: number;
	caustic?: number;
	/** Clear glass: × what the rim mirrors of the page around it, where a colourful neighbour lights the rim that faces it (default 1, 0 = nothing). Tinted glass mirrors nothing. */
	mirror?: number;
	/** The rim light leans towards the cursor (default true). */
	cursorLight?: boolean;
	/** The drop shadow: × its strength, softness and offset (each default 1). */
	shadow?: number;
	shadowSoftness?: number;
	shadowOffset?: number;
	/** `true`: the drop shadow begins right at the glass's edge, as a card's does. By default it comes up a little way off the edge. */
	shadowFlush?: boolean;
	/** Dark glass (on a dark page): its own tint cover (in place of `tint`), tint colour (in place of black; `tintColor` still wins) and rim line. Unset values follow the rest. */
	dark?: {
		tint?: number;
		tintColor?: string;
		borderColor?: string;
		borderAlpha?: number;
		outlineColor?: string;
		outlineAlpha?: number;
	};
};

export type GlassLayerProps = {
	/**
	 * `clear`: transparent glass that bends the page behind it (default).
	 * `tinted`: glass painted in the host's own CSS background colour, with light and shadow.
	 */
	material?: GlassMaterial;
	/**
	 * The host's `[data-glass-drop]` child as a gooey droplet: `apart` (separated; it melts in
	 * while pressed) or `merged` (one body). Changing it animates the split or the merge. Default `none`.
	 */
	droplet?: GlassDroplet;
	/** Clear glass: how much of the tint covers the backdrop (0 = invisible, 1 = solid). */
	tint?: number;
	/** Clear glass: frost the backdrop with a blur of this many px, like CSS `blur()` (default 0: sharp). */
	blur?: number;
	/** Clear glass: CSS selector of the ancestor whose content is refracted (default: the page). */
	backdrop?: string;
	/** Clear glass: repaint the backdrop every frame (for animated content behind the glass). */
	live?: boolean;
	/**
	 * Clear glass that travels or grows over a still page (an accordion's tiles): the picture of
	 * the page is taken this many px wider on every side, and the glass keeps reading from it
	 * for as long as it stays inside, instead of picturing the page again on every frame it
	 * moves. Default 0: a picture the size of the glass. Glass that only travels one way takes its
	 * room that way alone (`{ y: 256 }`: up and down, as a stack of tiles does): the picture is that
	 * much smaller. Glass that travels sideways but keeps its width (a toast under a swipe) says
	 * `fixedWidth`: its canvas then ends 8 px past the glass, with no columns to spare beside it.
	 */
	slack?: number | { x?: number; y?: number; fixedWidth?: boolean };
	/** Clear glass: CSS selector of elements left out of what it bends (glass that moves alongside it). */
	except?: string;
	/** Listen for hover/press on this ancestor instead of the host (e.g. a whole card link). */
	trigger?: string;
	/** Turn the glass off and keep the host's CSS look. */
	disabled?: boolean;
	/** Swell on hover and grow when pressed (default). `false` keeps the glass still under the pointer. */
	swell?: boolean;
	staticLighting?: boolean;
	/**
	 * Change it (a counter) and the glass answers once: it swells as if hovered and pressed for a
	 * moment. Meanwhile the host has `--glass-bend`, for content that
	 * stretches with it (`scale: var(--glass-bend, 1)`). Nothing happens on mount, or under reduced motion.
	 */
	pulse?: unknown;
	/** How long a pulse stays swollen before it lets go, in seconds (default 0.16: a nod). */
	pulseHold?: number;
	/**
	 * Hold the glass and drag: it follows the pointer a little way through a rubber band (small glass
	 * from where it was pressed, larger glass once the pointer is past its edge), stretches along the
	 * pull and thins across it, and swings back like gel when let go. The host is moved and scaled
	 * with CSS `translate` and `scale`, content included. Default `true`; `false` keeps the glass in
	 * its place. Glass that does not swell (`swell={false}`) is never pulled.
	 */
	pull?: boolean;
	/**
	 * Shade the glass as if it were this tall, in px (default: its own height). Glass that grows
	 * (GlassSearch's field opening into its results) keeps the rim, the bend and the shadow of the
	 * height it has at rest.
	 */
	restHeight?: number;
	/** Fine-tuning: tint colour, a rim line, frost mix, bend, light and shadow (see GlassOptics). */
	optics?: GlassOptics;
};

/** Size of the hover/press response. Matches the kit's Button. */
const PRESS_SCALE = 1.08;
const HOVER_SCALE = 1.04;
const HOVER_GROW = 0.08;
const MAX_GROW_PX = 6;
/** Gap between the separated droplet and the body, as a share of the height. */
const DROPLET_GAP = 0.25;
const lightOf = new WeakMap<Element, () => void>();
/**
 * Lights the glass layer of this host once, at its centre, with no press behind it: for glass
 * that has landed by itself (an item that has opened). A button takes the light of a press, a
 * surface the soft light of a choice (the engine's rule, above GLOW). Nothing where there is no glass.
 */
export const lightGlass = (host: Element) => lightOf.get(host)?.();

/** A pulse: the glass swells as if hovered and pressed for this long (seconds, unless `pulseHold` says otherwise), then lets go. */
const PULSE = 0.16;
/** A droplet melting in: the glass nods once it is this far in (0–1 of the way out). */
const NOD_AT = 0.15;
/** Already hovered, its hover swell is at rest: the pulse pushes its width and height instead (per second). */
const PULSE_KICK = { x: 24, y: 20 };
/**
 * During a pulse the content stretches with the glass, each way by this much of what the pulse
 * adds to the glass's swell that way (`--glass-bend`). It comes in and fades at these rates (per second).
 * Held swollen, the content does not stay stretched: it evens out at `even`, and as the glass
 * lets go it follows at `back` (per second).
 */
const PULSE_BEND = { amount: 0.5, in: 30, out: 5, even: 4, back: 12 };

/**
 * Glass with room in its picture of the page (`slack`) that has come to rest away from where
 * the picture was taken takes one where it now is, `after` ms after it was last drawn. A
 * picture of the page is the most a frame of glass can cost, so none is taken while any such
 * glass still moves (a tile that has come to rest waits for the others), and no two glasses
 * take theirs on the same frame: `apart` ms lie between one and the next.
 */
const SETTLE = { after: 120, apart: 50 };
/** When the next of those pictures may be taken, and when glass with room in its picture last moved. */
let settleFrom = 0;
let movedAt = 0;
/**
 * Asks for a picture of the page once things have come to rest (SETTLE): `take` runs when no
 * glass with room in its picture still moves and no other glass has just taken its own. `hold`
 * is given the timer each time one is set, and 0 once `take` has run: clear it to call the
 * picture off. (GlassPopup's surfaces ask through it too: one queue for the page.)
 */
export function whenSettled(hold: (timer: number) => void, take: () => void) {
	const settle = () => {
		const wait =
			Math.max(settleFrom, movedAt + SETTLE.after) - performance.now();
		if (wait > 0) return hold(window.setTimeout(settle, wait));
		settleFrom = performance.now() + SETTLE.apart;
		hold(0);
		take();
	};
	hold(window.setTimeout(settle, SETTLE.after));
}
/**
 * Glass that grows frame by frame (`slack`: an accordion's tile opening) would get a canvas of a
 * new size on every one of those frames: a new backing store, new textures, and a box for the
 * page to lay out again. Its canvas grows by this many px at a time instead, upwards: the rows
 * it has to spare lie above the glass, clear. (Room above the start of a page is never scrolled
 * to, and the glass keeps its place from the canvas's bottom, where its pictures are anchored:
 * it is drawn the same to the pixel.)
 */
const GROW = 24;
/**
 * Glass that grows sideways too (room beside it in its picture: an accordion's pill opening into
 * its card) keeps its canvas's width to steps of this many px, the same way: the columns it has
 * to spare lie past the glass's right edge, clear, and the glass keeps its place from the
 * canvas's left. Glass that never changes width has no use for them (`slack.fixedWidth`), and
 * they are in the way where it stands at the edge of a screen: iOS counts what reaches past the
 * right edge of the viewport into the page's width, even from glass that is pinned to it (a
 * toast), and the whole page can then be dragged sideways.
 */
const GROW_WIDE = 128;

/** The CSS the glass relies on. Rendered once per page by <GlassStyles /> (React 19 dedupes it). */
export const GLASS_CSS = `
${TEMPO_CSS}
/* Layered, so a utility class on the host (absolute, fixed) still wins over relative. */
@layer components{:where([data-glass-host]){position:relative;isolation:isolate}}
/* Unlayered on purpose: once the glass draws, it must beat the host's own fill utilities. */
/* No grey flash on a tap: the glass answers the press itself. */
[data-glass-host],[data-glass-anchor]{-webkit-tap-highlight-color:transparent}
[data-glass-host][data-glass-ready]{background:transparent!important;border-color:transparent!important;box-shadow:none!important;-webkit-backdrop-filter:none!important;backdrop-filter:none!important}
[data-glass-host][data-glass-ready][data-glass-native]::before{content:"";position:absolute;inset:0;border-radius:inherit;pointer-events:none;z-index:-2;backdrop-filter:blur(6px) saturate(1.25);-webkit-backdrop-filter:blur(6px) saturate(1.25)}
[data-glass-host][data-glass-ready][data-glass-native]>canvas{opacity:.79}
@keyframes glass-marquee{to{transform:translateX(-50%)}}
[data-glass-marquee]{animation:glass-marquee var(--glass-marquee-duration,5s) linear infinite}
/* Swapped labels and icons rise from a soft blur; a check draws itself in. */
@keyframes glass-in{from{opacity:0;filter:blur(3px);transform:translateY(4px)}}
[data-glass-in]{animation:glass-in var(--glass-swap-time,.38s) var(--glass-swap-ease,cubic-bezier(.2,.8,.2,1)) both}
/* What a button says changes letter by letter, each letter out of a blur and the dark (GlassSwap). */
@keyframes glass-letter{from{opacity:0;filter:blur(10px) brightness(0)}}
[data-glass-letter]{animation:glass-letter var(--glass-letter-time,.4s) var(--glass-letter-ease,ease-out) both;animation-delay:calc(var(--glass-c,0) * .01s)}
@keyframes glass-draw{from{stroke-dashoffset:25}}
[data-glass-draw]{stroke-dasharray:25;animation:glass-draw .42s cubic-bezier(.65,0,.35,1) .12s both}
@keyframes glass-spin{to{transform:rotate(1turn)}}
[data-glass-spin]{animation:glass-spin .8s linear infinite}
[data-glass-ready] [data-glass-fallback]{visibility:hidden}
/* A hidden fallback stops moving too. Its marquee ran on unseen, on the main thread, and made the browser work out the page's layers again on every frame of anything else on the page. */
[data-glass-ready] [data-glass-fallback] [data-glass-marquee]{animation:none}
/* Reduced motion keeps what is not movement: a swap fades, a spinner breathes instead of turning. */
@keyframes glass-fade{from{opacity:0}}
@keyframes glass-breathe{50%{opacity:.35}}
@media (prefers-reduced-motion:reduce){[data-glass-marquee],[data-glass-draw]{animation:none}[data-glass-in],[data-glass-letter]{animation:glass-fade .15s ease-out both}[data-glass-spin]{animation:glass-breathe 1.6s ease-in-out infinite}}
`;

/** Injects GLASS_CSS once (React 19 hoists and dedupes `<style href precedence>`). */
export function GlassStyles() {
	return (
		<style href="liquid-glass" precedence="default">
			{GLASS_CSS}
		</style>
	);
}

export function GlassLayer({
	material = "clear",
	droplet = "none",
	tint = 0.6,
	blur = 0,
	backdrop,
	live = false,
	slack = 0,
	except,
	trigger,
	disabled = false,
	swell = true,
	staticLighting = false,
	pulse,
	pulseHold,
	pull = true,
	restHeight,
	optics,
}: GlassLayerProps) {
	const canvasRef = useRef<HTMLCanvasElement>(null);
	// The droplet mode changes without rebuilding the glass, so the change itself animates.
	const dropletRef = useRef(droplet);

	// The room in the picture of the page, each way (`slack`), as two numbers: an object written in place is a new one on every render.
	const roomX = Math.max(0, typeof slack === "number" ? slack : (slack.x ?? 0));
	const roomY = Math.max(0, typeof slack === "number" ? slack : (slack.y ?? 0));
	const fixedWidth = typeof slack === "object" && !!slack.fixedWidth;
	// Tint, frost and optics are read on every frame: changing them redraws, never rebuilds.
	const tuneRef = useRef({ tint, blur, optics, restHeight });

	const pokeRef = useRef<(() => void) | null>(null);
	useEffect(() => {
		dropletRef.current = droplet;
		tuneRef.current = { tint, blur, optics, restHeight };
		pokeRef.current?.();
	}, [droplet, tint, blur, optics, restHeight]);
	// A pulse plays when the value changes, never for the one the glass was mounted with.
	const pulseRef = useRef<(() => void) | null>(null);
	const pulseHoldRef = useRef(pulseHold);
	pulseHoldRef.current = pulseHold;
	// The droplet splitting off or melting in: the glass swells once, as under a hover.
	const nodRef = useRef<(() => void) | null>(null);
	const lastDroplet = useRef(droplet);
	useEffect(() => {
		const from = lastDroplet.current;
		lastDroplet.current = droplet;
		if (from !== droplet && from !== "none" && droplet !== "none")
			nodRef.current?.();
	}, [droplet]);
	const lastPulse = useRef(pulse);
	useEffect(() => {
		if (Object.is(lastPulse.current, pulse)) return;
		lastPulse.current = pulse;
		pulseRef.current?.();
	}, [pulse]);

	useEffect(() => {
		const canvas = canvasRef.current;
		const host = canvas?.parentElement;
		const ctx = canvas?.getContext("2d");
		const engine = disabled ? null : getGlassEngine();
		if (!canvas || !host || !ctx || !engine) return;

		const clear = material === "clear";
		let w = 0;
		let h = 0;
		let hasDroplet = false;
		/** The host's own corner radius in px; null = a pill. */
		let corner: number | null = null;
		/** Its four corners where they differ (top left, top right, bottom right, bottom left), in px; null = all `corner`. */
		let corners: [number, number, number, number] | null = null;
		let surface: Rgb = [1, 1, 1];
		// Colours come from the host's own CSS (rest, hover, selected…) and cross-fade.
		let color: [Rgb, Rgb] = [
			[1, 1, 1],
			[1, 1, 1],
		];
		let border: [Rgb, Rgb] | null = null;
		/** Clear glass: opacity of the optional rim line (GlassOptics). */
		let borderAlpha = 1;
		/** Clear glass: the optional outline on its very edge (GlassOptics). */
		let outline: { color: Rgb; alpha: number } | null = null;
		/** Clear glass: the tint ended up dark (optics.dark applies). */
		let darkGlass = false;
		let colorT = 1;
		let unpaintable = false;
		let sampled = false;
		let pressed = false;
		let hovered = false;
		let ready = false;
		const page = {
			canvas: document.createElement("canvas"),
			ctx: null as CanvasRenderingContext2D | null,
			key: "",
			at: 0,
			stale: true,
			/** The surface colour the picture was last filled with. */
			fill: "",
			// Where the glass and the page were when the picture was taken, and what the walk found:
			// elements pinned to the viewport, and whether everything else scrolls as one piece.
			size: "",
			lx: 0,
			ly: 0,
			sx: 0,
			sy: 0,
			pinned: [] as Element[],
			/** Those of them the glass touched when the picture was taken, the only ones painted into it, and where, measured from the glass's place then. */
			painted: [] as Element[],
			pins: [] as {
				left: number;
				top: number;
				right: number;
				bottom: number;
			}[],
			rigid: false,
			// A picture with room to spare (`slack`): how much each way (device px), the scale and offset
			// it was drawn at, and the part of the page it holds, measured from where the glass was.
			ex: 0,
			ey: 0,
			a: 1,
			d: 1,
			e: 0,
			f: 0,
			box: { left: 0, top: 0, right: 0, bottom: 0 },
			/** The size of the glass's canvas and the place the picture was read from, the last time it was. */
			read: "",
			/** A scroll asked for the frame being drawn: the page went by as one piece, nothing behind the glass changed. */
			scrolled: false,
			timer: 0,
			/** The glass this one melted into when the picture was taken (COHESION): left out of it. */
			near: undefined as Element[] | undefined,
		};
		const press: Spring = { x: 0, v: 0 };
		const growX: Spring = { x: 0, v: 0 };
		const growY: Spring = { x: 0, v: 0 };
		const scale: Spring = { x: 1, v: 0 };
		const drop: Spring = { x: 0, v: 0 };
		// A row of droplets (more than one `data-glass-drop`): where each one rests, from the host's
		// centre, and its radius; how far the body pulls back for them; one spring each, and the
		// seconds since they were let out (BUD).
		let buds: { x: number; y: number; r: number; el: HTMLElement }[] = [];
		/** What each droplet's element was last told (see `ride`). */
		const rode: string[] = [];
		// A droplet's own element rides with it: where it is from its place, its size, how far out it is.
		const ride = (i: number, dx: number, size: number, out: number) => {
			const key = `${dx.toFixed(1)}|${size.toFixed(3)}|${out.toFixed(3)}`;
			if (rode[i] === key) return;
			rode[i] = key;
			const style = buds[i]?.el.style;
			if (!style) return;
			style.setProperty("--glass-drop-x", `${dx.toFixed(1)}px`);
			style.setProperty("--glass-drop-size", size.toFixed(3));
			style.setProperty("--glass-drop-out", out.toFixed(3));
		};
		let budPull = 0;
		let budClock = 0;
		const budSprings: Spring[] = [];
		/** How much the droplet is on its way in (0–1), eased: the bridge is held flat then (see the lens). */
		let closing = 0;
		// A pulse: seconds of its swell left, and how much the content bends with it (0–1).
		let settle = 0;
		/** A nod: seconds left of a hover's swell alone (the droplet splitting off or melting in). */
		let nod = 0;
		/** A nod asked for while the droplet is still on its way in: it plays once the two are one body. */
		let nodDue = false;
		const playNod = () => {
			nodDue = false;
			// Hovered, the hover swell is at rest already: its springs are pushed instead (a pulse's push).
			if (hovered) {
				growX.v += PULSE_KICK.x;
				growY.v += PULSE_KICK.y;
			} else nod = PULSE;
		};
		let bend = 0;
		/** The swell the glass is settling at (0–1, eased): the content bends by what is beyond it, so it is even once the glass holds still. */
		let bendFrom = 0;
		let bent = "";
		/** What this canvas carries to undo a pull's stretch of the host: its `scale`, and the point it is taken about. */
		let unstretched = "";
		let unstretchedAt = "";
		const setBend = (next: string) => {
			if (bent === next) return;
			bent = next;
			if (next) host.style.setProperty("--glass-bend", next);
			else host.style.removeProperty("--glass-bend");
		};
		const maxScale = () => 1 + (2 * MAX_GROW_PX) / Math.max(w, 1);
		const view: GlassView = {
			canvas,
			ctx,
			dirty: true,
			visible: false,
			staticLighting,
			// What this glass is, for the light of a press (see GLOW in engine.ts): one that swells is a
			// button and takes the flash of a press; one that holds still (a card) is a surface.
			button: swell,
			// A button is pulled after the pointer that holds it (PULL); glass that holds still (a card) is not.
			pull: pull && swell,
			grow: 1,
			step: (dt, still) => {
				if (still) {
					press.x = growX.x = growY.x = press.v = growX.v = growY.v = 0;
					drop.x = hasDroplet && dropletRef.current === "apart" ? 1 : 0;
					drop.v = 0;
					for (const b of budSprings) {
						b.x = drop.x;
						b.v = 0;
					}
					closing = drop.x ? 0 : 1;
					bendFrom = hovered ? 1 : 0;
					settle = nod = bend = 0;
					nodDue = false;
					setBend("");
					scale.x = 1;
					view.grow = 1;
					if (colorT !== 1) view.dirty = true;
					colorT = 1;
					return false;
				}
				const greeting = settle > 0;
				settle = Math.max(0, settle - dt);
				const nodding = nod > 0;
				nod = Math.max(0, nod - dt);
				const hov = hovered || greeting || nodding ? 1 : 0;
				// A pulse swells the glass as a press does, on top of the hover.
				// (A pointer that holds the glass to pull it keeps it pressed outside it too.)
				const down = pressed || (swell && view.held === true) || greeting;
				const target = down
					? Math.min(PRESS_SCALE, maxScale())
					: hov
						? Math.min(HOVER_SCALE, maxScale())
						: 1;
				const a = stepSpring(press, down ? 1 : 0, SPRINGS.press, dt);
				const b = stepSpring(growX, hov, SPRINGS.hoverX, dt);
				const c = stepSpring(growY, hov, SPRINGS.hoverY, dt);
				const d = stepSpring(scale, target, SPRINGS.press, dt);
				const apart =
					dropletRef.current === "apart" && view.visible && !pressed;
				const row = buds.length > 0;
				let e = hasDroplet
					? stepSpring(
							drop,
							apart ? 1 : 0,
							row
								? apart
									? SPRINGS.budBody
									: SPRINGS.budIn
								: apart
									? SPRINGS.dropletOut
									: SPRINGS.dropletIn,
							dt,
						)
					: false;
				// The row: the body pulls back first, then the droplets come out, one a moment after the other.
				budClock = row && apart ? budClock + dt : 0;
				for (let i = 0; i < buds.length; i++) {
					const spring = budSprings[i] ?? { x: 0, v: 0 };
					budSprings[i] = spring;
					const out =
						apart &&
						budClock >= BUD.wait + (i ? BUD.lead + (i - 1) * BUD.stagger : 0);
					if (
						stepSpring(
							spring,
							out ? 1 : 0,
							out ? SPRINGS.budOut : SPRINGS.budIn,
							dt,
						) ||
						(apart && !out)
					)
						e = true;
				}
				closing = clamp(closing + (apart ? -1 : 1) * dt * 12);
				if (nodDue && (apart || drop.x < NOD_AT)) playNod();
				// The content follows the glass while the pulse lasts, and lets go as it settles.
				bend = clamp(
					bend +
						((greeting ? 1 : 0) - bend) *
							Math.min(1, dt * (greeting ? PULSE_BEND.in : PULSE_BEND.out)),
				);
				if (!greeting && bend < 0.004) bend = 0;
				bendFrom = clamp(
					bendFrom +
						(hov - bendFrom) *
							Math.min(
								1,
								dt * (hov > bendFrom ? PULSE_BEND.even : PULSE_BEND.back),
							),
				);
				const by = bend * PULSE_BEND.amount * 2 * HOVER_GROW;
				setBend(
					bend
						? `${(1 + (by * (growX.x - bendFrom) * h) / Math.max(w, 1)).toFixed(4)} ${(1 + by * (growY.x - bendFrom)).toFixed(4)}`
						: "",
				);
				// The engine writes the host's scale: this, times the stretch of a pull.
				view.grow = scale.x;
				const fading = 1 - colorT > 0.004;
				colorT = fading ? colorT + (1 - colorT) * Math.min(1, dt * 14) : 1;
				return (
					a ||
					b ||
					c ||
					d ||
					e ||
					greeting ||
					nodding ||
					nodDue ||
					bend > 0 ||
					fading ||
					(clear && live && view.visible)
				);
			},
			lens: (refresh) => {
				if (refresh) {
					w = host.offsetWidth;
					h = host.offsetHeight;
					// The glass takes the host's corners (`rounded-lg`); round enough is a pill.
					const style = getComputedStyle(host);
					const pxOf = (rounding: string) =>
						rounding.endsWith("%")
							? (Math.min(w, h) * parseFloat(rounding)) / 100
							: parseFloat(rounding) || 0;
					const px = pxOf(style.borderTopLeftRadius);
					corner = px >= Math.min(w, h) / 2 - 0.5 ? null : px;
					// A host whose corners differ (`rounded-t-2xl`) keeps each its own.
					const four: [number, number, number, number] = [
						px,
						pxOf(style.borderTopRightRadius),
						pxOf(style.borderBottomRightRadius),
						pxOf(style.borderBottomLeftRadius),
					];
					corners =
						corner !== null && four.some((r) => Math.abs(r - px) > 0.01)
							? four
							: null;
					// The droplet: a direct child marked `data-glass-drop`, laid out by its owner at the end.
					const had = hasDroplet;
					const marked =
						dropletRef.current === "none"
							? []
							: ([...host.children].filter((c) =>
									c.hasAttribute("data-glass-drop"),
								) as HTMLElement[]);
					hasDroplet = marked.length > 0;
					// More than one is a row (BUD): each rests where its own element is laid out, the nearest first.
					buds =
						marked.length > 1
							? marked
									.map((el) => ({
										x:
											el.offsetLeft +
											host.clientLeft +
											el.offsetWidth / 2 -
											w / 2,
										y:
											el.offsetTop +
											host.clientTop +
											el.offsetHeight / 2 -
											h / 2,
										r: el.offsetWidth / 2,
										el,
									}))
									.sort((a, b) => a.x - b.x)
									.slice(0, 4)
							: [];
					// The body ends as far before the first droplet as the droplets are from each other.
					rode.length = 0;
					const [first, second] = buds;
					budPull =
						first && second
							? Math.max(
									0,
									w / 2 -
										(first.x -
											first.r -
											Math.max(0, second.x - second.r - first.x - first.r)),
								)
							: 0;
					// Springs step before shapes are read: one more frame lets the droplet start moving.
					if (hasDroplet !== had) engine.wake();
					const s = engine.resolveColor(surfaceColorOf(host.parentElement));
					surface = [s[0], s[1], s[2]];
					if (clear) {
						const o = tuneRef.current.optics;
						const luminance =
							0.2126 * surface[0] + 0.7152 * surface[1] + 0.0722 * surface[2];
						// Yours first; on a dark page, the dark glass's own colour before plain black.
						const custom =
							o?.tintColor ||
							getComputedStyle(host).getPropertyValue("--glass-tint").trim() ||
							(luminance > 0.5 ? "" : (o?.dark?.tintColor ?? ""));
						const t = custom ? engine.resolveColor(custom) : null;
						const tc: Rgb = t
							? [t[0], t[1], t[2]]
							: luminance > 0.5
								? [1, 1, 1]
								: [0, 0, 0];
						// Light or dark glass: lets the host pick a readable text colour (data-[glass-tone=…]:).
						const tone =
							0.2126 * tc[0] + 0.7152 * tc[1] + 0.0722 * tc[2] > 0.5
								? "light"
								: "dark";
						if (host.dataset.glassTone !== tone) host.dataset.glassTone = tone;
						darkGlass = tone === "dark";
						color = [tc, tc];
						// An optional line just inside the rim.
						const line = darkGlass ? { ...o, ...o?.dark } : o;
						const bc =
							line?.borderColor && (line.borderAlpha ?? 0) > 0
								? engine.resolveColor(line.borderColor)
								: null;
						border = bc
							? [
									[bc[0], bc[1], bc[2]],
									[bc[0], bc[1], bc[2]],
								]
							: null;
						borderAlpha = bc ? clamp((line?.borderAlpha ?? 0) * bc[3]) : 1;
						const oc =
							(line?.outlineAlpha ?? 0) > 0
								? engine.resolveColor(line?.outlineColor || "#000000")
								: null;
						outline = oc
							? {
									color: [oc[0], oc[1], oc[2]],
									alpha: clamp((line?.outlineAlpha ?? 0) * oc[3]),
								}
							: null;
						colorT = 1;
						sampled = true;
					} else {
						// Read the host's own fill and border with the glass briefly lifted.
						const had = "glassReady" in host.dataset;
						const transition = host.style.transition;
						host.style.transition = "none";
						if (had) delete host.dataset.glassReady;
						const st = getComputedStyle(host);
						const fill = engine.resolveColor(st.backgroundColor);
						const bw =
							st.borderTopStyle === "solid"
								? parseFloat(st.borderTopWidth) || 0
								: 0;
						const bc = engine.resolveColor(st.borderTopColor);
						const cannot =
							st.backgroundImage !== "none" ||
							(st.borderTopStyle !== "solid" && st.borderTopStyle !== "none");
						if (had) {
							host.dataset.glassReady = "";
							void getComputedStyle(host).backgroundColor;
						}
						host.style.transition = transition;
						const next = mixRgb(surface, [fill[0], fill[1], fill[2]], fill[3]);
						const nextBorder: Rgb | null =
							bw > 0 && bc[3] > 0.02
								? mixRgb(next, [bc[0], bc[1], bc[2]], bc[3])
								: null;
						unpaintable = cannot || (fill[3] < 0.02 && !nextBorder);
						const now = sampled ? mixRgb(color[0], color[1], colorT) : next;
						const nowBorder =
							sampled && border
								? mixRgb(border[0], border[1], colorT)
								: (nextBorder ?? next);
						const changed =
							sampled &&
							(now.some((v, i) => Math.abs(v - (next[i] ?? v)) > 0.004) ||
								!!border !== !!nextBorder);
						color = [now, next];
						border = nextBorder ? [nowBorder, nextBorder] : null;
						colorT = changed ? 0 : 1;
						sampled = true;
						if (changed) engine.wake();
					}
				}
				if (w < 2 || h < 2) return null;
				if (unpaintable) {
					if (ready) {
						ready = false;
						delete host.dataset.glassReady;
					}
					return null;
				}
				// The host itself is scaled; the glass inside the canvas is divided by that scale.
				const p = clamp(press.x, -0.12, 1.15);
				const s = Math.max(0.5, scale.x);
				const k = lerp(1, Math.min(PRESS_SCALE, maxScale()), p) / s;
				const grow = (h * HOVER_GROW) / s;
				const row = buds.length > 0;
				const t = hasDroplet ? clamp(drop.x, 0, row ? 1.2 : 1.06) : 0;
				const pull = row ? budPull * t : h * (1 + DROPLET_GAP) * t;
				// The glass is shaded for this height: its own, or the one it has at rest (`restHeight`).
				const sh = Math.max(1, tuneRef.current.restHeight ?? h);
				const hy = (h / 2) * k + grow * growY.x;
				// Swollen, the droplet's end sits a little off the body's. It joins it as the two
				// become one, or the end would jump when the droplet goes (the spring's last
				// ripple brings it back for a moment).
				const dropX =
					(w / 2 - h / 2) * k +
					grow * lerp(growX.x - growY.x, growX.x * 0.5, smooth(0, 0.15, t));
				// The canvas keeps 8px beside the glass and 10px above it, and more whenever the glass
				// swells past that (a push while it is already swollen): its end is never cut off.
				// A row's droplets rest inside the host; the canvas keeps room for the furthest one's swing past its place.
				const swing = row
					? Math.ceil(
							((buds.at(-1)?.x ?? 0) - (w / 2 - budPull)) * BUD.overshoot,
						) + 2
					: 0;
				const reach = Math.max(
					(w / 2) * k + grow * growX.x,
					!row && t > 0.001 ? dropX + hy : 0,
				);
				// A pull stretches the host. That stretch is undone on this canvas and drawn by the glass
				// itself: it stays a pill with round ends, as long and as thin as the pull makes it, and
				// bends what really lies behind it (not a picture of it, pulled out of shape with the host).
				const px = view.pulled?.sx ?? 1;
				const py = view.pulled?.sy ?? 1;
				// Room for the longest a pull can make it, taken once: a canvas that changed size on
				// every frame of a pull would be painted from scratch each time.
				const most =
					px === 1 && py === 1
						? 0
						: Math.max(w, h) <= PULL.smallUntil
							? PULL.smallStretchMax
							: PULL.stretchMax;
				// A button also keeps room for its side of a bridge to glass it melts into (COHESION).
				const melt = swell ? Math.ceil(cohesionSoftness(h) / 4) + 3 : 0;
				// A drop shadow tuned softer or further than the kit's own (GlassOptics) needs more room
				// below and beside the glass; the kit's own keeps the room it always had.
				const tuned = tuneRef.current.optics;
				const cast = (tuned?.shadow ?? 1) > 0;
				const softly =
					(swell ? 34 : 34 * 0.6) *
					Math.max(0.05, tuned?.shadowSoftness ?? 1) *
					1.5;
				const below =
					((swell ? 22 : 22 * 0.5) *
						Math.max(0, tuned?.shadowOffset ?? 1) *
						1.6 +
						softly) /
					DESIGN_HEIGHT;
				const beside =
					cast && (tuned?.shadowSoftness ?? 1) > 1
						? Math.ceil((sh * softly) / DESIGN_HEIGHT) + 8
						: 0;
				// A bezel (see GlassOptics.bendMode): its bevel's width and the pull at the very edge, in px.
				const bevelWidth =
					tuned?.bendMode !== "bezel"
						? 0
						: tuned.bendDepth === undefined
							? Math.min(0.3 * Math.min(w, h), 36)
							: (clamp(tuned.bendDepth) * Math.min(w, h)) / 2;
				const bezel =
					bevelWidth > 0
						? {
								depth: bevelWidth,
								bend: (tuned?.refraction ?? 2) * 0.5 * bevelWidth,
								zoom: tuned?.zoom,
								split: 0.2 * Math.max(0, tuned?.dispersion ?? 0.6),
								shine: tuned?.rimShine,
							}
						: undefined;
				// (One that bends the other way reads the page past its own edge: room for that.)
				const outward =
					bezel && bezel.bend < 0 ? Math.ceil(-bezel.bend) + 2 : 0;
				const padX = Math.max(
					8,
					Math.ceil(reach * (1 + most) - w / 2 + 2),
					melt,
					swing,
					beside,
					outward,
				);
				const above = Math.max(
					10,
					Math.ceil(hy * (1 + most) - h / 2 + 2),
					melt,
					Math.ceil(beside / 3),
					outward,
				);
				// Below the glass the canvas keeps room for its drop shadow. Glass that casts none (a card:
				// its shadow is CSS) needs no more there than above it, and a canvas that much smaller is
				// that much less to paint, upload, shade and copy on every frame.
				const padBottom = Math.max(
					!cast
						? above
						: Math.round(sh * Math.max(0.8, below + 0.08) + 4) +
								(beside ? 8 : 0),
					outward,
				);
				// Glass that grows keeps its canvas to steps of GROW: the rest of a step is spare room above it.
				const padTop =
					above +
					(roomX > 0 || roomY > 0
						? (GROW - ((Math.ceil(h) + above + padBottom) % GROW)) % GROW
						: 0);
				// Glass that grows sideways keeps its canvas's width to steps of GROW_WIDE: the rest of a step is spare room past its right edge.
				const spare =
					roomX > 0 && !fixedWidth
						? (GROW_WIDE - ((Math.ceil(w) + 2 * padX) % GROW_WIDE)) % GROW_WIDE
						: 0;
				const origin = `${padX + w / 2}px ${padTop + h / 2}px`;
				const undo =
					px === 1 && py === 1
						? ""
						: `${(1 / px).toFixed(6)} ${(1 / py).toFixed(6)}`;
				if (undo !== unstretched || (undo && origin !== unstretchedAt)) {
					canvas.style.transformOrigin = unstretchedAt = origin;
					canvas.style.scale = unstretched = undo;
				}
				const rect = host.getBoundingClientRect();
				const pc = clamp(press.x);
				const unit = sh / DESIGN_HEIGHT;
				const bevel = lerp(DESIGN_HEIGHT * 0.42, 62, pc);
				// Square corners swell with the glass.
				const radius = corner === null ? 999 : corner * (hy / (h / 2));
				const each = corners
					? (corners.map((r) => r * (hy / (h / 2))) as [
							number,
							number,
							number,
							number,
						])
					: undefined;
				const { tint, blur, optics: o } = tuneRef.current;
				// The engine scales the shadow with the light too; divide it back out, so they tune apart.
				const strength = Math.max(clamp(o?.light ?? 1, 0, 3), 1e-4);
				// The gooey bridge opens as the droplet leaves and closes once it has snapped.
				const bridge =
					h * 0.34 * py * smooth(0, 0.15, t) * (1 - smooth(0.8, 1, t));
				// On its way in, the droplet ends up inside the body's end, and a bridge that soft would
				// swell that end past the body (it grew, then shrank as the droplet went). There the
				// bridge only fills the dip between the two: the end stays as tall as the rest.
				const dip = Math.hypot(hy * py, (pull * k * px) / 2) - hy * py;
				// A row: the first droplet swells where it belongs, as the body's end passes it; the others
				// leave its far side, small, and grow on the way to their own places. Their elements ride along.
				const droplets = !row
					? undefined
					: buds.flatMap((b, i) => {
							const d = Math.min(budSprings[i]?.x ?? 0, 1 + BUD.overshoot);
							const size = lerp(
								BUD.seed,
								1,
								smooth(0, Math.min(1, BUD.grown + i * BUD.grownStep), d),
							);
							const x = lerp(
								lerp(buds[0]?.x ?? b.x, b.x, clamp(BUD.from)),
								b.x,
								d,
							);
							ride(i, x - b.x, size, clamp(d));
							if (d <= 0.001) return [];
							const soft =
								sh *
								BUD.softness *
								smooth(0, 0.15, d) *
								(1 - smooth(0.8, 1, d));
							// On its way in a droplet is let go of sooner: its bridge would swell the body's end.
							return [
								{ x, y: b.y, r: b.r * size, k: soft * (1 - 0.6 * closing) },
							];
						});
				return {
					// The canvas is placed against the padding box; the glass is measured on the border box.
					left: -padX - host.clientLeft,
					top: -padTop - host.clientTop,
					width: w + 2 * padX + spare,
					height: h + padTop + padBottom,
					unit,
					cx: padX + w / 2,
					cy: padTop + h / 2,
					hx: ((w / 2 - pull / 2) * k + grow * growX.x) * px,
					hy: hy * py,
					radius,
					corners: each,
					bodyX: (-pull / 2) * k * px,
					droplets,
					droplet:
						!row && t > 0.001
							? {
									x: dropX * px,
									r: hy * py,
									k: lerp(bridge, Math.min(bridge, 4 * dip), closing),
								}
							: undefined,
					// Shading bands deeper than a square corner would meet in diagonal seams: the bevel
					// stays within the corner, and the bend keeps the depth it has on a pill.
					bevel:
						(corner === null ? bevel : Math.min(bevel, (radius / unit) * 1.2)) *
						Math.max(0.05, o?.bevel ?? 1),
					band:
						corner === null || hasDroplet
							? undefined
							: bevel * 0.35 * Math.max(0.05, o?.bendDepth ?? 1),
					shadow:
						(0.12 * lerp(0.55, 1, pc) * Math.max(0, o?.shadow ?? 1)) / strength,
					shadowSoftness:
						34 * lerp(0.6, 1, pc) * Math.max(0.05, o?.shadowSoftness ?? 1),
					shadowOffset:
						22 * lerp(0.5, 1, pc) * Math.max(0, o?.shadowOffset ?? 1),
					shadowFlush: o?.shadowFlush,
					strength,
					tune: o && {
						rim: o.rim,
						rimWidth: o.rimWidth,
						fresnel: o.fresnel,
						inner: o.inner,
						reflection: o.reflection,
						caustic: o.caustic,
						mirror: o.mirror,
						bendCurve: o.bendCurve,
						bendDepth: o.bendDepth,
						saturation: o.saturation,
						frostEdge: o.frostEdge,
					},
					color: mixRgb(color[0], color[1], colorT),
					border: border ? mixRgb(border[0], border[1], colorT) : undefined,
					borderAlpha: clear ? borderAlpha : undefined,
					borderWidth: clear ? o?.borderWidth : undefined,
					outline:
						clear && outline
							? { ...outline, width: Math.max(0, o?.outlineWidth ?? 1) }
							: undefined,
					surface,
					edgeClear: 0.2,
					cursorLight: !staticLighting && (o?.cursorLight ?? true),
					pointerLight: !staticLighting,
					// What the rim of clear glass mirrors: the page around it. Tinted glass mirrors nothing.
					reflection: !clear
						? undefined
						: {
								height: sh,
								live,
								paint: (around, reach) => {
									const r = host.getBoundingClientRect();
									const box = {
										left: r.left + (r.width - w) / 2 - padX,
										top: r.top + (r.height - h) / 2 - padTop,
										width: w + 2 * padX + spare,
										height: h + padTop + padBottom,
									};
									drawAround(
										around,
										(backdrop ? host.closest(backdrop) : null) ?? document.body,
										box,
										reach,
										{
											skip: (el) =>
												el === host ||
												el.hasAttribute("data-glass-skip") ||
												(!!except && el.matches(except)),
											onStale: dirty,
										},
									);
								},
							},
					refraction: clear
						? {
								paint: (back) => {
									back.translate(padX, padTop);
									const fill = rgbCss(surface);
									const recoloured = fill !== page.fill;
									page.fill = fill;
									back.fillStyle = fill;
									back.fillRect(
										-padX,
										-padTop,
										w + 2 * padX + spare,
										h + padTop + padBottom,
									);
									const root =
										(backdrop ? host.closest(backdrop) : null) ?? document.body;
									const r = host.getBoundingClientRect();
									const lx = r.left + (r.width - w) / 2;
									const ly = r.top + (r.height - h) / 2;
									const target = back.canvas;
									const key = `${target.width}:${target.height}:${Math.round(lx * 2)}:${Math.round(ly * 2)}:${Math.round(scrollX)}:${Math.round(scrollY)}`;
									const now = performance.now();
									if (!page.ctx) page.ctx = page.canvas.getContext("2d");
									const region = {
										left: lx - padX,
										top: ly - padTop,
										right: lx + w + padX,
										bottom: ly + h + padBottom,
									};
									// How far the glass has gone over the page since the picture was taken.
									const dx = lx - page.lx + scrollX - page.sx;
									const dy = ly - page.ly + scrollY - page.sy;
									// Scrolling with the page, the glass keeps the same page behind it: the picture it has
									// is still right. Not when something in it moves by itself, or is pinned to the
									// viewport (a sticky header) and is in what the glass reads: in the page as it is
									// now, or in the picture, where it was painted when that was taken.
									// Without a scroll since, what is pinned is as still as the rest of the page: the
									// picture is only short of a pinned element the glass has come to since (it holds
									// those the glass touched when it was taken, and no other).
									const touching = page.pinned.filter((el) => {
										const b = el.getBoundingClientRect();
										return (
											b.width > 0 &&
											b.height > 0 &&
											b.right > region.left &&
											b.left < region.right &&
											b.bottom > region.top &&
											b.top < region.bottom
										);
									});
									const still =
										scrollX === page.sx && scrollY === page.sy
											? touching.every((el) => page.painted.includes(el))
											: page.rigid &&
												!touching.length &&
												!page.pins.some(
													(b) =>
														b.right > dx - padX &&
														b.left < dx + w + padX &&
														b.bottom > dy - padTop &&
														b.top < dy + h + padBottom,
												);
									const rides =
										!live &&
										still &&
										page.size === `${target.width}:${target.height}` &&
										Math.abs(dx) < 0.05 &&
										Math.abs(dy) < 0.05;
									// A picture taken with room to spare (`slack`) still holds the page behind glass that
									// has moved or grown since, as long as all the glass reads lies inside it: the same
									// picture is read from where the glass now is. Under the same terms as a scroll.
									// The page is still (that is what `slack` says), so the picture's age is not held
									// against it: glass asked to draw again where it already was reads the one it has.
									const at = back.getTransform();
									const moved = key !== page.key;
									// (A twentieth of a px either way, as a scroll is given: glass with no room one way has not moved that way.)
									const holds =
										!live &&
										page.ex + page.ey > 0 &&
										still &&
										at.a === page.a &&
										at.d === page.d &&
										dx - padX > page.box.left - 0.05 &&
										dy - padTop > page.box.top - 0.05 &&
										dx + w + padX < page.box.right + 0.05 &&
										dy + h + padBottom < page.box.bottom + 0.05;
									const byScroll = page.scrolled;
									page.scrolled = false;
									// Glass this one melts into (COHESION) is the same body now: the picture leaves it out.
									if (page.near !== view.near) {
										page.near = view.near;
										page.stale = true;
									}
									// The page is re-painted when the glass moves over it, and at most every 120 ms otherwise.
									// `live` reads it again every frame at 60 Hz, and every second or third frame on a faster display.
									// Not while the page scrolls and the glass rides along (`carried`): nothing behind it
									// changes then, and a picture every 120 ms of a scroll is a hitch every 120 ms on a
									// phone. It takes one once the scroll has ended instead, for what the scroll brought in.
									// (Glass inside its picture takes the next one where it comes to rest, or at once
									// when the colour of the page itself has changed: a theme.)
									const aged = now - page.at > (live ? 12 : 120);
									const carried = rides && byScroll;
									const again =
										!!page.ctx &&
										(page.stale ||
											(holds
												? recoloured
												: (moved && !rides) || (aged && !carried)));
									clearTimeout(page.timer);
									page.timer = 0;
									if (page.ctx && again) {
										page.stale = false;
										page.key = key;
										page.at = now;
										page.size = `${target.width}:${target.height}`;
										page.lx = lx;
										page.ly = ly;
										page.sx = scrollX;
										page.sy = scrollY;
										const rx = live ? 0 : roomX;
										const ry = live ? 0 : roomY;
										const ex = Math.round(rx * at.a);
										const ey = Math.round(ry * at.d);
										page.ex = ex;
										page.ey = ey;
										page.a = at.a;
										page.d = at.d;
										page.e = at.e;
										page.f = at.f;
										page.box = {
											left: -padX - rx,
											top: -padTop - ry,
											right: w + padX + rx,
											bottom: h + padBottom + ry,
										};
										const reach = {
											left: region.left - rx,
											top: region.top - ry,
											right: region.right + rx,
											bottom: region.bottom + ry,
										};
										if (
											page.canvas.width !== target.width + 2 * ex ||
											page.canvas.height !== target.height + 2 * ey
										) {
											page.canvas.width = target.width + 2 * ex;
											page.canvas.height = target.height + 2 * ey;
										}
										const pc2 = page.ctx;
										pc2.setTransform(1, 0, 0, 1, 0, 0);
										pc2.clearRect(0, 0, page.canvas.width, page.canvas.height);
										pc2.setTransform(
											at.a,
											at.b,
											at.c,
											at.d,
											at.e + ex,
											at.f + ey,
										);
										const found = {
											pinned: [] as Element[],
											touched: false,
											loose: false,
											unreadable: false,
										};
										drawDom(pc2, root, {
											origin: { left: lx, top: ly },
											region: reach,
											// (What is pinned to the viewport is pictured where the glass itself is, not in the room around it.)
											pinnedIn: region,
											skip: (el) =>
												el === host ||
												el.hasAttribute("data-glass-skip") ||
												!!view.near?.includes(el) ||
												(!!except && el.matches(except)),
											onStale: () => {
												page.stale = true;
												view.dirty = true;
												engine.wake();
											},
											found,
										});
										host.toggleAttribute("data-glass-native", found.unreadable);
										page.pinned = found.pinned;
										page.rigid = !found.loose;
										page.painted = [];
										page.pins = [];
										for (const el of found.touched ? found.pinned : []) {
											const b = el.getBoundingClientRect();
											if (
												!(
													b.width > 0 &&
													b.height > 0 &&
													b.right > region.left &&
													b.left < region.right &&
													b.bottom > region.top &&
													b.top < region.bottom
												)
											)
												continue;
											page.painted.push(el);
											page.pins.push({
												left: b.left - lx,
												top: b.top - ly,
												right: b.right - lx,
												bottom: b.bottom - ly,
											});
										}
									}
									back.save();
									back.setTransform(1, 0, 0, 1, 0, 0);
									// Whole device pixels: the picture is not resampled on the way.
									const kept = holds && !again;
									const ox = kept
										? -Math.round(page.ex + page.a * dx + page.e - at.e)
										: -page.ex;
									const oy = kept
										? -Math.round(page.ey + page.d * dy + page.f - at.f)
										: -page.ey;
									back.drawImage(page.canvas, ox, oy);
									back.restore();
									// Away from where the picture was taken, or asked to draw again with one that has
									// aged: once the glass has been still for a moment it takes a picture of its own,
									// where it rests. One glass at a time (SETTLE). A scroll is no reason for glass with
									// room in its picture (the page is still by its own word); other glass that a scroll
									// carried along takes one picture after it.
									if (
										kept
											? !rides || (!byScroll && now - page.at > SETTLE.after)
											: carried && aged && !again
									) {
										whenSettled(
											(timer) => {
												page.timer = timer;
											},
											() => {
												page.stale = true;
												view.repaint = true;
												engine.wake();
											},
										);
									}
									// The same picture of the page, read from the same place as last time: the engine keeps its texture.
									const read = `${target.width}:${target.height}:${ox}:${oy}`;
									const shifted = read !== page.read;
									page.read = read;
									if (kept && shifted) movedAt = now;
									return again || recoloured || shifted;
								},
								refract: lerp(44, 37, pc) * Math.max(0, o?.refraction ?? 1),
								magnify: Math.max(0, o?.magnify ?? 0),
								dispersion: Math.max(0, o?.dispersion ?? 0.12),
								blurCenter: Math.max(0, o?.clearBlur ?? 0.35),
								blurEdge: Math.max(0, o?.clearBlurEdge ?? 2.2),
								frost: clamp(darkGlass ? (o?.dark?.tint ?? tint) : tint),
								blur,
								blurMix: o?.frostMix,
								radial:
									o?.bendMode === "radial"
										? 0.065 * Math.max(0, o?.refraction ?? 1)
										: undefined,
								bezel,
							}
						: undefined,
					screenX: rect.left + rect.width / 2,
					screenY: rect.top + rect.height / 2,
					// The host's scale on screen (its own and its ancestors'), without a pull's stretch, which the canvas undoes.
					scale: rect.width / Math.max(w * px, 1e-3),
				};
			},
			drawn: () => {
				if (ready) return;
				ready = true;
				host.dataset.glassReady = "";
			},
			lost: () => {
				ready = false;
				delete host.dataset.glassReady;
				view.grow = 1;
			},
		};

		const isDisabled = () => host.matches(":disabled, [aria-disabled='true']");
		const dirty = () => {
			view.dirty = true;
			engine.wake();
		};
		pokeRef.current = dirty;
		// The nod: a hover's swell alone, for PULSE seconds. A droplet melting in swells once it is
		// in: pushed while it is still out, its end would stick out past the body's.
		nodRef.current = () => {
			if (!swell || host.matches(":disabled")) return;
			if (hasDroplet && dropletRef.current === "merged" && drop.x >= NOD_AT)
				nodDue = true;
			else playNod();
			dirty();
		};
		// The pulse (see `pulse`): the glass swells as under a hover and a press at once, and lets
		// go. Hovered, its hover swell is at rest already: those springs are pushed, so it wobbles.
		pulseRef.current = () => {
			if (!swell || host.matches(":disabled")) return;
			if (hovered) {
				growX.v += PULSE_KICK.x;
				growY.v += PULSE_KICK.y;
			}
			settle = Math.max(0, pulseHoldRef.current ?? PULSE);
			// A button is lit as it swells, as by a press at its centre (the engine's rule, above GLOW).
			engine.light(view);
			dirty();
		};
		// (See `lightGlass`.)
		lightOf.set(host, () => {
			engine.light(view);
			dirty();
		});
		const unlit = () => lightOf.delete(host);
		const onDown = () => {
			if (!swell || isDisabled()) return;
			pressed = true;
			engine.wake();
		};
		const onUp = () => {
			pressed = false;
			engine.wake();
		};
		const onEnter = (e: PointerEvent) => {
			if (!swell || e.pointerType !== "mouse" || isDisabled()) return;
			hovered = true;
			dirty();
		};
		const onLeave = () => {
			pressed = false;
			hovered = false;
			dirty();
		};
		const target: HTMLElement =
			(trigger ? host.closest<HTMLElement>(trigger) : null) ?? host;
		if (target !== host) view.pressArea = target;
		if (swell) {
			hovered =
				!isDisabled() &&
				window.matchMedia("(hover:hover) and (pointer:fine)").matches &&
				target.matches(":hover");
			window.addEventListener("blur", onLeave);
			target.addEventListener("pointerdown", onDown);
			target.addEventListener("pointerup", onUp);
			target.addEventListener("pointercancel", onLeave);
			target.addEventListener("pointerenter", onEnter);
			target.addEventListener("pointerleave", onLeave);
		}
		const io = new IntersectionObserver(([entry]) => {
			view.visible = entry?.isIntersecting ?? false;
			dirty();
		});
		io.observe(host);
		const ro = new ResizeObserver(dirty);
		ro.observe(host);
		// The host's owner resized it by hand and says so (see the top of this file).
		host.addEventListener("glass-measure", dirty);
		const source = backdrop ? host.closest(backdrop) : null;
		const updateImage = (event: Event) => {
			if (
				!(event.target instanceof HTMLImageElement) ||
				host.contains(event.target)
			)
				return;
			if (event instanceof TransitionEvent && event.propertyName !== "opacity")
				return;
			page.stale = true;
			dirty();
		};
		source?.addEventListener("load", updateImage, true);
		source?.addEventListener("transitionend", updateImage);
		// Content changes (label, selected state) re-check the droplet and colours.
		const mo = new MutationObserver(dirty);
		mo.observe(host, {
			childList: true,
			attributes: true,
			attributeFilter: [
				"class",
				"disabled",
				"aria-pressed",
				"aria-checked",
				"aria-selected",
				"aria-expanded",
				"data-state",
			],
		});
		// A scroll never changes the glass: sizes and colours are not read again. When it is the page
		// that scrolls, the glass and what lies behind it go by together (`scrolled`). A box that
		// scrolls with the glass inside it is another matter: the glass has moved in the window and
		// the page around that box has not, so the picture is taken again (one with room to spare,
		// read from where the glass now is, would show the page sliding the wrong way). A box that
		// scrolls under the glass is read as the page behind still glass is, and one that scrolls
		// elsewhere on the page is nothing to the glass: it draws nothing.
		const onScroll = (e: Event) => {
			const box = e.target instanceof Element ? e.target : null;
			if (!box) page.scrolled = true;
			else if (box.contains(host)) page.stale = true;
			else {
				const a = box.getBoundingClientRect();
				const b = canvas.getBoundingClientRect();
				if (
					!(
						a.right > b.left &&
						a.left < b.right &&
						a.bottom > b.top &&
						a.top < b.bottom
					)
				)
					return;
			}
			view.repaint = true;
			engine.wake();
		};
		if (clear)
			addEventListener("scroll", onScroll, { passive: true, capture: true });
		engine.add(view);

		return () => {
			engine.remove(view);
			clearTimeout(page.timer);
			ctx.clearRect(0, 0, canvas.width, canvas.height);
			io.disconnect();
			ro.disconnect();
			host.removeEventListener("glass-measure", dirty);
			source?.removeEventListener("load", updateImage, true);
			source?.removeEventListener("transitionend", updateImage);
			delete host.dataset.glassNative;
			mo.disconnect();
			removeEventListener("scroll", onScroll, { capture: true });
			target.removeEventListener("pointerdown", onDown);
			target.removeEventListener("pointerup", onUp);
			target.removeEventListener("pointercancel", onLeave);
			window.removeEventListener("blur", onLeave);
			target.removeEventListener("pointerenter", onEnter);
			target.removeEventListener("pointerleave", onLeave);
			delete host.dataset.glassReady;
			delete host.dataset.glassTone;
			host.style.removeProperty("--glass-bend");
			for (const b of buds)
				for (const name of [
					"--glass-drop-x",
					"--glass-drop-size",
					"--glass-drop-out",
				])
					b.el.style.removeProperty(name);
			canvas.style.scale = "";
			pokeRef.current = null;
			pulseRef.current = null;
			nodRef.current = null;
			unlit();
		};
	}, [
		material,
		backdrop,
		live,
		roomX,
		roomY,
		fixedWidth,
		except,
		trigger,
		disabled,
		swell,
		staticLighting,
		pull,
	]);

	return (
		<>
			<GlassStyles />
			<canvas
				ref={canvasRef}
				aria-hidden
				style={{
					position: "absolute",
					zIndex: -1,
					maxWidth: "none",
					pointerEvents: "none",
					width: 0,
					height: 0,
				}}
			/>
		</>
	);
}

export default GlassLayer;
