import Clutter from "gi://Clutter";
import Gio from "gi://Gio";
import GLib from "gi://GLib";
import GObject from "gi://GObject";
import { Extension } from "resource:///org/gnome/shell/extensions/extension.js";
import * as Main from "resource:///org/gnome/shell/ui/main.js";

const api = `<node>
	<interface name="so.cap.RecordingControls">
		<method name="Begin">
			<arg type="s" direction="in"/>
			<arg type="b" direction="out"/>
		</method>
		<method name="Update">
			<arg type="b" direction="in"/>
			<arg type="s" direction="out"/>
		</method>
		<method name="End"/>
		<method name="FitCamera">
			<arg type="u" direction="in"/>
			<arg type="u" direction="in"/>
		</method>
	</interface>
</node>`;

const Filter = GObject.registerClass(
	class CapPhysicalOnly extends Clutter.Effect {
		vfunc_pick(context) {
			if (this.reveal) this.get_actor()?.continue_pick(context);
		}
		vfunc_paint(_node, context, _flags) {
			const actor = this.get_actor();
			const framebuffer = context.get_framebuffer();
			// Mutter paints MemFd monitor shares separately, even while the bar
			// is on the shared display. Never continue into a clone or offscreen pass.
			if (
				!actor ||
				!framebuffer ||
				actor.is_in_clone_paint() ||
				!actor
					.peek_stage_views()
					.some((view) => view.get_framebuffer() === framebuffer)
			) {
				if (this.probing && framebuffer && actor && !actor.is_in_clone_paint())
					this.separatePaint = true;
				return;
			}
			if (this.probing) this.localPaint = true;
			if (this.reveal) actor.continue_paint(context);
		}
	},
);

function place(window) {
	const monitor = Main.layoutManager.primaryMonitor;
	if (!monitor) return;
	const r = window.get_frame_rect();
	const x = monitor.x + Math.round((monitor.width - r.width) / 2);
	const y = monitor.y + monitor.height - r.height - 24;
	window.move_frame(true, x, y);
}

function fitCamera(window, width, height) {
	const monitor = window.get_monitor();
	const rect = window.get_frame_rect();
	if (
		monitor < 0 ||
		Math.abs(width - rect.width) > 1 ||
		Math.abs(height - rect.height) > 1
	)
		return;
	const area = window.get_work_area_for_monitor(monitor);
	const x = Math.max(
		area.x,
		Math.min(rect.x, area.x + area.width - rect.width),
	);
	const y = Math.max(
		area.y,
		Math.min(rect.y, area.y + area.height - rect.height),
	);
	if (x !== rect.x || y !== rect.y) window.move_frame(true, x, y);
}

function connectionPid(owner) {
	return Gio.DBus.session
		.call_sync(
			"org.freedesktop.DBus",
			"/org/freedesktop/DBus",
			"org.freedesktop.DBus",
			"GetConnectionUnixProcessID",
			new GLib.Variant("(s)", [owner]),
			new GLib.VariantType("(u)"),
			Gio.DBusCallFlags.NONE,
			500,
			null,
		)
		.deepUnpack()[0];
}

export default class RecordingControls extends Extension {
	enable() {
		this.service = Gio.DBusExportedObject.wrapJSObject(api, this);
		this.service.export(Gio.DBus.session, "/so/cap/RecordingControls");
	}

	disable() {
		this.service.unexport();
		this.service = null;
		this.clear();
	}

	FitCameraAsync([width, height], invocation) {
		try {
			if (Main.sessionMode.isLocked || Main.sessionMode.isGreeter) return;
			const pid = connectionPid(invocation.get_sender());
			const cameras = global.display
				.list_all_windows()
				.filter(
					(window) =>
						window.get_pid() === pid &&
						["Cap", "so.cap.Cap"].includes(window.get_wm_class()) &&
						window.get_title() === "Cap Camera" &&
						!window.minimized,
				);
			if (cameras.length === 1) fitCamera(cameras[0], width, height);
		} finally {
			invocation.return_value(null);
		}
	}

