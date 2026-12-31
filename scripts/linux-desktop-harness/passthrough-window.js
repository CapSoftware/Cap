// A control for click-through: a transparent fullscreen GTK 4 window, titled
// "Harness passthrough", that gives its surface an empty input region a
// second after it shows, so clicks should reach whatever is beneath it.
// Usage: gjs -m passthrough-window.js

import GLib from "gi://GLib";
import Gtk from "gi://Gtk?version=4.0";
import cairo from "cairo";

const app = new Gtk.Application({ application_id: "org.harness.Passthrough" });
app.connect("activate", () => {
	const window = new Gtk.ApplicationWindow({
		application: app,
		title: "Harness passthrough",
		decorated: false,
	});
	const provider = new Gtk.CssProvider();
	provider.load_from_string("window { background: transparent; }");
	Gtk.StyleContext.add_provider_for_display(
		window.get_display(),
		provider,
		Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION,
	);
	window.fullscreen();
	window.present();
	GLib.timeout_add(GLib.PRIORITY_DEFAULT, 1000, () => {
		window.get_surface().set_input_region(new cairo.Region());
		print("passthrough input region emptied");
		return GLib.SOURCE_REMOVE;
	});
});
app.run([]);
