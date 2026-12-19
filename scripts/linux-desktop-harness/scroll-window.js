// A window with content to scroll for scrolling capture: an undecorated GTK 4
// window, 520x960, titled "Harness scroll", holding a 4000-pixel-tall
// picture whose row y is coloured (y & 255, y >> 8, 128), with inverse blocks
// in its left third, so a stitched capture can be checked row by row. Usage: gjs -m scroll-window.js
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
	// Blocks in the left third take the row's inverse colour: a line of one
	// colour matches at any shift, so scrolling capture rests on lines with
	// detail. The middle column, which scroll-rows.py reads, keeps the code.
	area.set_draw_func((_area, cr, width, height) => {
		const [, top, , bottom] = cr.clipExtents();
		for (
			let y = Math.max(0, Math.floor(top));
			y < Math.min(height, Math.ceil(bottom));
			y++
		) {
			const [r, g, b] = [(y & 255) / 255, (y >> 8) / 255, 128 / 255];
			cr.setSourceRGB(r, g, b);
			cr.rectangle(0, y, width, 1);
			cr.fill();
			cr.setSourceRGB(1 - r, 1 - g, 1 - b);
			for (let x = 8; x < width / 3; x += 32) {
				cr.rectangle(x, y, 16, 1);
			}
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