	BeginAsync([id], invocation) {
		const answer = (accepted) =>
			invocation.return_value(new GLib.Variant("(b)", [accepted]));
		if (
			this.owner ||
			Main.sessionMode.isLocked ||
			Main.sessionMode.isGreeter ||
			!/^so\.cap\.Cap\.RecordingControls\.u[a-f0-9]{32}$/.test(id)
		) {
			answer(false);
			return;
		}
		const owner = invocation.get_sender();
		try {
			this.pid = connectionPid(owner);
		} catch {
			answer(false);
			return;
		}
		this.owner = owner;
		this.id = id;
		this.seen = GLib.get_monotonic_time();
		this.watch = Gio.bus_watch_name_on_connection(
			Gio.DBus.session,
			this.owner,
			Gio.BusNameWatcherFlags.NONE,
			null,
			() => this.clear(),
		);
		this.timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 1000, () => {
			if (GLib.get_monotonic_time() - this.seen < 3500000)
				return GLib.SOURCE_CONTINUE;
			this.timer = 0;
			this.clear();
			return GLib.SOURCE_REMOVE;
		});
		answer(true);
	}

	UpdateAsync([active], invocation) {
		const answer = (value) =>
			invocation.return_value(new GLib.Variant("(s)", [value]));
		if (invocation.get_sender() !== this.owner) {
			answer("lost");
			return;
		}
		this.seen = GLib.get_monotonic_time();
		try {
			const result = this.check(active);
			if (result === "lost") this.clear();
			answer(result);
		} catch {
			this.clear();
			answer("lost");
		}
	}

	check(active) {
		if (Main.sessionMode.isLocked || !Main.layoutManager.primaryMonitor)
			return "lost";
		const matches = global.display
			.list_all_windows()
			.filter((w) => w.get_pid() === this.pid && w.get_wm_class() === this.id);
		if (matches.length === 0 && !this.window) return "waiting";
		if (matches.length !== 1) return "lost";
		const window = matches[0];
		const actor = window.get_compositor_private();
		const frame = window.get_frame_rect();
		if (!actor || frame.width <= 0 || frame.height <= 0)
			return this.window ? "lost" : "waiting";
		if (!this.window) {
			this.window = window;
			this.effect = new Filter();
			actor.add_effect(this.effect);
			window.make_above();
			window.stick();
			place(window);
			this.monitors = Main.layoutManager.connect("monitors-changed", () =>
				place(window),
			);
		}
		if (
			window !== this.window ||
			actor !== this.effect.get_actor() ||
			!this.effect.get_enabled() ||
			window.minimized
		)
			return "lost";
		if (!active) return "ready";
		if (!this.effect.probing) {
			this.started = this.seen;
			this.effect.probing = true;
		}
		if (!this.effect.reveal) {
			if (this.effect.localPaint && this.effect.separatePaint) {
				// Mutter can apply its initial placement after we attach the filter.
				place(window);
				this.effect.reveal = true;
			} else if (this.seen - this.started > 2500000) return "lost";
			actor.queue_redraw();
		}
		return this.effect.reveal ? "visible" : "ready";
	}

	EndAsync(_args, invocation) {
		if (invocation.get_sender() === this.owner) this.clear();
		invocation.return_value(null);
	}

	clear() {
		if (this.watch) Gio.bus_unwatch_name(this.watch);
		if (this.timer) GLib.Source.remove(this.timer);
		if (this.monitors) Main.layoutManager.disconnect(this.monitors);
		this.watch = this.timer = this.monitors = 0;
		// Keep the guard on the actor until Mutter destroys it. Unfiltering it
		// on disable could expose a last frame while Cap is stopping.
		if (this.effect) {
			this.effect.reveal = false;
			const actor = this.effect.get_actor();
			actor?.hide();
			actor?.queue_redraw();
		}
		this.effect = this.window = this.owner = this.id = this.pid = null;
	}
}
