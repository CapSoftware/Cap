import assert from "node:assert/strict";
import test from "node:test";
import {
	checkMacosImports,
	checkMacosMinVersion,
} from "./verify-macos-imports.mjs";

test("rejects strong SCScreenshotConfiguration import from ScreenCaptureKit", () => {
	const dyldOutput = [
		"      0x0094  _SCStreamErrorDomain  (from ScreenCaptureKit)",
		"      0x05ED  _OBJC_CLASS_$_SCScreenshotConfiguration  (from ScreenCaptureKit)",
		"      0x05EE  _OBJC_CLASS_$_SCScreenshotManager [weak-import] (from ScreenCaptureKit)",
	].join("\n");
	assert.throws(
		() => checkMacosImports(dyldOutput),
		/_OBJC_CLASS_\$_SCScreenshotConfiguration \(from ScreenCaptureKit\)/,
	);
});

test("rejects strong VisionKit imports", () => {
	const dyldOutput =
		"      0x0469  _$s9VisionKit13ImageAnalyzerC11isSupportedSbvgZ  (from VisionKit)\n";
	assert.throws(
		() => checkMacosImports(dyldOutput),
		/ImageAnalyzer.*\(from VisionKit\)/,
	);
});

test("allows macOS 12.3 ScreenCaptureKit symbols and weak-imported newer APIs", () => {
	const dyldOutput = [
		"      0x0094  _SCStreamErrorDomain  (from ScreenCaptureKit)",
		"      0x0095  _SCStreamFrameInfoDisplayTime  (from ScreenCaptureKit)",
		"      0x0096  _SCStreamFrameInfoStatus  (from ScreenCaptureKit)",
		"      0x0469  _$s9VisionKit13ImageAnalyzerC11isSupportedSbvgZ [weak-import] (from VisionKit)",
		"      0x05EE  _OBJC_CLASS_$_SCScreenshotManager [weak-import] (from ScreenCaptureKit)",
	].join("\n");
	assert.doesNotThrow(() => checkMacosImports(dyldOutput));
});

test("rejects empty or unrecognized dyld_info output", () => {
	assert.throws(
		() => checkMacosImports(""),
		/Could not parse any Mach-O imports/,
	);
	assert.throws(
		() => checkMacosImports("unexpected header\nno imports here\n"),
		/Could not parse any Mach-O imports/,
	);
});

test("validates LC_BUILD_VERSION minos against deployment target", () => {
	const ok = "      cmd LC_BUILD_VERSION\n    minos 12.3\n      sdk 26.5\n";
	assert.equal(checkMacosMinVersion(ok, "12.3"), "12.3");

	const tooNew = "      cmd LC_BUILD_VERSION\n    minos 15.0\n      sdk 26.5\n";
	assert.throws(
		() => checkMacosMinVersion(tooNew, "12.3"),
		/Mach-O minos 15\.0 exceeds MACOSX_DEPLOYMENT_TARGET 12\.3/,
	);
});
