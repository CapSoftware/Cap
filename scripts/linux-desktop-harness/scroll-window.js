// A window with content to scroll for scrolling capture: an undecorated GTK 4
// window, 520x960, titled "Harness scroll", holding a 4000-pixel-tall
// picture whose row y is coloured (y & 255, y >> 8, 128), so a stitched
// capture can be checked row by row. Usage: gjs -m scroll-window.js
import Gtk from "gi://Gtk?version=4.0";

const HEIGHT = 4000;
const app = new Gtk.Application({ application_id: "org.harness.Scroll" });
app.connect("activate", () => {
	const window = new Gtk.ApplicationWindow({
		application: app,
		title: "Harness scroll",
		default_width: 520,
		default_height: 960,
		decorated: false,
		resizable: false,
	});
	const area = new Gtk.DrawingArea({
		content_width: 520,
		content_height: HEIGHT,
	});
	area.set_draw_func((_area, cr, width, height) => {
		for (let y = 0; y < height; y++) {
			cr.setSourceRGB((y & 255) / 255, (y >> 8) / 255, 128 / 255);
			cr.rectangle(0, y, width, 1);
			cr.fill();
		}
		cr.$dispose();
	});
	const scrolled = new Gtk.ScrolledWindow({
		vscrollbar_policy: Gtk.PolicyType.EXTERNAL,
		hscrollbar_policy: Gtk.PolicyType.NEVER,
	});
	scrolled.set_child(area);
	scrolled.get_vadjustment().connect("value-changed", (adjustment) => {
		print(`scroll window scrolled to ${Math.round(adjustment.get_value())}`);
	});
	window.set_child(scrolled);
	window.present();
});
app.run([]);
