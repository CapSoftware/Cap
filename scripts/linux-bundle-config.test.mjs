import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { test } from "node:test";
import {
	createLinuxBundleConfig,
	RPM_DEPENDS,
	supportedLinuxBundles,
} from "./linux-bundle-config.mjs";

test("nightly builds retain DEB and AppImage without passing invalid hyphenated versions to RPM", () => {
	assert.deepEqual(supportedLinuxBundles("0.6.0"), ["deb", "rpm", "appimage"]);
	assert.deepEqual(supportedLinuxBundles("0.6.0-nightly.202608261700"), [
		"deb",
		"appimage",
	]);
	assert.deepEqual(supportedLinuxBundles("0.6.0-rc.1"), ["deb", "appimage"]);
});

test("Linux packages keep the required media libraries and omit unused libheif", () => {
	const config = createLinuxBundleConfig([
		"libonnxruntime.so",
		"libavcodec.so.61",
		"libonnxruntime.so.1",
		"libheif.so.1",
		"libpostproc.so.58",
	]);

	for (const format of ["deb", "rpm", "appimage"]) {
		const files = config.bundle.linux[format].files;
		assert.equal(files["/usr/lib/cap/libheif.so.1"], undefined);
		assert.ok(files["/usr/lib/cap/libpostproc.so.58"]);
		assert.equal(
			config.bundle.linux[format].files["/usr/lib/cap/libavcodec.so.61"],
			"../../target/native-deps/cap-deb-libs/libavcodec.so.61",
		);
		assert.equal(
			config.bundle.linux[format].files["/usr/lib/cap/libonnxruntime.so.1"],
			"../../target/native-deps/cap-deb-libs/libonnxruntime.so.1",
		);
	}
	assert.equal(
		config.bundle.linux.deb.files["/usr/lib/cap/package-format"],
		"../../packaging/linux/deb",
	);
});

test("AppImage includes the system-audio control tool without a webview media framework", () => {
	const { appimage, deb, rpm } = createLinuxBundleConfig([]).bundle.linux;
	assert.equal(appimage.files["/usr/bin/pactl"], "/usr/bin/pactl");
	assert.equal(appimage.files["/usr/bin/parec"], "/usr/bin/parec");
	for (const name of ["LGPL-2.1.txt", "NOTICE.txt"]) {
		assert.equal(
			appimage.files[`/usr/lib/cap/licenses/pulseaudio/${name}`],
			`../../packaging/linux/licenses/pulseaudio/${name}`,
		);
	}
	assert.equal(appimage.bundleMediaFramework, false);
	assert.equal(
		appimage.files["/usr/lib/alsa-lib/libasound_module_pcm_pulse.so"],
		"../../target/native-deps/cap-appimage-libs/libasound_module_pcm_pulse.so",
	);
	assert.equal(
		appimage.files["/usr/lib/cap/alsa-pulse.conf"],
		"../../packaging/linux/alsa-pulse.conf",
	);
	assert.equal(
		appimage.files["/usr/lib/cap/alsa-pulse-appimage.conf"],
		"../../packaging/linux/alsa-pulse-appimage.conf",
	);
	assert.equal(deb.files["/usr/lib/cap/alsa-pulse.conf"], undefined);
	assert.equal(
		Object.keys(deb.files).some((file) => file.includes("alsa")),
		false,
	);
	assert.equal(
		rpm.files["/usr/lib/alsa-lib/libasound_module_pcm_pulse.so"],
		undefined,
	);
});

test("RPM carries its own ALSA pulse plugin instead of requiring a distribution package", () => {
	const { rpm } = createLinuxBundleConfig([]).bundle.linux;
	assert.equal(
		rpm.files["/usr/lib/cap/alsa-lib/libasound_module_pcm_pulse.so"],
		"../../target/native-deps/cap-appimage-libs/libasound_module_pcm_pulse.so",
	);
	assert.equal(
		rpm.files["/usr/lib/cap/alsa-pulse.conf"],
		"../../packaging/linux/alsa-pulse-rpm.conf",
	);
	assert.ok(rpm.depends.includes("libpulse.so.0()(64bit)"));
	assert.ok(
		!rpm.depends.some((dependency) => dependency.includes("alsa-plugins")),
	);
});

