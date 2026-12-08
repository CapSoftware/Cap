// Another app's window for window screenshots: an undecorated GTK 4 window,
// 640x400, titled "Harness target", painted with a still pattern of 8-pixel
// blocks that each have their own colour; a click turns it solid green, so a
// screenshot shows whether a click reached it. Usage: gjs -m target-window.js
import Gtk from "gi://Gtk?version=4.0";

const app = new Gtk.Application({ application_id: "org.harness.Target" });
app.connect("activate", () => {
	const window = new Gtk.ApplicationWindow({
		application: app,
		title: "Harness target",
		default_width: 640,
		default_height: 400,
		decorated: false,
		resizable: false,
	});
	const area = new Gtk.DrawingArea({
		content_width: 640,
		content_height: 400,
	});
	let clicked = false;
	const click = new Gtk.GestureClick();
	click.connect("pressed", () => {
		print(`target window clicked at ${new Date().toISOString()}`);
		clicked = true;
		area.queue_draw();
	});
	area.add_controller(click);
	const motion = new Gtk.EventControllerMotion();
	motion.connect("enter", () =>
		print(`target window entered at ${new Date().toISOString()}`),
	);
	area.add_controller(motion);
	area.set_draw_func((_area, cr, width, height) => {
		if (clicked) {
			cr.setSourceRGB(0, 0.8, 0);
			cr.paint();
			cr.$dispose();
			return;
		}
		for (let y = 0; y < height; y += 8) {
			for (let x = 0; x < width; x += 8) {
				cr.setSourceRGB((x % 256) / 255, (y % 256) / 255, ((x + y) % 97) / 96);
				cr.rectangle(x, y, 8, 8);
				cr.fill();
			}
		}
		cr.$dispose();
	});
	window.set_child(area);
	window.present();
});
app.run([]);
