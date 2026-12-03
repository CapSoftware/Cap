// Another app's window for window screenshots: an undecorated GTK 4 window,
// 640x400, titled "Harness target", painted with a still pattern of 8-pixel
// blocks that each have their own colour. Usage: gjs -m target-window.js
import Gtk from "gi://Gtk?version=4.0";

const app = new Gtk.Application({ application_id: "so.cap.HarnessTarget" });
app.connect("activate", () => {
  const window = new Gtk.ApplicationWindow({
    application: app,
    title: "Harness target",
    default_width: 640,
    default_height: 400,
    decorated: false,
    resizable: false,
  });
  const area = new Gtk.DrawingArea({ content_width: 640, content_height: 400 });
  area.set_draw_func((_area, cr, width, height) => {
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