test("library mappings are deterministic", () => {
	const first = createLinuxBundleConfig(["libz.so.1", "liba.so.2"]);
	const second = createLinuxBundleConfig([
		"liba.so.2",
		"libz.so.1",
		"liba.so.2",
	]);
	assert.equal(JSON.stringify(first), JSON.stringify(second));
});

test("Debian audio dependencies retain existing requirements without duplicates", () => {
	const dependencies = ["libxkbcommon0", "libasound2-plugins"];
	const config = createLinuxBundleConfig([], dependencies);
	assert.deepEqual(config.bundle.linux.deb.depends, dependencies);
	assert.notEqual(config.bundle.linux.deb.depends, dependencies);
	assert.deepEqual(
		createLinuxBundleConfig([], ["libxkbcommon0"]).bundle.linux.deb.depends,
		["libxkbcommon0", "libasound2-plugins"],
	);
});

test("package dependencies carry no webview packages", () => {
	const { deb, rpm } = createLinuxBundleConfig([], ["libxkbcommon0"]).bundle
		.linux;
	for (const depends of [deb.depends, rpm.depends]) {
		assert.ok(
			!depends.some((dependency) => /webkit|gtk|appindicator/.test(dependency)),
		);
	}
	assert.deepEqual(rpm.depends, RPM_DEPENDS);
	assert.notEqual(rpm.depends, RPM_DEPENDS);
});

test("packages recommend Tesseract for Capture Text without requiring it", () => {
	const { deb, rpm, appimage } = createLinuxBundleConfig([]).bundle.linux;
	assert.deepEqual(deb.recommends, ["tesseract-ocr", "tesseract-ocr-eng"]);
	assert.ok(
		!deb.depends.some((dependency) => dependency.includes("tesseract")),
	);
	assert.deepEqual(rpm.recommends, ["/usr/bin/tesseract"]);
	assert.ok(
		!rpm.depends.some((dependency) => dependency.includes("tesseract")),
	);
	assert.equal(appimage.recommends, undefined);
});

test("every Linux format ships the third-party licences and its own notice", () => {
	const { deb, rpm, appimage } = createLinuxBundleConfig(
		[],
		[],
		["x264.COPYING", "ffmpeg.LICENSE.md", "x264.COPYING"],
	).bundle.linux;
	for (const [format, { files }] of Object.entries({ deb, rpm, appimage })) {
		assert.equal(
			files["/usr/lib/cap/licenses/NOTICE.txt"],
			`../../packaging/linux/licenses/${format}/NOTICE.txt`,
		);
		for (const name of ["onnxruntime/LICENSE.txt", "whisper.cpp/LICENSE.txt"]) {
			assert.equal(
				files[`/usr/lib/cap/licenses/${name}`],
				`../../packaging/licenses/${name}`,
			);
		}
		for (const name of ["freetype/FTL.TXT", "cldr/LICENSE.txt"]) {
			assert.equal(
				files[`/usr/lib/cap/licenses/${name}`],
				`../../packaging/linux/licenses/${name}`,
			);
		}
		assert.deepEqual(
			Object.keys(files).filter((file) => file.includes("/native-deps/")),
			[
				"/usr/lib/cap/licenses/native-deps/ffmpeg.LICENSE.md",
				"/usr/lib/cap/licenses/native-deps/x264.COPYING",
			],
		);
		assert.equal(
			files["/usr/lib/cap/licenses/native-deps/x264.COPYING"],
			"../../target/native-deps/licenses/x264.COPYING",
		);
	}
	for (const { files } of [rpm, appimage]) {
		assert.equal(
			files["/usr/lib/cap/licenses/alsa-plugins/LGPL-2.1.txt"],
			"../../packaging/linux/licenses/pulseaudio/LGPL-2.1.txt",
		);
	}
	assert.equal(
		deb.files["/usr/lib/cap/licenses/alsa-plugins/LGPL-2.1.txt"],
		undefined,
	);
});

test("the licence texts every Linux format ships are committed", () => {
	const appDirectory = new URL("../apps/desktop-gpui/", import.meta.url);
	const { linux } = createLinuxBundleConfig([]).bundle;
	for (const { files } of Object.values(linux)) {
		for (const source of Object.values(files).filter((source) =>
			source.startsWith("../../packaging/"),
		)) {
			assert.ok(existsSync(new URL(source, appDirectory)), source);
		}
	}
});
